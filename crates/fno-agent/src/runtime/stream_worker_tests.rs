use super::*;
use crate::protocol::{read_response, write_request};
use std::time::Instant;

// ---- idle-classifier unit tests -----------------------

fn log_ending_in(f: StreamFrame) -> FrameLog {
    let mut log = FrameLog::default();
    log.push(f);
    log
}

#[test]
fn at_rest_false_on_unclassifiable_frame_fails_live() {
    // AC1-ERR: a frame we cannot classify must fail LIVE (never idle), so a
    // garbled last frame never triggers an exit.
    assert!(!log_ending_in(StreamFrame::Other {
        type_name: "future".into()
    })
    .last_is_at_rest());
    assert!(!log_ending_in(StreamFrame::Malformed).last_is_at_rest());
}

// ---- worker integration tests (FAKE stream-json emitter) -----------
//
// NEVER spawn real `claude -p` (it spends plan credit). The fake emitter is
// a bash one-liner that, for each user turn it reads on stdin, emits the
// canonical frame sequence: user-echo receipt, a partial, the assistant
// reply, and a result.

fn tmp_home(tag: &str) -> PathBuf {
    use std::sync::atomic::AtomicU32;
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    PathBuf::from(format!("/tmp/fnosw{tag}{}_{}", std::process::id(), n))
}

const FAKE_EMITTER: &str = r#"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"s1"}'
while IFS= read -r line; do
  printf '%s\n' '{"type":"user","message":{"role":"user"}}'
  printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"par"}}}'
  printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"reply-text"}]}}'
  printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"reply-text"}'
done
"#;

fn fake_cfg(short_id: &str, home: &PathBuf, script: &str) -> StreamWorkerConfig {
    StreamWorkerConfig::new(
        short_id,
        home.clone(),
        std::env::temp_dir(),
        vec!["bash".to_string(), "-c".to_string(), script.to_string()],
    )
}

async fn start_worker(cfg: StreamWorkerConfig) -> PathBuf {
    let home = cfg.home.clone();
    let short_id = cfg.short_id.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            if let Err(e) = run(cfg).await {
                eprintln!("STREAM WORKER RUN ERROR: {e}");
            }
        });
    });
    let sock = AgentsHome::at(&home).worker_sock(&short_id);
    let start = Instant::now();
    while !sock.exists() && start.elapsed() < Duration::from_secs(20) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(sock.exists(), "stream worker socket never appeared");
    sock
}

