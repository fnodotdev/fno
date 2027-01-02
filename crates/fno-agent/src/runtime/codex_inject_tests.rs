use super::*;
use crate::harness_daemon::HarnessDaemonAdapter;
use tokio::net::UnixListener;
use tokio_tungstenite::{accept_async, WebSocketStream};

async fn accept_initialized(listener: UnixListener) -> WebSocketStream<UnixStream> {
    let (stream, _) = listener.accept().await.unwrap();
    let mut ws = accept_async(stream).await.unwrap();
    let init = ws.next().await.unwrap().unwrap().into_text().unwrap();
    let init: serde_json::Value = serde_json::from_str(&init).unwrap();
    assert_eq!(init["method"], "initialize");
    ws.send(Message::Text(r#"{"id":"init","result":{}}"#.into()))
        .await
        .unwrap();
    let initialized = ws.next().await.unwrap().unwrap().into_text().unwrap();
    let initialized: serde_json::Value = serde_json::from_str(&initialized).unwrap();
    assert_eq!(initialized["method"], "initialized");
    ws
}

async fn next_request(ws: &mut WebSocketStream<UnixStream>) -> serde_json::Value {
    let raw = ws.next().await.unwrap().unwrap().into_text().unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[tokio::test]
async fn mail_inject_refuses_declared_codex_native_commands_before_connecting() {
    let result = deliver_via_codex_daemon("thread-1", "/compact").await;
    assert_eq!(
        result,
        Err(ReviewStartError::Reason(CODEX_NATIVE_COMMAND_REFUSAL))
    );
    assert_eq!(
        codex_native_command_refusal("/goal status"),
        Ok(Some(CODEX_NATIVE_COMMAND_REFUSAL))
    );
}

#[test]
fn review_start_target_variants_and_delivery() {
    // uncommittedChanges + inline
    let v: serde_json::Value = serde_json::from_str(&review_start_request_json(
        "T1",
        &ReviewTarget::UncommittedChanges,
        ReviewDelivery::Inline,
    ))
    .unwrap();
    assert_eq!(v["method"], "review/start");
    assert_eq!(v["params"]["threadId"], "T1");
    assert_eq!(v["params"]["target"]["type"], "uncommittedChanges");
    assert_eq!(v["params"]["delivery"], "inline");

    // baseBranch + detached
    let v: serde_json::Value = serde_json::from_str(&review_start_request_json(
        "T1",
        &ReviewTarget::BaseBranch {
            branch: "main".into(),
        },
        ReviewDelivery::Detached,
    ))
    .unwrap();
    assert_eq!(v["params"]["target"]["type"], "baseBranch");
    assert_eq!(v["params"]["target"]["branch"], "main");
    assert_eq!(v["params"]["delivery"], "detached");

    // commit (with title)
    let v: serde_json::Value = serde_json::from_str(&review_start_request_json(
        "T1",
        &ReviewTarget::Commit {
            sha: "abc".into(),
            title: Some("t".into()),
        },
        ReviewDelivery::Inline,
    ))
    .unwrap();
    assert_eq!(v["params"]["target"]["type"], "commit");
    assert_eq!(v["params"]["target"]["sha"], "abc");
    assert_eq!(v["params"]["target"]["title"], "t");

    // custom
    let v: serde_json::Value = serde_json::from_str(&review_start_request_json(
        "T1",
        &ReviewTarget::Custom {
            instructions: "focus on x".into(),
        },
        ReviewDelivery::Inline,
    ))
    .unwrap();
    assert_eq!(v["params"]["target"]["type"], "custom");
    assert_eq!(v["params"]["target"]["instructions"], "focus on x");
}

#[test]
fn review_invocation_audit_carries_server_message_and_canonical_fields() {
    let fields = review_invocation_event_fields(
        "ri-positive",
        "thread-1",
        Some("/review medium --comment"),
        Some("sender-1"),
        Some("peer"),
        false,
        "codex review/start failed: server-error: review target must be a base branch",
    );

    assert_eq!(fields["stage"], "sent");
    assert_eq!(fields["transport"], "codex_rpc");
    assert_eq!(fields["level"], "medium");
    assert_eq!(fields["level_source"], "explicit");
    assert_eq!(fields["flags"], serde_json::json!(["--comment"]));
    assert_eq!(fields["initiator"], "lead");
    assert_eq!(fields["submit_key"], "none");
    assert_eq!(
        fields["receipt"],
        "codex review/start failed: server-error: review target must be a base branch"
    );
    assert!(fields["invocation_id"].as_str().unwrap().starts_with("ri-"));

    let temp = tempfile::tempdir().unwrap();
    emit_review_invocation_fields(
        &crate::events::EventEmitter::new(temp.path().join("events.jsonl"), "daemon"),
        fields,
    );
    let raw = crate::events::committed_journal_text(&temp.path().join("events.jsonl"));
    let event: serde_json::Value = serde_json::from_str(raw.trim()).unwrap();
    assert_eq!(event["type"], "review_invocation");
    assert_eq!(
        event["data"]["receipt"],
        "codex review/start failed: server-error: review target must be a base branch"
    );
}

#[tokio::test]
async fn review_start_close_after_send_is_not_confirmed() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("codex.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let server = tokio::spawn(async move {
        let mut ws = accept_initialized(listener).await;
        let request = next_request(&mut ws).await;
        assert_eq!(request["method"], "review/start");
    });
    let mut request_in_flight = false;
    let result = review_start_round_trip(
        &socket,
        "thread-1",
        &ReviewTarget::UncommittedChanges,
        ReviewDelivery::Inline,
        &mut request_in_flight,
    )
    .await;
    server.await.unwrap();
    assert!(request_in_flight);
    assert_eq!(
        result.unwrap_err(),
        ReviewStartError::Reason("not-confirmed")
    );
}

#[tokio::test]
async fn discovery_paginates_deduplicates_and_keeps_failed_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("codex.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let server = tokio::spawn(async move {
        let mut ws = accept_initialized(listener).await;

        let first = next_request(&mut ws).await;
        assert_eq!(first["params"]["cursor"], serde_json::Value::Null);
        ws.send(Message::Text(
            r#"{"id":2,"result":{"data":["thread-a"],"nextCursor":"thread-a"}}"#.into(),
        ))
        .await
        .unwrap();

        let second = next_request(&mut ws).await;
        assert_eq!(second["params"]["cursor"], "thread-a");
        ws.send(Message::Text(
            r#"{"id":3,"result":{"data":["thread-a","thread-b"],"nextCursor":null}}"#.into(),
        ))
        .await
        .unwrap();

        let read_a = next_request(&mut ws).await;
        assert_eq!(read_a["params"]["threadId"], "thread-a");
        ws.send(Message::Text(
            r#"{"id":4,"result":{"thread":{"cwd":"/repo/a"}}}"#.into(),
        ))
        .await
        .unwrap();

        let read_b = next_request(&mut ws).await;
        assert_eq!(read_b["params"]["threadId"], "thread-b");
        ws.send(Message::Text(
            r#"{"id":5,"error":{"message":"metadata unavailable"}}"#.into(),
        ))
        .await
        .unwrap();
    });

    let threads = discover(&socket).await.unwrap();
    assert_eq!(
        threads,
        vec![
            LoadedThread {
                session_id: "thread-a".into(),
                cwd: "/repo/a".into(),
            },
            LoadedThread {
                session_id: "thread-b".into(),
                cwd: String::new(),
            },
        ]
    );
    server.await.unwrap();
}

#[tokio::test]
async fn discovery_rejects_repeated_cursor_without_partial_results() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("codex.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let server = tokio::spawn(async move {
        let mut ws = accept_initialized(listener).await;
        let _first = next_request(&mut ws).await;
        ws.send(Message::Text(
            r#"{"id":2,"result":{"data":["thread-a"],"nextCursor":"thread-a"}}"#.into(),
        ))
        .await
        .unwrap();
        let _second = next_request(&mut ws).await;
        ws.send(Message::Text(
            r#"{"id":3,"result":{"data":["thread-b"],"nextCursor":"thread-a"}}"#.into(),
        ))
        .await
        .unwrap();
    });

    assert_eq!(discover(&socket).await, Err("rpc-error"));
    server.await.unwrap();
}

#[tokio::test]
async fn dead_socket_connect_reads_no_daemon_not_io_error() {
    // The measured specimen: a socket inode whose daemon is gone. The file
    // exists, nothing listens; the refusal must read no-daemon (the Python
    // demote and the start-the-daemon remedy key on that token), never
    // io-error. A missing file answers the same token.
    assert_eq!(
        connect_refused_reason(&std::io::Error::from_raw_os_error(1)),
        "permission-denied"
    );
    assert_eq!(
        connect_refused_reason(&std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        "permission-denied"
    );
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("codex.sock");
    UnixListener::bind(&socket).unwrap(); // dropped: inode survives, no listener
    assert!(socket.exists());
    let mut in_flight = false;
    assert_eq!(
        review_start_round_trip(
            &socket,
            "t",
            &ReviewTarget::UncommittedChanges,
            ReviewDelivery::Inline,
            &mut in_flight,
        )
        .await,
        Err(ReviewStartError::Reason("no-daemon"))
    );
    assert_eq!(
        inject(&socket, "t", "hi", None, &AtomicBool::new(false)).await,
        Err(ReviewStartError::Reason("no-daemon"))
    );
    assert_eq!(discover(&socket).await, Err("no-daemon"));
    let absent = temp.path().join("absent.sock");
    let mut in_flight = false;
    assert_eq!(
        review_start_round_trip(
            &absent,
            "t",
            &ReviewTarget::UncommittedChanges,
            ReviewDelivery::Inline,
            &mut in_flight,
        )
        .await,
        Err(ReviewStartError::Reason("no-daemon"))
    );
}

#[test]
fn classify_thread_not_loaded_on_thread_error() {
    let raw = r#"{"id":1,"error":{"code":-32000,"message":"thread not found"}}"#;
    assert_eq!(
        classify_turn_start_response(raw),
        Err(ReviewStartError::Reason("thread-not-loaded"))
    );
}

#[test]
fn classify_preserves_server_message_and_splits_unreadable_frames() {
    // A structured error names its cause; the reason must carry it out
    // instead of collapsing into one undiagnosable token.
    let other = r#"{"id":1,"error":{"code":-32601,"message":"method not implemented"}}"#;
    assert_eq!(
        classify_turn_start_response(other),
        Err(ReviewStartError::Server("method not implemented".into()))
    );
    // Unparseable frame.
    assert_eq!(
        classify_turn_start_response("not json"),
        Err(ReviewStartError::Reason("invalid-response"))
    );
    // A result without a string turn id is not a confirmed delivery.
    let no_turn = r#"{"id":1,"result":{}}"#;
    assert_eq!(
        classify_turn_start_response(no_turn),
        Err(ReviewStartError::Reason("unexpected-response"))
    );
    // An error object with no message has nothing to preserve.
    let bare = r#"{"id":1,"error":{"code":-32000}}"#;
    assert_eq!(
        classify_turn_start_response(bare),
        Err(ReviewStartError::Reason("unexpected-response"))
    );
}

#[test]
fn codex_daemon_state_requires_pid_and_process_start_time() {
    let adapter = CodexDaemonAdapter::new(
        PathBuf::from("/tmp/codex.pid"),
        PathBuf::from("/tmp/codex.lock"),
        PathBuf::from("/tmp/codex.sock"),
    );
    assert!(adapter
        .parse_state(r#"{"pid":123}"#)
        .expect_err("bare pid must be unreadable")
        .contains("process start"));
}

#[test]
fn codex_uses_an_fno_sidecar_and_never_replaces_the_provider_process() {
    use crate::harness_daemon::HarnessDaemonAdapter;
    let provider_state = PathBuf::from("/tmp/app-server.pid");
    let adapter = CodexDaemonAdapter::new(
        provider_state.clone(),
        PathBuf::from("/tmp/codex.lock"),
        PathBuf::from("/tmp/codex.sock"),
    );
    assert_ne!(adapter.state_path(), provider_state.as_path());
    assert!(!adapter.may_replace());
}

#[tokio::test]
async fn codex_health_handshake_times_out_when_the_server_stops_replying() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("codex.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        let _initialize = ws.next().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    });

    let result = codex_initialize_handshake_with_timeout(&socket, Duration::from_millis(20)).await;

    assert_eq!(result, Err("timeout"));
    server.abort();
}

/// The serverInfo reader is bounded: a connect that lands on a
/// listening-but-stalled server must read None inside its budget, not
/// park the readiness path (and any provider lock above it) forever.
/// Plain test, no tokio attribute: the reader builds its own runtime.
#[test]
fn the_server_info_reader_is_bounded_on_a_silent_socket() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("silent.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let started = std::time::Instant::now();
    let info = initialize_server_info_inner(&socket, Duration::from_millis(50));
    let elapsed = started.elapsed();
    assert!(
        info.is_none(),
        "a silent socket reads none inside its bound, got {info:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "a silent socket must not hold the reader {elapsed:?}"
    );
}

// --- project assignment -------------------------------------

/// Root match: the resolver answers with the existing id and creates
/// nothing. Positive controls: the list actually ran, and the create never
/// fired.
#[tokio::test]
async fn resolver_returns_the_matching_project_and_creates_nothing() {
    let _guard = crate::path_test_guard();
    let temp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(
        crate::codex_fake_daemon::Behavior::quick().with_projects(vec![json!({
            "id": "proj-a", "name": "somewhere-else",
            "roots": [{"path": root.display().to_string()}]
        })]),
    );
    let id = ensure_project_for_root(temp.path()).await;
    assert_eq!(id.as_deref(), Some("proj-a"));
    assert!(
        daemon.first_params("project/list").is_some(),
        "the listing must have run"
    );
    assert!(
        daemon.first_params("project/create").is_none(),
        "a root match must not create"
    );
}

/// A project already named after the repo directory gains the root instead
/// of a second project with the same label.
#[tokio::test]
async fn resolver_extends_a_same_named_project_instead_of_creating_a_twin() {
    let _guard = crate::path_test_guard();
    let temp = tempfile::tempdir().unwrap();
    let dir_name = temp
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(
        crate::codex_fake_daemon::Behavior::quick().with_projects(vec![json!({
            "id": "proj-b", "name": dir_name, "roots": [{"path": "/elsewhere"}]
        })]),
    );
    let id = ensure_project_for_root(temp.path()).await;
    assert_eq!(id.as_deref(), Some("proj-b"));
    let update = daemon.first_params("project/update");
    assert!(
        update.is_some(),
        "a same-named project must be extended, not duplicated"
    );
    assert_eq!(update.unwrap()["projectId"], "proj-b");
}

/// Neither root nor name matches: create, carrying the derived idempotency
/// key, and return the created id.
#[tokio::test]
async fn resolver_creates_when_nothing_matches() {
    let _guard = crate::path_test_guard();
    let temp = tempfile::tempdir().unwrap();
    let daemon =
        crate::codex_fake_daemon::FakeDaemon::start(crate::codex_fake_daemon::Behavior::quick());
    let id = ensure_project_for_root(temp.path()).await;
    assert_eq!(id.as_deref(), Some("proj-created-fno"));
    let create = daemon.first_params("project/create").expect("create ran");
    assert_eq!(
        create["idempotencyKey"],
        format!(
            "fno:{}",
            std::fs::canonicalize(temp.path()).unwrap().display()
        )
    );
    assert_eq!(
        create["roots"][0]["path"],
        std::fs::canonicalize(temp.path())
            .unwrap()
            .display()
            .to_string()
    );
}

/// The full turn path on a thread fno never registered: a workspaceWrite
/// probe yields a `turn/start` whose `sandboxPolicy.writableRoots` widens
/// the posture's own roots. The sender's `FNO_WORKER_ADD_DIRS` is dead on
/// this lane - a lead has none and a worker's belong to its own project -
/// so its dirs never ride, whatever the sender env carries.
#[tokio::test]
async fn deliver_carries_the_writable_roots_grant_on_the_turn() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::path_test_guard();
    let _add_dirs =
        crate::claims::EnvVarGuard::set("FNO_WORKER_ADD_DIRS", "/tmp/fno-t13-a:/tmp/fno-t13-b");
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(
        crate::codex_fake_daemon::Behavior::quick().with_thread_sandbox(json!({
            "type": "workspaceWrite", "writableRoots": ["/tmp/fno-t13-own"]
        })),
    );
    let result = deliver_via_codex_daemon("thread-t", "hello GRANT").await;
    assert!(result.is_ok(), "delivery must succeed: {result:?}");
    let turn = daemon
        .first_params("turn/start")
        .expect("turn/start must have run");
    let roots: Vec<String> = turn
        .get("sandboxPolicy")
        .and_then(|policy| policy.get("writableRoots"))
        .and_then(|v| v.as_array())
        .expect("writableRoots rode the turn")
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert!(
        roots.contains(&"/tmp/fno-t13-own".to_string()),
        "the posture's own roots ride: {roots:?}"
    );
    assert!(
        !roots.contains(&"/tmp/fno-t13-a".to_string())
            && !roots.contains(&"/tmp/fno-t13-b".to_string()),
        "the sender env grants nothing: {roots:?}"
    );
}

/// An ack loss after the turn/start went out reads as
/// `turn-start-unacked`, the token the seed lane treats as in-flight so a
/// typed fallback cannot double-seed a thread that is already running.
#[tokio::test]
async fn seed_delivery_names_an_unacked_turn_start() {
    let _guard = crate::path_test_guard();
    // The connection closes, or it stays open and the time runs out.
    let closed = crate::codex_fake_daemon::Behavior::quick().with_unacked_turn_start();
    let mut late = crate::codex_fake_daemon::Behavior::quick();
    late.silent_turn_start = true;
    for behavior in [closed, late] {
        let daemon = crate::codex_fake_daemon::FakeDaemon::start(behavior);
        let cwd = Some(Path::new("/tmp/fno-t14-cwd"));
        let result = deliver_within(Duration::from_secs(3), "thread-t", "hello", cwd).await;
        assert_eq!(
            result,
            Err(ReviewStartError::Reason("turn-start-unacked")),
            "an ack loss must be named, not read as io-error"
        );
        assert_eq!(
            daemon
                .received()
                .iter()
                .filter(|f| f["method"] == "turn/start")
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn accepted_mail_survives_host_restart_without_transcript() {
    let _guard = crate::path_test_guard();
    let sid = "d9daf3e8-1111-2222-3333-444455556666";
    let mut behavior = crate::codex_fake_daemon::Behavior::quick();
    behavior.thread_id = sid.to_string();
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(behavior.clone());
    let text = "`@lead · fmail-abcdef123456`\nrecover this message";
    assert!(deliver_via_codex_daemon(sid, text).await.is_ok());
    drop(daemon);
    let mut restarted_behavior = crate::codex_fake_daemon::Behavior::quick();
    restarted_behavior.thread_id = sid.to_string();
    let restarted = crate::codex_fake_daemon::FakeDaemon::start(restarted_behavior);
    let bus = tempfile::tempdir().unwrap();
    let projects = bus.path().join("projects");
    std::fs::create_dir_all(projects.join("p")).unwrap();
    std::fs::create_dir_all(bus.path().join("cursors")).unwrap();
    std::fs::write(
        bus.path()
            .join("cursors")
            .join(format!("{sid}.hosted-recovery-start")),
        "2026-01-01T00:00:00Z",
    )
    .unwrap();
    let transcript = projects.join("p").join(format!("{sid}.jsonl"));
    std::fs::write(
        &transcript,
        format!(
            "{}\n",
            json!({"type":"queue-operation", "timestamp":"2026-12-18T00:00:00Z", "message":text})
        ),
    )
    .unwrap();
    assert!(
        crate::mail_control_drain::model_present_mail_ids(&projects, sid)
            .unwrap()
            .is_empty()
    );
    let rows = vec![
        json!({"id":"fmail-abcdef123456", "to":sid, "from":"lead", "kind":"send", "body":text, "ts":"2026-12-19T00:00:00Z"}),
        json!({"id":"fmail-abcdef123456", "to":sid, "delivery":"hosted"}),
    ];
    let unread = crate::mail_control_drain::recoverable_hosted(bus.path(), &rows, sid, &projects);
    assert_eq!(unread.len(), 1);
    let row = unread.first().expect("recoverable mail");
    assert_eq!(crate::bus_read::str_field(row, "body"), text);
    assert!(
        deliver_via_codex_daemon(sid, crate::bus_read::str_field(row, "body"))
            .await
            .is_ok()
    );
    let turns: Vec<_> = restarted
        .received()
        .into_iter()
        .filter(|f| f["method"] == "turn/start")
        .collect();
    assert_eq!(turns.len(), 1);
    assert!(turns
        .first()
        .unwrap()
        .to_string()
        .contains("recover this message"));
    std::fs::write(
        transcript,
        format!(
            "{}\n{}\n",
            json!({"type":"queue-operation", "timestamp":"2026-12-18T00:00:00Z"}),
            json!({"type":"user", "timestamp":"2026-12-20T00:00:00Z", "message":text})
        ),
    )
    .unwrap();
    assert!(
        crate::mail_control_drain::recoverable_hosted(bus.path(), &rows, sid, &projects).is_empty()
    );
}

/// A mail turn has the access of the turn before it, from codex's own file, and
/// before the first turn the access that the server names. Mail for a
/// full-access thread waits when neither says it.
#[tokio::test]
async fn a_mail_turn_has_the_access_that_codex_wrote_down() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::path_test_guard();
    let home = tempfile::tempdir().unwrap();
    crate::state::update_registry(
        &crate::paths::AgentsHome::at(home.path()).registry_json(),
        |registry| {
            let mut entry = crate::state::RegistryEntry::default();
            entry.name = "t-yolo".to_string();
            entry.cwd = "/repo".to_string();
            entry.harness = Some("codex".to_string());
            entry.harness_session_id = Some("thread-t".to_string());
            entry.sandbox_posture = Some("danger-full-access".to_string());
            entry.granted_writable_roots = vec!["/repo".to_string()];
            registry.entries.push(entry);
        },
    )
    .unwrap();
    let _agents_home =
        crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", home.path().to_str().unwrap());
    for (started_with, cold_thread, arrives) in [
        ("dangerFullAccess", false, true),
        ("workspaceWrite", false, false),
        ("dangerFullAccess", true, false),
    ] {
        let daemon =
            crate::codex_fake_daemon::FakeDaemon::start(crate::codex_fake_daemon::Behavior {
                thread_sandbox: Some(json!({"type": started_with})),
                unsaved: Some("no-profile"),
                cold_thread,
                ..crate::codex_fake_daemon::Behavior::quick()
            });
        let sent = deliver_via_codex_daemon("thread-t", "hello").await;
        let want = arrives
            .then_some(())
            .ok_or(ReviewStartError::Reason(ACCESS_UNREAD));
        assert_eq!(sent, want, "{started_with}, cold: {cold_thread}");
        let turn = daemon.first_params("turn/start");
        assert_eq!(turn.is_some(), arrives);
        assert!(turn.is_none_or(|turn| turn.get("sandboxPolicy").is_none()));
    }
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(
        crate::codex_fake_daemon::Behavior::quick()
            .with_thread_sandbox(json!({"type": "dangerFullAccess"})),
    );
    let sessions = codex_app_server_socket_path()
        .ancestors()
        .nth(2)
        .expect("daemon home resolves from the control socket")
        .join("sessions/2026/11/06");
    // A store that cannot be walked can hold a turn, so nothing is sent.
    let store = sessions.ancestors().nth(3).expect("the store");
    std::fs::write(store, "").unwrap();
    let waits = deliver_via_codex_daemon("thread-t", "hello").await;
    assert_eq!(waits, Err(ReviewStartError::Reason(ACCESS_UNREAD)));
    std::fs::remove_file(store).unwrap();
    std::fs::create_dir_all(&sessions).unwrap();
    let file = sessions.join("rollout-2026-11-06T03-19-27-thread-t.jsonl");
    let context = |policy: &str| {
        json!({"type": "turn_context", "payload": {
            "cwd": "/repo", "sandbox_policy": {"type": policy}}})
        .to_string()
    };
    let types = || -> Vec<serde_json::Value> {
        let frames = daemon.received();
        let turns = frames
            .iter()
            .filter(|f| f.pointer("/method") == Some(&json!("turn/start")));
        turns
            .filter_map(|f| f.pointer("/params/sandboxPolicy/type").cloned())
            .collect()
    };

    // The server's answer is the access of the start, so it does not stand in for
    // a turn whose access cannot be read, or for a file without its first line.
    for unsaid in [context("a-later-word"), "{}".to_string()] {
        std::fs::write(&file, format!("{unsaid}\n")).unwrap();
        let waits = deliver_via_codex_daemon("thread-t", "hello").await;
        let why = waits.expect_err("no access to go by").to_string();
        assert!(why.contains(ACCESS_UNREAD) && thread_waits(ACCESS_UNREAD));
        assert!(types().is_empty());
    }
    // More than any bound of the other readers lies behind the last context.
    let long = format!(
        "{{\"type\":\"event_msg\",\"fill\":\"{}\"}}\n",
        "x".repeat(1 << 20)
    );
    for (policy, want) in [
        ("workspace-write", "workspaceWrite"),
        ("danger-full-access", "dangerFullAccess"),
    ] {
        let text = format!("{}\n{}", context(policy), long.repeat(33));
        std::fs::write(&file, text).unwrap();
        let sent = deliver_via_codex_daemon("thread-t", "hello").await;
        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(types().last(), Some(&json!(want)));
    }
}

/// The record of the start decides, whatever the row or the last turn says.
#[tokio::test]
async fn a_recorded_access_decides_before_the_row_and_the_last_turn() {
    use crate::codex_fake_daemon::Behavior;
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::path_test_guard();
    let home = tempfile::tempdir().unwrap();
    let agents = home.path().join("agents");
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", home.path().to_str().unwrap());
    let _agents = crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", agents.to_str().unwrap());
    let row = |mode: &str, root: &str| crate::state::RegistryEntry {
        name: "t-rec".to_string(),
        cwd: "/repo".to_string(),
        harness: Some("codex".to_string()),
        harness_session_id: Some("thread-rec".to_string()),
        sandbox_posture: Some(mode.to_string()),
        granted_writable_roots: vec![root.to_string()],
        ..Default::default()
    };
    // The server names full access, answers nothing, or names no folder.
    let full_now = Behavior::quick().with_thread_sandbox(json!({"type": "dangerFullAccess"}));
    let silent = Behavior {
        fail_thread_resume: true,
        ..Behavior::quick()
    };
    let no_folder = Behavior {
        thread_cwd: String::new(),
        ..full_now.clone()
    };
    let (full, bounded) = ("danger-full-access", "workspace-write");
    for server in [full_now, silent, no_folder] {
        let daemon = crate::codex_fake_daemon::FakeDaemon::start(server);
        let socket = daemon.socket_path();
        let sessions = socket
            .ancestors()
            .nth(2)
            .expect("the fake's home")
            .join("sessions/2026/12/26");
        std::fs::create_dir_all(&sessions).unwrap();
        for (started, now, want) in [
            (full, bounded, "dangerFullAccess"),
            (bounded, full, "workspaceWrite"),
            (bounded, "a-later-word", "workspaceWrite"),
            ("read-only", full, "readOnly"),
        ] {
            let registry = crate::paths::AgentsHome::at(&agents).registry_json();
            crate::state::update_registry(&registry, |registry| {
                registry.entries = vec![row(now, "/tmp/fno-row")];
            })
            .unwrap();
            let turn = json!({"type": "turn_context", "payload": {
                "cwd": "/repo", "sandbox_policy": {"type": now, "writable_roots": ["/tmp/fno-now"]}}});
            let file = sessions.join("rollout-2026-12-26T01-00-00-thread-rec.jsonl");
            std::fs::write(file, format!("{turn}\n")).unwrap();
            // The newest record of a session counts.
            crate::launch_access::Access::of(&row(started, "/tmp/fno-record"))
                .record("thread-rec", "start")
                .unwrap();

            let sent = deliver_via_codex_daemon("thread-rec", "hello").await;
            assert!(sent.is_ok(), "{sent:?}");
            let frames = daemon.received();
            let turns = frames
                .iter()
                .filter(|frame| frame.pointer("/method") == Some(&json!("turn/start")));
            let turn = turns.last().expect("a turn");
            let policy = turn.pointer("/params/sandboxPolicy").expect("a policy");
            assert_eq!(policy.pointer("/type"), Some(&json!(want)));
            let policy = policy.to_string();
            assert!(!policy.contains("/tmp/fno-row") && !policy.contains("/tmp/fno-now"));
            let has_roots = policy.contains("/tmp/fno-record");
            assert_eq!(has_roots, started == bounded, "{policy}");
        }
    }
}

/// The superseded twin case: the row says nothing about full access, but
/// the thread's newest turn ran it. The rollout read answers the posture
/// and re-asserts it, probe answer aside; the probe is skipped outright.
#[tokio::test]
async fn mail_turn_keeps_last_full_access() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::path_test_guard();
    // The fake daemon repoints CODEX_HOME at its own home for the socket,
    // so the rollout must live under THAT home for the lane's read to
    // find it; resolve it the way deliver() resolves the socket.
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(
        crate::codex_fake_daemon::Behavior::quick().with_thread_sandbox(json!({
            "type": "workspaceWrite", "writableRoots": ["/tmp/fno-t13-own"]
        })),
    );
    let daemon_home = codex_app_server_socket_path()
        .parent()
        .and_then(|socket_dir| socket_dir.parent())
        .expect("daemon home resolves from the control socket")
        .to_path_buf();
    let sessions = daemon_home.join("sessions/2026/11/06");
    std::fs::create_dir_all(&sessions).unwrap();
    let rollout = sessions.join("rollout-2026-11-06T03-19-27-thread-full.jsonl");
    std::fs::write(
            &rollout,
            concat!(
                r#"{"timestamp":"2026-11-06T11:19:30Z","type":"turn_context","payload":{"sandbox_policy":{"type":"workspace-write","writable_roots":["/repo/.git"]}}}"#,
                "\n",
                r#"{"timestamp":"2026-11-06T13:20:44Z","type":"turn_context","payload":{"sandbox_policy":{"type":"danger-full-access"}}}"#,
                "\n",
            ),
        )
        .unwrap();
    let result = deliver_via_codex_daemon("thread-full", "hello FULL").await;
    assert!(result.is_ok(), "delivery must succeed: {result:?}");
    let turn = daemon.first_params("turn/start").expect("turn ran");
    assert_eq!(
        turn.get("sandboxPolicy"),
        Some(&json!({"type": "dangerFullAccess"})),
        "the last policy wins over the workspaceWrite probe"
    );
    assert!(
        daemon.received().iter().all(|frame| {
            frame.get("method").and_then(serde_json::Value::as_str) != Some("thread/resume")
        }),
        "the rollout answered the posture, so the probe is skipped"
    );
}

/// A sender process whose `FNO_WORKER_ADD_DIRS` names another project's
/// dirs passes none of them to the thread: the recorded grant is the whole
/// story on a registered thread.
#[tokio::test]
async fn mail_turn_ignores_sender_grant() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::path_test_guard();
    let home = tempfile::tempdir().unwrap();
    let state_root = tempfile::tempdir().unwrap();
    let grant = state_root.path().to_string_lossy().into_owned();
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", home.path().to_str().unwrap());
    crate::state::update_registry(
        &crate::paths::AgentsHome::at(home.path()).registry_json(),
        {
            let grant = grant.clone();
            move |registry| {
                let mut entry = crate::state::RegistryEntry::default();
                entry.name = "t-mail-foreign".to_string();
                entry.cwd = "/repo".to_string();
                entry.harness = Some("codex".to_string());
                entry.harness_session_id = Some("thread-mail-foreign".to_string());
                entry.sandbox_posture = Some("workspace-write".to_string());
                entry.granted_writable_roots = vec![grant];
                crate::launch_access::Access::of(&entry)
                    .record("thread-mail-foreign", "start")
                    .unwrap();
                registry.entries.push(entry);
            }
        },
    )
    .unwrap();
    let _agents_home =
        crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", home.path().to_str().unwrap());
    let _add_dirs = crate::claims::EnvVarGuard::set(
        "FNO_WORKER_ADD_DIRS",
        "/tmp/fno-foreign-a:/tmp/fno-foreign-b",
    );
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(
        crate::codex_fake_daemon::Behavior::quick().with_thread_sandbox(json!({
            "type": "workspaceWrite", "writableRoots": ["/tmp/fno-t13-own"]
        })),
    );
    let result = deliver_via_codex_daemon("thread-mail-foreign", "hello FOREIGN").await;
    assert!(result.is_ok(), "delivery must succeed: {result:?}");
    let turn = daemon.first_params("turn/start").expect("turn ran");
    let roots: Vec<String> = turn
        .get("sandboxPolicy")
        .and_then(|policy| policy.get("writableRoots"))
        .and_then(|v| v.as_array())
        .expect("writableRoots rode the turn")
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert!(
        roots.contains(&grant),
        "the recorded grant rides: {roots:?}"
    );
    assert!(
        !roots.contains(&"/tmp/fno-foreign-a".to_string())
            && !roots.contains(&"/tmp/fno-foreign-b".to_string()),
        "the sender env grants nothing on a registered thread: {roots:?}"
    );
}

/// A turn that carries a policy replaces the bounded profile, so mail to a
/// thread that has the profile carries none. Its definition goes with a resume
/// of that thread only: any other thread would load under it too. Without a
/// definition the thread stays unloaded, and the sender reads why. A thread that
/// has the profile no longer gets no turn at all.
#[tokio::test]
async fn mail_to_a_fenced_thread_sends_no_policy_and_only_it_resumes_with_a_definition() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::path_test_guard();
    let repo = tempfile::tempdir().unwrap();
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(repo.path())
        .status()
        .unwrap();
    assert!(git.success());
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(crate::codex_fake_daemon::Behavior {
        thread_id: "thread-fenced".to_string(),
        thread_cwd: repo.path().display().to_string(),
        cold_thread: true,
        ..crate::codex_fake_daemon::Behavior::quick()
    });
    let revived = std::cell::RefCell::new(Vec::new());
    let save = |thread: &str, profile: serde_json::Value| {
        let socket = codex_app_server_socket_path();
        let home = socket.ancestors().nth(2).unwrap();
        let sessions = home.join("sessions/2026/12/23");
        std::fs::create_dir_all(&sessions).unwrap();
        let context = json!({"type": "turn_context", "payload": {
            "cwd": repo.path(),
            "sandbox_policy": {"type": "workspace-write", "writable_roots": [],
                "network_access": true, "exclude_slash_tmp": true},
            "active_permission_profile": profile,
        }});
        let mut lines = format!("{context}\n");
        // What codex saved after that turn, with no turn since.
        for profile in revived.borrow().iter() {
            let saved = json!({"type": "event_msg", "payload": {
                "type": "thread_settings_applied",
                "thread_settings": {"active_permission_profile": profile},
            }});
            lines.push_str(&format!("{saved}\n"));
        }
        let name = format!("rollout-2026-12-23T03-19-27-{thread}.jsonl");
        std::fs::write(sessions.join(name), lines).unwrap();
    };
    let (ours, none) = (json!({"id": "fno-bounded-1"}), serde_json::Value::Null);
    save("thread-plain", none.clone());
    // A thread of an older fno that the daemon revived with the profile.
    revived.replace(vec![none.clone(), ours.clone()]);
    save("thread-fenced", none.clone());

    let bin = tempfile::tempdir().unwrap();
    crate::write_exec_stub(bin.path(), "codex", "#!/bin/sh\nexit 1\n");
    let path = crate::path_with(bin.path());
    let _path = crate::claims::EnvVarGuard::set("PATH", path.to_str().unwrap());
    let unanswered = deliver_via_codex_daemon("thread-fenced", "hello").await;
    let Err(ReviewStartError::Reason(why)) = unanswered else {
        panic!("{unanswered:?}");
    };
    assert_eq!(why, NO_SANDBOX_ANSWER);
    let receipt = crate::mail_receipt::demotion("m", Some(why), 0.0, None, None, None, None, None);
    assert!(receipt.contains("queued (durable) [codex-gave-no-sandbox-answer]"));
    assert!(daemon.first_params("thread/resume").is_none());
    assert!(thread_waits(&format!("switchboard-miss;{why};waited-1s")));
    assert!(!thread_waits("thread-not-loaded;waited-1s"));

    // The pane of a thread that the server dropped takes no more input.
    let pane = ask_pane_client("thread-fenced", None).await;
    assert_eq!(pane, PaneClient::Stopped);
    let pane = ask_pane_client("thread-plain", None).await;
    assert_eq!(pane, PaneClient::Takes);

    let temp = tempfile::tempdir().unwrap();
    let _temp = crate::claims::EnvVarGuard::set("TMPDIR", temp.path().to_str().unwrap());
    crate::write_exec_stub(bin.path(), "codex", crate::codex_sockets::LEAKY_CODEX);
    let open = saved_thread_config("thread-fenced", repo.path()).await;
    assert_eq!(open, Err(OPEN_SOCKETS));
    assert!(thread_waits(OPEN_SOCKETS));
    let answer = "#!/bin/sh\necho open tmpdir; echo asked\n";
    crate::write_exec_stub(bin.path(), "codex", answer);
    let sent = deliver_via_codex_daemon("thread-fenced", "hello").await;
    assert!(sent.is_ok(), "{sent:?}");
    let frames = daemon.received();
    let has_policy = |frame: &serde_json::Value| frame.pointer("/params/sandboxPolicy").is_some();
    assert!(!frames.iter().any(has_policy), "{frames:?}");
    let resume = daemon.first_params("thread/resume").expect("a resume");
    let saved = resume.get("config").expect("a definition").clone();
    let name = saved
        .get("default_permissions")
        .and_then(|name| name.as_str());
    let profile = saved.pointer(&format!("/permissions/{}", name.unwrap()));
    let entry = |key: &str| profile.and_then(|profile| profile.pointer(key));
    // The last turn had the temp folder and its network.
    let shared = temp.path().canonicalize().unwrap();
    let files = entry("/filesystem").and_then(|files| files.as_object());
    assert_eq!(
        files.unwrap().get(shared.to_str().unwrap()),
        Some(&json!("write"))
    );
    assert_eq!(entry("/network/enabled"), Some(&json!(true)));
    let plain = saved_thread_config("thread-plain", repo.path()).await;
    assert_eq!(plain, Ok(None));
    let gone = saved_thread_config("thread-fenced", &repo.path().join("gone")).await;
    assert_eq!(gone, Err(NO_FOLDER));

    // This server is older than the profile and would ignore it on a pane.
    let cwd = repo.path().to_path_buf();
    let pane = ["codex", "--remote", "unix://", "-sworkspace-write"].map(String::from);
    let asked = pane.to_vec();
    let fenced = tokio::task::spawn_blocking(move || {
        crate::codex_profile::IN_FORCE.set(true);
        let argv = crate::codex_profile::fence_pane_argv(asked, &cwd);
        crate::codex_profile::IN_FORCE.set(false);
        argv
    });
    assert_eq!(fenced.await.unwrap(), pane);

    drop(daemon);
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(
        crate::codex_fake_daemon::Behavior {
            thread_id: "thread-fenced".to_string(),
            thread_cwd: repo.path().display().to_string(),
            ..crate::codex_fake_daemon::Behavior::quick()
        }
        .with_thread_sandbox(json!({"type": "dangerFullAccess"})),
    );
    // The server says that the profile is gone, or codex saved another setting.
    save("thread-fenced", none.clone());
    let refused = deliver_via_codex_daemon("thread-fenced", "hello").await;
    assert_eq!(refused, Err(ReviewStartError::Reason(NO_PROFILE)));
    revived.replace(vec![ours.clone(), none.clone()]);
    for turn in [&none, &ours] {
        save("thread-fenced", turn.clone());
        let refused = deliver_via_codex_daemon("thread-fenced", "hello").await;
        assert_eq!(refused, Err(ReviewStartError::Reason(NO_PROFILE)));
        let pane = ask_pane_client("thread-fenced", None).await;
        assert_eq!(pane, PaneClient::NoProfile);
    }
    assert!(daemon.first_params("turn/start").is_none());
    // codex writes the setting of a resume after its answer. The wait ends
    // with that line, not with the older one of the same profile.
    let codex_writes = async {
        tokio::time::sleep(Duration::from_millis(250)).await;
        revived.replace(vec![ours.clone(), none.clone(), ours.clone()]);
        save("thread-fenced", none.clone());
    };
    let waits = async {
        wait_for_saved_profile("thread-fenced").await;
        last_rollout_turn("thread-fenced").await
    };
    let ((), last) = tokio::join!(codex_writes, waits);
    assert!(last.fenced && !last.dropped, "it did not wait");
    let receipt =
        crate::mail_receipt::demotion("m", Some(NO_PROFILE), 0.0, None, None, None, None, None);
    assert!(receipt.contains("a person must answer in the pane"));
    assert!(thread_waits(NO_PROFILE));
    // Only the row remembers it after a turn with another setting.
    let row = |had_profile| ThreadRecord {
        settled: crate::launch_access::Settled {
            row: Default::default(),
            basis: crate::launch_access::Basis::CodexFile,
            differs: Vec::new(),
        },
        name: "t".to_string(),
        full_access: false,
        granted_roots: Vec::new(),
        typed_roots: Vec::new(),
        bypass_hook_trust: None,
        had_profile,
        stopped: false,
    };
    revived.replace(Vec::new());
    save("thread-plain", none.clone());
    let plain = last_rollout_turn("thread-plain").await;
    assert!(plain.lost_profile(Some(&row(true))));
    assert!(!plain.lost_profile(Some(&row(false))) && !plain.lost_profile(None));
    // A thread that never had the profile keeps its older policy.
    let sent = deliver_via_codex_daemon("thread-plain", "hello").await;
    assert!(sent.is_ok(), "{sent:?}");
    let turn = daemon.first_params("turn/start").expect("turn ran");
    let policy = turn.pointer("/sandboxPolicy/type");
    assert_eq!(policy, Some(&json!("workspaceWrite")), "{turn}");
    revived.replace(vec![ours]);
    save("thread-fenced", none);

    // The server holds the thread now. A pane client from long before the
    // server's start is still stopped, and a server that is gone says nothing.
    let socket = codex_app_server_socket_path();
    let state = socket.ancestors().nth(2).unwrap().join("app-server-daemon");
    std::fs::create_dir_all(&state).unwrap();
    let record = r#"{"pid": 1, "processStartToken": 100000000}"#;
    std::fs::write(state.join("daemon.pid"), record).unwrap();
    for (started, expected) in [
        (Some(200_000_000), PaneClient::Takes),
        (Some(70_000_000), PaneClient::Unsure),
        (None, PaneClient::Unsure),
        (Some(10), PaneClient::Stopped),
    ] {
        let pane = ask_pane_client("thread-fenced", started).await;
        assert_eq!(pane, expected, "{started:?}");
    }
    // The loader stays connected after it reports, for the pane to attach.
    let reported = std::cell::Cell::new(false);
    let load = load_saved_thread("thread-fenced".to_string(), || reported.set(true));
    let left = tokio::time::timeout(Duration::from_secs(2), load).await;
    assert!(reported.get() && left.is_err(), "{left:?}");

    std::fs::remove_file(&socket).unwrap();
    let pane = ask_pane_client("thread-fenced", Some(10)).await;
    assert_eq!(pane, PaneClient::Silent);
}