async fn connect_retry(sock: &std::path::Path) -> UnixStream {
    let start = Instant::now();
    loop {
        match UnixStream::connect(sock).await {
            Ok(c) => return c,
            Err(_) if start.elapsed() < Duration::from_secs(3) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => panic!("connect to {} failed: {e}", sock.display()),
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn drive_turn_streams_reply_and_discriminates_echo() {
    let home = tmp_home("drive");
    let cfg = fake_cfg("swA", &home, FAKE_EMITTER);
    let sock = start_worker(cfg).await;
    let mut conn = connect_retry(&sock).await;

    // Drive one turn.
    write_request(
        &mut conn,
        &Request::new(1, "stream.write_turn", json!({"text": "hi"})),
    )
    .await
    .unwrap();
    let r = read_response(&mut conn).await.unwrap();
    assert!(!r.is_err(), "write_turn errored: {:?}", r.error());

    // Poll frames until a Result closes the turn.
    let mut cursor = 0u64;
    let mut all: Vec<Value> = Vec::new();
    let mut saw_result = false;
    for i in 0..400 {
        write_request(
            &mut conn,
            &Request::new(100 + i, "stream.read_frames", json!({"cursor": cursor})),
        )
        .await
        .unwrap();
        let resp = read_response(&mut conn).await.unwrap();
        let res = resp.result().unwrap();
        cursor = res["next"].as_u64().unwrap();
        for fr in res["frames"].as_array().unwrap() {
            all.push(fr.clone());
            if fr["kind"] == "result" {
                saw_result = true;
            }
        }
        if saw_result {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_result,
        "no result frame closed the turn; frames={all:?}"
    );

    let kinds: Vec<&str> = all.iter().filter_map(|f| f["kind"].as_str()).collect();
    assert!(kinds.contains(&"system"), "missing system/init: {kinds:?}");
    // The user-echo receipt is discriminated from the assistant reply.
    assert!(
        kinds.contains(&"user_echo"),
        "missing user_echo receipt: {kinds:?}"
    );
    let assistant = all.iter().find(|f| f["kind"] == "assistant").unwrap();
    assert_eq!(assistant["text"], "reply-text");
    let result = all.iter().find(|f| f["kind"] == "result").unwrap();
    assert_eq!(result["result"], "reply-text");
    assert_eq!(result["is_error"], false);

    write_request(&mut conn, &Request::new(9, "stream.shutdown", json!({})))
        .await
        .unwrap();
    let _ = read_response(&mut conn).await;
    std::fs::remove_dir_all(&home).ok();
}

#[tokio::test(flavor = "current_thread")]
async fn control_request_can_use_tool_is_answered_so_turn_never_hangs() {
    // a headless thread has no human to answer a permission gate,
    // so the worker must write a control_response or the turn hangs forever.
    // The fake child emits a can_use_tool for an OUT-OF-CWD path (cwd is
    // temp_dir), reads the worker's response off stdin into a capture file,
    // then closes the turn. No answer -> the child blocks on `read` -> no
    // result frame -> the poll below times out (the no-hang proof).
    let home = tmp_home("ctrl");
    std::fs::create_dir_all(&home).unwrap();
    let capture = home.join("ctrl-capture.jsonl");
    let script = format!(
        r#"
printf '%s\n' '{{"type":"system","subtype":"init","session_id":"s1"}}'
while IFS= read -r line; do
  printf '%s\n' '{{"type":"control_request","request_id":"req-1","request":{{"subtype":"can_use_tool","tool_name":"Read","input":{{"file_path":"/etc/passwd"}}}}}}'
  IFS= read -r resp
  printf '%s\n' "$resp" >> '{cap}'
  printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"done"}}'
done
"#,
        cap = capture.display()
    );
    let cfg = fake_cfg("swC", &home, &script);
    let sock = start_worker(cfg).await;
    let mut conn = connect_retry(&sock).await;

    write_request(
        &mut conn,
        &Request::new(1, "stream.write_turn", json!({"text": "do something"})),
    )
    .await
    .unwrap();
    let r = read_response(&mut conn).await.unwrap();
    assert!(!r.is_err(), "write_turn errored: {:?}", r.error());

    let mut cursor = 0u64;
    let mut saw_result = false;
    for i in 0..400 {
        write_request(
            &mut conn,
            &Request::new(100 + i, "stream.read_frames", json!({"cursor": cursor})),
        )
        .await
        .unwrap();
        let resp = read_response(&mut conn).await.unwrap();
        let res = resp.result().unwrap();
        cursor = res["next"].as_u64().unwrap();
        for fr in res["frames"].as_array().unwrap() {
            if fr["kind"] == "result" {
                saw_result = true;
            }
        }
        if saw_result {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_result,
        "turn never completed: the control_request was not answered (the child hung on stdin)"
    );

    let captured =
        std::fs::read_to_string(&capture).expect("worker must write a control_response to stdin");
    let v: Value = serde_json::from_str(captured.trim()).unwrap();
    assert_eq!(v["type"], "control_response");
    assert_eq!(v["response"]["subtype"], "success");
    assert_eq!(v["response"]["request_id"], "req-1");
    assert_eq!(
        v["response"]["response"]["behavior"], "deny",
        "an out-of-cwd Read must be denied: {v}"
    );

    write_request(&mut conn, &Request::new(9, "stream.shutdown", json!({})))
        .await
        .unwrap();
    let _ = read_response(&mut conn).await;
    std::fs::remove_dir_all(&home).ok();
}

#[tokio::test(flavor = "current_thread")]
async fn idle_worker_releases_and_drains_with_idle_release_reason() {
    // AC1-HP + AC1-UI: a hosted session at rest (last frame = init, no turn in
    // flight) with no reader/writer activity for the grace exits CLEAN - the
    // row is REMOVED (fully drained, so a re-adopt hits no name collision),
    // and the exit event carries the distinct reason "idle-release" so a
    // watcher renders it truthfully. The RAII claim guard releases on this
    // return like every other (covered by release_session_claim_drops_*).
    let home = tmp_home("idle");
    seed_live_row(&home, "swI");
    // Emit init, then block on stdin so the child stays ALIVE but idle (no
    // further frames, no turn). Last frame = system -> at rest.
    let script = r#"printf '%s\n' '{"type":"system","subtype":"init"}'; cat >/dev/null"#;
    let mut cfg = fake_cfg("swI", &home, script);
    cfg.idle_grace = Duration::from_millis(300);
    tokio::time::timeout(Duration::from_secs(30), run(cfg))
        .await
        .expect("idle worker did not exit within 30s")
        .expect("run() returned an error");

    let reg_path = AgentsHome::at(&home).registry_json();
    let r = state::load_registry(&reg_path).unwrap();
    assert!(
        r.entries.iter().all(|e| e.short_id != "swI"),
        "idle release must REMOVE the row (frees the host name for re-adopt), \
             not leave a lingering terminal row"
    );

    let events = AgentsHome::at(&home).events_jsonl();
    let text = crate::events::committed_journal_text(&events);
    let ev = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["type"] == "agent_exited" && v["data"]["lane"] == "stream")
        .expect("no agent_exited stream event emitted");
    assert_eq!(
        ev["data"]["reason"], "idle-release",
        "idle exit must carry reason=idle-release"
    );
    std::fs::remove_dir_all(&home).ok();
}

#[tokio::test(flavor = "current_thread")]
async fn mid_turn_silence_does_not_idle_exit() {
    // AC1-EDGE: a session inside a long tool call produces no frames
    // for a while, but its last frame is NOT a turn boundary (assistant text,
    // no result). The worker must stay alive PAST the grace - at-rest is
    // false regardless of how long it is quiet, so this is deterministic, not
    // a race. Proven by a ping surviving well after the grace.
    let home = tmp_home("midturn");
    // One turn ends at an assistant frame (no result), then blocks on stdin.
    // A user echo rides before the loop so the setup window is NOT at rest:
    // with only the init system frame, a runner-starved test process can
    // miss the grace between connect and the first write_turn, and the
    // worker correctly idle-exits before ever reading the turn.
    let script = r#"
printf '%s\n' '{"type":"system","subtype":"init"}'
printf '%s\n' '{"type":"user","message":{"role":"user"}}'
while IFS= read -r line; do
  printf '%s\n' '{"type":"user","message":{"role":"user"}}'
  printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"mid"}]}}'