/// A pane that started with no message has the profile in its row and no turn.
/// The server says whether the thread still has it, and the older policy never
/// goes along.
#[tokio::test]
async fn a_thread_with_no_turn_gets_mail_only_under_its_profile() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::path_test_guard();
    let home = tempfile::tempdir().unwrap();
    let registry = crate::paths::AgentsHome::at(home.path()).registry_json();
    crate::state::update_registry(&registry, |registry| {
        registry.entries.push(crate::state::RegistryEntry {
            name: "t-new".to_string(),
            cwd: "/repo".to_string(),
            harness: Some("codex".to_string()),
            harness_session_id: Some("thread-new".to_string()),
            turn_policy_source: Some("profile".to_string()),
            ..Default::default()
        });
    })
    .unwrap();
    let _agents_home =
        crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", home.path().to_str().unwrap());
    let refused = Err(ReviewStartError::Reason(NO_PROFILE));
    for (profile, sent, pane) in [
        ("fno-bounded-1", Ok(()), PaneClient::Unsure),
        (":workspace", refused, PaneClient::NoProfile),
    ] {
        let daemon =
            crate::codex_fake_daemon::FakeDaemon::start(crate::codex_fake_daemon::Behavior {
                thread_id: "thread-new".to_string(),
                unsaved: Some(profile),
                ..crate::codex_fake_daemon::Behavior::quick()
            });
        assert_eq!(ask_pane_client("thread-new", None).await, pane);
        assert_eq!(deliver_via_codex_daemon("thread-new", "hello").await, sent);
        let name = daemon.first_params("thread/name/set").expect("a name");
        assert_eq!(name.get("name"), Some(&json!("t-new")));
        let turn = daemon.first_params("turn/start");
        assert_eq!(turn.is_some(), sent.is_ok());
        assert!(turn.is_none_or(|turn| turn.get("sandboxPolicy").is_none()));
    }
    // Someone stopped the worker. Its mail starts no turn, by any route.
    crate::state::update_registry(&registry, |registry| {
        let row = registry.entries.first_mut().expect("the row");
        row.status = crate::AgentStatus::Exited;
        crate::state::record_stop(row, "stop-command", None);
    })
    .unwrap();
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(crate::codex_fake_daemon::Behavior {
        thread_id: "thread-new".to_string(),
        ..crate::codex_fake_daemon::Behavior::quick()
    });
    let sent = deliver_state_via_codex_daemon("thread-new", "hello").await;
    assert_eq!(sent, fno_mail::state::DeliveryState::failed(STOPPED));
    let sent = deliver_via_codex_daemon_sync("thread-new", "settle-watch", "hello");
    assert_eq!(sent, Err(ReviewStartError::Reason(STOPPED)));
    // A pause of its loops holds a direct notice as well, with a row or without.
    let paused = Err(ReviewStartError::Reason(crate::mail_receipt::LOOPS_PAUSED));
    crate::resume_gate::tests::write_session_pause(
        &crate::paths::AgentsHome::at(home.path()),
        "thread-new",
    );
    for has_row in [true, false] {
        crate::state::update_registry(&registry, |registry| {
            registry.entries.retain(|_| has_row);
            if let Some(row) = registry.entries.first_mut() {
                row.mark_opened();
            }
        })
        .unwrap();
        let sent = deliver_via_codex_daemon_sync("thread-new", "settle-watch", "hello");
        assert_eq!(sent, paused, "row: {has_row}");
    }
    assert!(daemon.received().is_empty(), "nothing reached the server");
}

/// A mail load of a dropped worker thread carries the worker config: every
/// plugin but one fno goes dark, and Codex reviews its hooks. A row without an
/// access record cannot turn that review off. The user's own dropped thread
/// keeps a frame without a `config` key.
#[tokio::test]
async fn a_dropped_worker_thread_loads_with_its_fno_hooks_and_the_users_own_does_not() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::path_test_guard();
    let home = tempfile::tempdir().unwrap();
    let registry = crate::paths::AgentsHome::at(home.path()).registry_json();
    crate::state::update_registry(&registry, |registry| {
        let mut entry = crate::state::RegistryEntry::default();
        entry.name = "t-worker".to_string();
        entry.cwd = "/repo".to_string();
        entry.harness = Some("codex".to_string());
        entry.harness_session_id = Some("thread-worker".to_string());
        entry.origin = Some("spawn".to_string());
        entry.harness_args = vec!["-c".to_string(), "bypass_hook_trust=true".to_string()];
        registry.entries.push(entry);
    })
    .unwrap();
    let _agents_home =
        crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", home.path().to_str().unwrap());
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(crate::codex_fake_daemon::Behavior {
        thread_id: "thread-worker".to_string(),
        cold_thread: true,
        ..crate::codex_fake_daemon::Behavior::quick()
    });
    let daemon_home = codex_app_server_socket_path()
        .ancestors()
        .nth(2)
        .expect("daemon home resolves from the control socket")
        .to_path_buf();
    std::fs::write(
        daemon_home.join("config.toml"),
        "[plugins.\"fno@fno\"]\nenabled = true\n\n[plugins.\"rust-skills@rust-skills\"]\nenabled = true\n\n[mcp_servers.rea]\ncommand = \"rea\"\n",
    )
    .unwrap();
    let sent = deliver_via_codex_daemon("thread-worker", "hello").await;
    assert!(sent.is_ok(), "{sent:?}");
    let load = daemon
        .first_params("thread/resume")
        .expect("the dropped thread was loaded");
    assert_eq!(load.get("threadId"), Some(&json!("thread-worker")));
    let config = load.get("config").expect("the load carries a config");
    assert_eq!(config.get("bypass_hook_trust"), None, "{config}");
    assert_eq!(
        config.pointer("/plugins/rust-skills@rust-skills/enabled"),
        Some(&json!(false))
    );
    assert!(
        config
            .get("plugins")
            .and_then(|plugins| plugins.get("fno@fno"))
            .is_none(),
        "{config}"
    );
    assert_eq!(config.get("mcp_servers.rea.enabled"), Some(&json!(false)));

    // The user's own dropped thread loads under the frame it always had: no
    // registry row, no saved profile, no `config` key.
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(crate::codex_fake_daemon::Behavior {
        thread_id: "thread-own".to_string(),
        cold_thread: true,
        ..crate::codex_fake_daemon::Behavior::quick()
    });
    let sent = deliver_via_codex_daemon("thread-own", "hello").await;
    assert!(sent.is_ok(), "{sent:?}");
    let load = daemon
        .first_params("thread/resume")
        .expect("the dropped thread was loaded");
    assert!(load.get("config").is_none(), "{load}");

    // A registry row alone is not a worker: a session a person joined by
    // hand carries origin operator, and keeps its own hook review, so its
    // frame also stays without a `config` key.
    crate::state::update_registry(&registry, |registry| {
        let mut entry = crate::state::RegistryEntry::default();
        entry.name = "t-joined".to_string();
        entry.cwd = "/repo".to_string();
        entry.harness = Some("codex".to_string());
        entry.harness_session_id = Some("thread-joined".to_string());
        entry.origin = Some("operator".to_string());
        registry.entries.push(entry);
    })
    .unwrap();
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(crate::codex_fake_daemon::Behavior {
        thread_id: "thread-joined".to_string(),
        cold_thread: true,
        ..crate::codex_fake_daemon::Behavior::quick()
    });
    let sent = deliver_via_codex_daemon("thread-joined", "hello").await;
    assert!(sent.is_ok(), "{sent:?}");
    let load = daemon
        .first_params("thread/resume")
        .expect("the dropped thread was loaded");
    assert!(load.get("config").is_none(), "{load}");
}