done
"#;
    let mut cfg = fake_cfg("swM", &home, script);
    cfg.idle_grace = Duration::from_millis(300);
    let sock = start_worker(cfg).await;
    let mut conn = connect_retry(&sock).await;

    write_request(
        &mut conn,
        &Request::new(1, "stream.write_turn", json!({"text": "do a long thing"})),
    )
    .await
    .unwrap();
    let _ = read_response(&mut conn).await.unwrap();

    // Poll until the assistant frame lands, then STOP touching.
    let mut cursor = 0u64;
    let mut saw_assistant = false;
    for i in 0..100 {
        write_request(
            &mut conn,
            &Request::new(100 + i, "stream.read_frames", json!({"cursor": cursor})),
        )
        .await
        .unwrap();
        let res = read_response(&mut conn).await.unwrap();
        let res = res.result().unwrap();
        cursor = res["next"].as_u64().unwrap();
        if res["frames"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["kind"] == "assistant")
        {
            saw_assistant = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(saw_assistant, "assistant frame never arrived");

    // Wait well past the grace WITHOUT any read/write, then prove alive: ping
    // does not touch the idle timer, so a surviving pong means the worker
    // stayed up because the last frame was mid-turn (not at rest).
    tokio::time::sleep(Duration::from_millis(900)).await;
    write_request(&mut conn, &Request::new(9, "stream.ping", json!({})))
        .await
        .unwrap();
    let pong = read_response(&mut conn).await.unwrap();
    assert!(
        !pong.is_err() && pong.result().unwrap()["pong"] == true,
        "worker idle-exited during a mid-turn (last frame was not a boundary)"
    );

    write_request(&mut conn, &Request::new(99, "stream.shutdown", json!({})))
        .await
        .unwrap();
    let _ = read_response(&mut conn).await;
    std::fs::remove_dir_all(&home).ok();
}

#[tokio::test(flavor = "current_thread")]
async fn held_open_silent_connection_still_idle_exits() {
    // Finding 2 (codex P2 on PR#237): the run loop's liveness tick is not
    // polled while a connection is being served, so serve_connection runs the
    // idle check itself. A client that connects and then goes SILENT (holds
    // the socket open, sends no request) must NOT wedge an at-rest child past
    // its grace. Held continuously from spawn, the ONLY path that can trigger
    // the drain is serve_connection's per-read timeout.
    let home = tmp_home("heldopen");
    seed_live_row(&home, "swH");
    let script = r#"printf '%s\n' '{"type":"system","subtype":"init"}'; cat >/dev/null"#;
    let mut cfg = fake_cfg("swH", &home, script);
    cfg.idle_grace = Duration::from_millis(300);
    let sock = start_worker(cfg).await;

    // Open a connection and hold it WITHOUT ever sending a request.
    let _conn = connect_retry(&sock).await;

    let reg_path = AgentsHome::at(&home).registry_json();
    let mut drained = false;
    for _ in 0..200 {
        if let Ok(r) = state::load_registry(&reg_path) {
            if r.entries.iter().all(|e| e.short_id != "swH") {
                drained = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        drained,
        "a silent held-open connection wedged idle reaping (Finding 2)"
    );
    std::fs::remove_dir_all(&home).ok();
}

fn seed_live_row(home: &PathBuf, short_id: &str) {
    let reg_path = AgentsHome::at(home).registry_json();
    let sid = short_id.to_string();
    state::update_registry(&reg_path, |r| {
        r.entries.push(state::RegistryEntry {
            substrate: None,
            node: None,
            spawned_by_session: None,
            spawned_by_harness: None,
            spawned_by_cwd: None,
            launch_account: None,
            related_session_id: None,
            name: sid.clone(),
            short_id: sid.clone(),
            // Fixture: makes no claim about what created the row.
            origin: None,
            legacy_provider: String::new(),
            provider: None,
            model: None,
            model_basis: None,
            effort: None,
            harness: Some("claude".into()),
            harness_session_id: None,
            predecessor_session_ids: Vec::new(),
            forked_from_session_id: None,
            route_provider_id: None,
            model_name: None,
            account_record_id: None,
            cwd: "/tmp".into(),
            project_root: String::new(),
            session_id: None,
            spawn_trigger: None,
            legacy_claude_short_id: None,
            claude_session_uuid: Some("uuid-x".into()),
            messaging_socket_path: None,
            codex_session_id: None,
            gemini_session_id: None,
            mcp_channel_id: None,
            host_mode: None,
            cc_session_id: None,
            status: AgentStatus::Live,
            last_message_at: None,
            created_at: "2026-06-09T00:00:00Z".into(),
            pid: None,
            pid_start_time: None,
            keeper_child_pid: None,
            log_path: None,
            last_reconciled_at: None,
            inside_leg: None,
            exited_at: None,
            mux: None,
            screen_state: None,
            role_level: None,
            role_scope: None,
            role_grantor: None,
            route_settings_path: None,
            fno_id: None,
            delivery_policy: None,
            sandbox_posture: None,
            git_grant: None,
            ..Default::default()
        });
    })
    .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn non_zero_child_exit_surfaces_exit_code_and_stderr() {
    // AC1-ERR: a claude -p that dies non-zero (bad id / auth failure) must
    // surface the exit code + stderr within a bounded window, not hang.
    let home = tmp_home("nzexit");
    let cfg = fake_cfg(
        "swN",
        &home,
        r#"printf '%s\n' 'AUTHFAIL-marker' >&2; exit 7"#,
    );
    // The child exits immediately, so run() returns once it detects EOF -
    // await it directly (timeout-guarded), then read the event. Deterministic;
    // no polling race under parallel load.
    tokio::time::timeout(Duration::from_secs(30), run(cfg))
        .await
        .expect("worker did not exit within 30s")
        .expect("run() returned an error");

    let events = AgentsHome::at(&home).events_jsonl();
    let text = crate::events::committed_journal_text(&events);
    let ev = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["type"] == "agent_exited" && v["data"]["lane"] == "stream")
        .expect("no agent_exited stream event emitted");
    assert_eq!(ev["data"]["reason"], "child_exited");
    assert_eq!(ev["data"]["exit_code"], 7);
    assert!(
        ev["data"]["stderr_tail"]
            .as_str()
            .unwrap_or("")
            .contains("AUTHFAIL-marker"),
        "stderr_tail missing the child's error: {:?}",
        ev["data"]["stderr_tail"]
    );
    std::fs::remove_dir_all(&home).ok();
}

// NOTE: the write_turn-to-dead-child broken-pipe path is intentionally not
// unit-tested here. Verifying it via a real reaped child is nondeterministic
// on macOS (the kernel's pipe read-end close can lag the wait() reap by a
// scheduling quantum, so a small write occasionally buffers and succeeds).
// The mapping is trivial-by-construction: write_turn propagates write_all's
// io::Error and handle() turns it into an ErrorCode::Internal response. A
// flaky test would cost more (CI noise) than this glue is worth.

#[test]
fn release_session_claim_drops_owned_lockfile() {
    let _env = crate::spawn::spawn_gate::tests::EnvPin::take(&["FNO_CLAIMS_ROOT"]);
    let td = tempfile::tempdir().unwrap();
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::set_var("FNO_CLAIMS_ROOT", td.path());
    let claim = SessionClaim {
        session_uuid: "uuid-rel".into(),
        claim_holder: "daemon:1".into(),
    };
    crate::claims::acquire(
        "session:uuid-rel",
        "daemon:1",
        crate::claims::AcquireOpts::default(),
    );
    release_session_claim(&claim);
    let (state, _) = crate::claims::status("session:uuid-rel", None);
    assert_eq!(state, crate::claims::ClaimState::Free);
}

#[test]
fn reacquire_pins_pid_liveness_to_the_worker_process() {
    let _env = crate::spawn::spawn_gate::tests::EnvPin::take(&["FNO_CLAIMS_ROOT"]);
    // the re-acquire pins PID-liveness to THIS worker via a
    // same-holder idempotent re-acquire; the record's pid becomes the
    // worker's own process id.
    let td = tempfile::tempdir().unwrap();
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::set_var("FNO_CLAIMS_ROOT", td.path());
    let claim = SessionClaim {
        session_uuid: "uuid-re".into(),
        claim_holder: "stream:sw7".into(),
    };
    // Pre-anchor to a stand-in "daemon" pid, then reanchor to self.
    crate::claims::acquire(
        "session:uuid-re",
        "stream:sw7",
        crate::claims::AcquireOpts {
            pid: Some(999_999),
            ..Default::default()
        },
    );
    reacquire_session_claim_self_pid(&claim);
    let (_, rec) = crate::claims::status("session:uuid-re", None);
    let rec = rec.expect("claim survives reanchor");
    assert_eq!(rec.pid, Some(std::process::id() as i32));
    assert_eq!(rec.holder, "stream:sw7");
}

// ----: headless can_use_tool permission posture ----------

fn posture(cwd: &str, allowed: &[&str], restricted: &[&str]) -> Posture {
    Posture {
        cwd: PathBuf::from(cwd),
        allowed: allowed.iter().map(|s| s.to_string()).collect(),
        restricted: restricted.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn decide_default_denies_tool_not_in_allow_list() {
    let p = posture("/work/proj", &[], &[]);
    match p.decide("WebFetch", &json!({"url": "https://example.com"})) {
        ControlDecision::Deny(reason) => assert!(reason.contains("not wholesale-allowed")),
        other => panic!("expected default-deny, got {other:?}"),
    }
}

#[test]
fn path_escapes_cwd_denies_in_cwd_symlink_pointing_outside() {
    // codex P1 (PR #484): a symlink INSIDE cwd that points OUTSIDE must be
    // refused. A purely lexical check would treat `out/secret` as confined.
    let cwd = tmp_home("symcwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let outside = tmp_home("symout");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret"), "x").unwrap();
    let canon_cwd = std::fs::canonicalize(&cwd).unwrap();
    // cwd/out -> outside (a pre-existing in-cwd symlink; no Bash needed).
    std::os::unix::fs::symlink(&outside, cwd.join("out")).unwrap();

    // out/secret resolves (via the symlink) to outside/secret -> escapes.
    assert!(
        path_escapes_cwd(&canon_cwd, "out/secret"),
        "in-cwd symlink pointing outside must be detected as escaping"
    );
    // A real in-cwd file does not escape.
    std::fs::write(cwd.join("inside.txt"), "y").unwrap();
    assert!(!path_escapes_cwd(&canon_cwd, "inside.txt"));
    std::fs::remove_dir_all(&cwd).ok();
    std::fs::remove_dir_all(&outside).ok();
}

#[test]
fn build_control_response_allow_has_exact_nested_wire_shape() {
    let line = build_control_response(
        "req-9",
        &ControlDecision::Allow(json!({"command": "git status"})),
    );
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["type"], "control_response");
    assert_eq!(v["response"]["subtype"], "success");
    assert_eq!(v["response"]["request_id"], "req-9");
    assert_eq!(v["response"]["response"]["behavior"], "allow");
    assert_eq!(
        v["response"]["response"]["updatedInput"]["command"],
        "git status"
    );
}