/// A provider action that loads a dropped worker thread carries the hook choice
/// typed at its start, once the access is on record, and nothing else.
#[tokio::test]
async fn a_provider_action_loads_a_worker_thread_with_its_typed_hook_choice() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::path_test_guard();
    let home = tempfile::tempdir().unwrap();
    let at = home.path().to_str().unwrap();
    let _agents_home = crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", at);
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", at);
    let row = crate::state::RegistryEntry {
        name: "t-worker".to_string(),
        cwd: "/repo".to_string(),
        harness: Some("codex".to_string()),
        harness_session_id: Some("thread-worker".to_string()),
        origin: Some("spawn".to_string()),
        harness_args: vec!["-c".to_string(), "bypass_hook_trust=true".to_string()],
        ..Default::default()
    };
    let access = crate::launch_access::Access::of(&row);
    let registry = crate::paths::AgentsHome::at(home.path()).registry_json();
    crate::state::update_registry(&registry, |registry| registry.entries.push(row)).unwrap();
    for wanted in [None, Some(json!({"bypass_hook_trust": true}))] {
        if wanted.is_some() {
            access.record("thread-worker", "test").unwrap();
        }
        let daemon =
            crate::codex_fake_daemon::FakeDaemon::start(crate::codex_fake_daemon::Behavior {
                thread_id: "thread-worker".to_string(),
                cold_thread: true,
                ..crate::codex_fake_daemon::Behavior::quick()
            });
        let opened = crate::codex_thread::CodexThread::resume_for_control("/repo", "thread-worker");
        opened.await.expect("the action opens the thread");
        let load = daemon.first_params("thread/resume").expect("a load");
        assert_eq!(load.get("config"), wanted.as_ref(), "{load}");
    }
}

/// A newest `turn_context` whose policy is unreadable stops the rollout
/// read: the lane falls back to the probe instead of echoing an older
/// turn's policy, so the older policy's own roots never ride.
#[tokio::test]
async fn mail_turn_falls_back_to_probe_when_newest_policy_unreadable() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _guard = crate::path_test_guard();
    // The fake daemon repoints CODEX_HOME at its own home for the socket,
    // so the rollout must live under THAT home for the lane's read to
    // find it; resolve it the way deliver() resolves the socket.
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(
        crate::codex_fake_daemon::Behavior::quick().with_thread_sandbox(json!({
            "type": "workspaceWrite", "writableRoots": ["/tmp/fno-t13-own"]
        })),
    );
    let daemon_home = codex_app_server_socket_path()
        .parent()
        .and_then(|socket_dir| socket_dir.parent())
        .expect("daemon home resolves from the control socket")
        .to_path_buf();
    let sessions = daemon_home.join("sessions/2026/11/06");
    std::fs::create_dir_all(&sessions).unwrap();
    let rollout = sessions.join("rollout-2026-11-06T03-19-27-thread-unreadable.jsonl");
    std::fs::write(
            &rollout,
            concat!(
                r#"{"timestamp":"2026-11-06T11:19:30Z","type":"turn_context","payload":{"sandbox_policy":{"type":"workspace-write","writable_roots":["/repo/.git"]}}}"#,
                "\n",
                r#"{"timestamp":"2026-11-06T13:20:44Z","type":"turn_context","payload":{}}"#,
                "\n",
            ),
        )
        .unwrap();
    let result = deliver_via_codex_daemon("thread-unreadable", "hello FALLBACK").await;
    assert!(result.is_ok(), "delivery must succeed: {result:?}");
    let turn = daemon.first_params("turn/start").expect("turn ran");
    let roots: Vec<String> = turn
        .get("sandboxPolicy")
        .and_then(|policy| policy.get("writableRoots"))
        .and_then(|v| v.as_array())
        .expect("writableRoots rode the turn")
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert!(
        roots.contains(&"/tmp/fno-t13-own".to_string()),
        "the probe answered and its own roots ride: {roots:?}"
    );
    assert!(
        !roots.contains(&"/repo/.git".to_string()),
        "the older policy's roots must not ride past an unreadable newest: {roots:?}"
    );
}

#[test]
fn an_env_token_rides_its_own_name_and_wins_over_the_probe() {
    let env =
        github_credential_env_from(Some("env-token".into()), None, || Some("cli-token".into()));
    assert_eq!(env, vec![("GH_TOKEN", "env-token".to_string())]);
    let github = github_credential_env_from(None, Some("actions-token".into()), || {
        Some("cli-token".into())
    });
    assert_eq!(github, vec![("GITHUB_TOKEN", "actions-token".to_string())]);
}

#[test]
fn a_blank_env_token_falls_through_to_the_cli_probe() {
    let env = github_credential_env_from(Some("  ".into()), Some("".into()), || {
        Some("  cli-token  ".into())
    });
    assert_eq!(env, vec![("GH_TOKEN", "cli-token".to_string())]);
}

#[test]
fn no_token_anywhere_leaves_the_boot_env_empty() {
    let env = github_credential_env_from(None, None, || None);
    assert!(env.is_empty());
    let blank_probe = github_credential_env_from(None, None, || Some("\n".into()));
    assert!(blank_probe.is_empty());
}

#[test]
fn boot_stderr_line_takes_the_last_non_empty_line_or_stays_empty() {
    assert_eq!(
        boot_stderr_line("warning: config unreadable\n\nfatal: bad config file\n"),
        "fatal: bad config file"
    );
    assert_eq!(boot_stderr_line("   \n\t\n"), "");
    assert_eq!(boot_stderr_line(""), "");
}

#[test]
fn boot_stderr_line_caps_the_line_length() {
    let long = format!("x{}", "x".repeat(BOOT_STDERR_LINE_CAP + 80));
    assert_eq!(
        boot_stderr_line(&long).chars().count(),
        BOOT_STDERR_LINE_CAP
    );
}
