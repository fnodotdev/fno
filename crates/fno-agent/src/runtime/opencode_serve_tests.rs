use super::*;

fn home(dir: &Path) -> AgentsHome {
    AgentsHome::at(dir.to_path_buf())
}

// A registry row for the name would produce the "already exists" refusal
// if the model gate ran after the lookup; the bare-model refusal must win
// so no serve ever starts for a launch that cannot run a turn.
#[test]
fn bare_model_refuses_before_the_registry_gate() {
    let dir = tempfile::tempdir().unwrap();
    let h = home(dir.path());
    let reg = serde_json::json!({
        "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
        "agents": [{
            "name": "oc",
            "harness": "opencode",
            "provider": "opencode",
            "cwd": "/x",
            "status": "live",
            "created_at": "2026-01-01T00:00:00Z",
        }],
    });
    crate::registry_store::seed_raw(&h.registry_json(), reg.to_string());
    let out = dispatch_opencode_serve_inner(
        &h,
        "oc",
        "hi",
        "fno/test",
        dir.path(),
        Some("glm-5.3-flash"),
        None,
        None,
        &[],
        "fno",
    );
    assert_eq!(out.exit_code, 2);
    assert!(
        out.stderr.contains("provider/model"),
        "names the shape: {}",
        out.stderr
    );
    assert!(
        out.stderr.contains("zai-coding-plan/glm-5.3-flash"),
        "names the remedy: {}",
        out.stderr
    );
}

#[test]
fn port_scan_finds_the_measured_log_line() {
    let log =
        "INFO stuff\nwarn noise\nopencode server listening on http://127.0.0.1:59971\nlater lines";
    assert_eq!(serve_port_from_log(log), Some(59971));
    // 2.x: `server listening on <url>`, the host from its own formatter.
    assert_eq!(
        serve_port_from_log("server password x\nserver listening on http://localhost:4123/\n"),
        Some(4123)
    );
    assert_eq!(serve_port_from_log("no port here"), None);
    assert_eq!(serve_port_from_log(""), None);
}

#[test]
fn steering_readback_requires_a_message_id_after_high_water_mark() {
    let parse = |body: &str| api::messages_from_body(OpencodeContract::V1, body).unwrap();
    let before = parse(r#"[{"info": {"id": "msg_old"}, "parts": []}]"#);
    let after = parse(
        r#"[{"info": {"id": "msg_old"}, "parts": []},
                {"info": {"id": "msg_new"}, "parts": []}]"#,
    );

    assert_eq!(
        new_message_id_after(&after, &before).as_deref(),
        Some("msg_new")
    );
    assert_eq!(new_message_id_after(&before, &before), None);
}

// A fake serve: answers health, session create (echoes a canned ses id),
// and the permission merge; records every request line it saw.
struct FakeServe {
    addr: std::net::SocketAddr,
    requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl FakeServe {
    fn start(session_id: &str) -> FakeServe {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let sid = session_id.to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                // Read the full request (headers + body may arrive in
                // separate segments). Short timeout: stop reading at the
                // first quiet gap, which for these tiny requests is the
                // whole request. Closing with unread bytes would RST and
                // the client's read_to_end loses the response.
                let _ = stream.set_read_timeout(Some(Duration::from_millis(150)));
                let mut req = String::new();
                let mut buf = [0u8; 8192];
                loop {
                    match stream.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => req.push_str(&String::from_utf8_lossy(&buf[..n])),
                        Err(_) => break,
                    }
                }
                let line = req.lines().next().unwrap_or("").to_string();
                let body_start = req.split_once("\r\n\r\n").map(|(_, b)| b.to_string());
                // The line, then the body after a tab, so a test can read
                // what each request carried.
                seen.lock()
                    .unwrap()
                    .push(format!("{line}\t{}", body_start.as_deref().unwrap_or("")));
                let (status, body) = if line.starts_with("GET /api/info") {
                    (
                        "200 OK",
                        r#"{"version":"2.2.7","pid":1,"urls":[]}"#.to_string(),
                    )
                } else if line.starts_with("POST /api/session ") {
                    ("200 OK", format!(r#"{{"data":{{"id":"{sid}"}}}}"#))
                } else if line.starts_with("POST /api/session/") {
                    ("204 No Content", String::new())
                } else if line.starts_with("GET /global/health") {
                    ("200 OK", "{\"healthy\":true}".to_string())
                } else if line.starts_with("GET /session/") {
                    ("200 OK", format!("{{\"id\":\"{sid}\"}}"))
                } else if line.starts_with("POST /session?") {
                    (
                        "200 OK",
                        format!("{{\"id\":\"{sid}\",\"directory\":\"/w\"}}"),
                    )
                } else if line.starts_with("PATCH /session/") {
                    // Permission merge: assert the body carried rules.
                    let carried = body_start
                        .as_deref()
                        .unwrap_or("")
                        .contains("external_directory");
                    let body = if carried {
                        "true".to_string()
                    } else {
                        "false".to_string()
                    };
                    ("204 No Content", body)
                } else {
                    ("404 Not Found", "{}".to_string())
                };
                let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                let _ = stream.write_all(resp.as_bytes());
                // FIN so the client's read_to_end sees a clean EOF.
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        FakeServe { addr, requests }
    }
    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

const STUDIO_DECL: &str = "[model_routing.providers.studio64]\n\
    api_key_env = \"STUDIO64_API_KEY\"\n\
    openai = { base_url = \"http://studio64:6464/v1\" }\n\
    [model_routing.providers.studio64.models.\"qwen\"]\n\
    context = 1000\n";

/// A project whose `.fno/config.toml` declares studio64, pinned as the
/// machine config: only that file may define a provider.
fn declared_project(dir: &Path) -> PathBuf {
    let project = dir.join("project");
    std::fs::create_dir_all(project.join(".fno")).unwrap();
    std::fs::write(project.join(".fno/config.toml"), STUDIO_DECL).unwrap();
    std::env::set_var("FNO_CONFIG", project.join(".fno/config.toml"));
    project
}

fn seed_serve_state(h: &AgentsHome, fake: &FakeServe, providers: &[&str]) {
    let record = serde_json::json!({
        "base_url": fake.base_url(),
        "port": fake.addr.port(),
        "pid": 0,
        "token": "test-token",
        "providers": providers,
    });
    std::fs::write(serve_state_path(h), record.to_string()).unwrap();
}

#[test]
fn a_serve_that_carries_the_provider_is_reused_not_restarted() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let h = home(dir.path());
    let project = declared_project(dir.path());
    let fake = FakeServe::start("ses_reuse");
    seed_serve_state(&h, &fake, &["studio64"]);

    let serve = ensure_serve_with_provider(
        &h,
        &project,
        Some("studio64/qwen"),
        &crate::state::Registry::default(),
    )
    .expect("the serve already carries studio64");
    assert_eq!(serve.base_url, fake.base_url());
    let seen = fake.requests.lock().unwrap().join("\n");
    assert!(!seen.contains("/session/status"), "{seen}");
    assert!(serve_state_path(&h).exists());
    std::env::remove_var("FNO_CONFIG");
}

#[test]
fn a_missing_provider_on_a_serve_with_live_sessions_refuses_and_keeps_the_serve() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let h = home(dir.path());
    let project = declared_project(dir.path());
    let fake = FakeServe::start("ses_busy");
    seed_serve_state(&h, &fake, &[]);

    // The fake answers every status read with a non-idle shape, which the
    // rule reads as a live session.
    let err = ensure_serve_with_provider(
        &h,
        &project,
        Some("studio64/qwen"),
        &crate::state::Registry::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("studio64") && err.contains("fno restart"),
        "{err}"
    );
    assert!(
        serve_state_path(&h).exists(),
        "the serve must stay recorded"
    );
    std::env::remove_var("FNO_CONFIG");
}

#[test]
fn only_an_idle_status_reads_as_not_live() {
    assert!(status_body_is_live(r#"{"s":{"type":"busy"}}"#));
    assert!(status_body_is_live(r#"{"s":{"type":"retry"}}"#));
    assert!(status_body_is_live(r#"{"s":"unknown shape"}"#));
    assert!(!status_body_is_live(r#"{"s":{"type":"idle"}}"#));
    assert!(!status_body_is_live("{}"));
}

#[test]
fn unreadable_opencode_state_does_not_authorize_a_replacement() {
    use crate::harness_daemon::HarnessDaemonAdapter;

    let dir = tempfile::tempdir().unwrap();
    let h = home(dir.path());
    let adapter = OpenCodeDaemonAdapter::new(&h);

    assert!(!adapter.unreadable_state_may_boot());
}

#[test]
#[allow(clippy::indexing_slicing)] // asserts index the receipt and the driver argv
fn dispatch_mints_the_session_with_rules_and_launches_the_turn_driver() {
    let dir = tempfile::tempdir().unwrap();
    let h = home(dir.path());
    let fake = FakeServe::start("ses_dispatchtest1");

    // Point ensure_serve at the fake by pre-writing the state file, so no
    // real opencode boots in a unit test.
    let record = serde_json::json!({
        "base_url": fake.base_url(),
        "port": fake.addr.port(),
        "pid": 4242,
        "pid_start": 1,
        "token": "test-token",
    });
    std::fs::write(serve_state_path(&h), record.to_string()).unwrap();

    // A stub driver that records its argv beside the worker cwd: the seam
    // points the launch at it, so no real worker runs.
    let stub = crate::write_exec_stub(
        dir.path(),
        "driver-stub",
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > argv.txt\n",
    );

    let cwd = dir.path().join("w");
    std::fs::create_dir_all(&cwd).unwrap();
    let outcome = dispatch_opencode_serve_inner(
        &h,
        "wk-serve",
        "hello there",
        "op",
        &cwd,
        None,
        None,
        Some("x-aaaa"),
        &["/state/root".to_string()],
        &stub.to_string_lossy(),
    );

    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    let receipt: serde_json::Value = serde_json::from_str(outcome.stdout.trim()).unwrap();
    assert_eq!(receipt["session_id"], "ses_dispatchtest1");
    assert_eq!(receipt["binding"], "session-report");
    // The launcher reports on 1.x too, not only 2.x. No daemon answers in
    // this test, so the frame spools rather than reading "ok".
    assert_eq!(receipt.pointer("/session_report").unwrap(), "spooled");
    assert_eq!(
        receipt["permission_posture"],
        "user grants; fno answers asks (thread_permission)"
    );
    let reg = load_registry(&h.registry_json()).unwrap();
    assert!(reg.find("wk-serve").is_none(), "the adopt owns the row");
    // The launcher's own report claims the pending record directly (a local
    // file rename, independent of whether the daemon answers), so it no
    // longer sits in the pending lane once dispatch returns.
    let pending =
        crate::launch_record::pending_for_provider(h.root(), "zai", crate::claims::now_ms());
    assert!(pending.is_empty(), "claimed, not pending: {pending:?}");
    let claimed = crate::launch_record::claimed_edge(h.root(), "ses_dispatchtest1")
        .expect("the launcher's own report claims its pending record");
    assert_eq!(claimed.launch.name.as_deref(), Some("wk-serve"));
    assert_eq!(claimed.launch.node.as_deref(), Some("x-aaaa"));

    // The create body carries the worker rules: three denies and one
    // external_directory allow pair per writable dir.
    let requests = fake.requests.lock().unwrap().clone();
    let create = requests
        .iter()
        .find(|r| r.starts_with("POST /session?directory="))
        .unwrap_or_else(|| panic!("fno mints the session: {requests:?}"));
    let body: serde_json::Value = serde_json::from_str(create.split_once('\t').unwrap().1).unwrap();
    assert_eq!(body["title"], "wk-serve");
    let rules = body["permission"].as_array().unwrap();
    let denied: Vec<&str> = rules
        .iter()
        .filter(|r| r["action"] == "deny" && r["pattern"] == "*")
        .filter_map(|r| r["permission"].as_str())
        .collect();
    assert_eq!(denied, vec!["question", "plan_enter", "plan_exit"]);
    assert!(
        !body.to_string().contains("\"*\":\"allow\""),
        "no allow-all rides a session"
    );
    let allows: Vec<&str> = rules
        .iter()
        .filter(|r| r["permission"] == "external_directory")
        .filter_map(|r| r["pattern"].as_str())
        .collect();
    assert!(allows.contains(&"/state/root/*"), "{allows:?}");
    assert!(allows.iter().any(|p| p.ends_with("/w/*")), "{allows:?}");

    // The launch is detached, so the stub may not have written its file yet.
    let argv_path = cwd.join("argv.txt");
    for _ in 0..100 {
        if std::fs::metadata(&argv_path).is_ok_and(|m| m.len() > 0) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let launched = std::fs::read_to_string(&argv_path).unwrap();
    let lines: Vec<&str> = launched.lines().collect();
    assert_eq!(
        &lines[..5],
        ["agent", "internal", "runtime", "worker", "--opencode-turn"],
        "the driver lane: {launched}"
    );
    assert!(
        !launched.contains("opencode run") && !launched.contains("dangerously"),
        "no opencode writer and no skip flag: {launched}"
    );
    let spec: crate::opencode_turn::TurnSpec =
        serde_json::from_str(&std::fs::read_to_string(lines[5]).unwrap()).unwrap();
    assert_eq!(spec.session_id, "ses_dispatchtest1");
    assert_eq!(spec.worker.as_deref(), Some("wk-serve"));
    assert!(spec.message.contains("hello there"));
    assert_eq!(spec.model.as_deref(), Some(OPENCODE_DEFAULT_MODEL));
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(lines[5]).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "the spec holds the token: owner-only");
}

// 2.x has no `run --attach` and no `--command`: the launch mints the
// session over HTTP, starts the turn on the native command route, and
// names the minted id. Effort rides the model ref as its variant.
#[test]
#[allow(clippy::indexing_slicing)] // asserts index the receipt and the create body
fn a_2x_dispatch_launches_over_http_and_names_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let h = home(dir.path());
    let fake = FakeServe::start("ses_v2launch1");
    let record = serde_json::json!({
        "base_url": fake.base_url(),
        "pid": 4242,
        "pid_start": 1,
        "token": "test-token",
        "api": "2.x",
    });
    std::fs::write(serve_state_path(&h), record.to_string()).unwrap();
    // The launch sends the turn itself; the driver only answers asks.
    let stub = crate::write_exec_stub(
        dir.path(),
        "driver-stub",
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > argv.txt\n",
    );
    let cwd = dir.path().join("w");
    std::fs::create_dir_all(&cwd).unwrap();

    let outcome = dispatch_opencode_serve_inner(
        &h,
        "wk-v2",
        "/fno:target --no-merge x-1",
        "op",
        &cwd,
        Some("zai-coding-plan/glm-5.3-flash"),
        Some("high"),
        Some("x-aaaa"),
        &["/state/root".to_string()],
        &stub.to_string_lossy(),
    );

    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    let receipt: serde_json::Value = serde_json::from_str(outcome.stdout.trim()).unwrap();
    assert_eq!(receipt.pointer("/session_id").unwrap(), "ses_v2launch1");
    assert_eq!(
        receipt["permission_posture"],
        "user grants; fno answers asks (thread_permission)"
    );
    assert_eq!(receipt.pointer("/contract").unwrap(), "2.x");
    assert_eq!(receipt.pointer("/effort").unwrap(), "high");
    // The launcher reports itself (no live daemon in this test, so the
    // report spools quietly) rather than trusting the plugin's own
    // report, which carries no name or id on 2.x.
    assert_eq!(receipt.pointer("/session_report").unwrap(), "spooled");
    let requests = fake.requests.lock().unwrap().clone();
    let create = requests
        .iter()
        .find(|r| r.starts_with("POST /api/session "))
        .unwrap_or_else(|| panic!("no session create: {requests:?}"));
    let create: serde_json::Value =
        serde_json::from_str(create.split_once('\t').unwrap().1).unwrap();
    assert_eq!(
        create.pointer("/title").unwrap(),
        "wk-v2",
        "the plugin claims by title"
    );
    assert_eq!(
        create.pointer("/location/directory").unwrap(),
        &*cwd.to_string_lossy()
    );
    assert_eq!(
        create.pointer("/model").unwrap(),
        &serde_json::json!({"providerID": "zai-coding-plan", "id": "glm-5.3-flash", "variant": "high"})
    );
    let rules = create["permissions"].as_array().unwrap();
    assert!(
        rules.contains(&serde_json::json!(
            {"action": "external_directory", "resource": "/state/root/*", "effect": "allow"}
        )),
        "{rules:?}"
    );
    assert!(
        requests
            .iter()
            .any(|r| r.starts_with("POST /api/session/ses_v2launch1/command ")),
        "a slash seed rides the command route: {requests:?}"
    );
    assert!(
        !requests
            .iter()
            .any(|r| r.contains("/global/health") || r.starts_with("GET /session")),
        "no 1.x route reaches a 2.x serve: {requests:?}"
    );
    let argv_path = cwd.join("argv.txt");
    for _ in 0..100 {
        if std::fs::metadata(&argv_path).is_ok_and(|m| m.len() > 0) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let launched = std::fs::read_to_string(&argv_path).unwrap();
    let lines: Vec<&str> = launched.lines().collect();
    assert_eq!(
        &lines[..5],
        ["agent", "internal", "runtime", "worker", "--opencode-turn"],
        "the driver lane: {launched}"
    );
    let spec: crate::opencode_turn::TurnSpec =
        serde_json::from_str(&std::fs::read_to_string(lines[5]).unwrap()).unwrap();
    assert!(spec.v2, "the 2.x driver answers only");
}

// The launcher's own report must describe the opencode CHILD, never the
// process that calls dispatch. A lead or worker spawning this carries its
// own CLAUDE_JOB_DIR, FNO_AGENT_SELF and FNO_PANE; none of it is the
// child's identity, and the old `run_session_report` path (built for the
// child's own hook) would have read every one of them.
#[test]
fn a_dispatch_report_ignores_the_launchers_own_env_and_pane() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved_job = std::env::var_os("CLAUDE_JOB_DIR");
    let saved_self = std::env::var_os("FNO_AGENT_SELF");
    let saved_pane = std::env::var_os("FNO_PANE");

    let dir = tempfile::tempdir().unwrap();
    let h = home(dir.path());
    let fake = FakeServe::start("ses_envtest1");
    let record = serde_json::json!({
        "base_url": fake.base_url(),
        "port": fake.addr.port(),
        "pid": 4242,
        "pid_start": 1,
        "token": "test-token",
    });
    std::fs::write(serve_state_path(&h), record.to_string()).unwrap();
    let stub = crate::write_exec_stub(
        dir.path(),
        "driver-stub",
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > argv.txt\n",
    );
    let cwd = dir.path().join("w");
    std::fs::create_dir_all(&cwd).unwrap();

    let job_dir = dir.path().join("lead-job");
    std::fs::create_dir_all(&job_dir).unwrap();
    std::fs::write(
        job_dir.join("state.json"),
        serde_json::json!({"name": "the-lead"}).to_string(),
    )
    .unwrap();
    std::env::set_var("CLAUDE_JOB_DIR", &job_dir);
    std::env::set_var("FNO_AGENT_SELF", "the-lead");
    std::env::set_var("FNO_PANE", "99");

    let outcome = dispatch_opencode_serve_inner(
        &h,
        "wk-env-test",
        "hello",
        "op",
        &cwd,
        None,
        None,
        Some("x-aaaa"),
        &[],
        &stub.to_string_lossy(),
    );

    match saved_job {
        Some(v) => std::env::set_var("CLAUDE_JOB_DIR", v),
        None => std::env::remove_var("CLAUDE_JOB_DIR"),
    }
    match saved_self {
        Some(v) => std::env::set_var("FNO_AGENT_SELF", v),
        None => std::env::remove_var("FNO_AGENT_SELF"),
    }
    match saved_pane {
        Some(v) => std::env::set_var("FNO_PANE", v),
        None => std::env::remove_var("FNO_PANE"),
    }

    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    let receipt: serde_json::Value = serde_json::from_str(outcome.stdout.trim()).unwrap();
    assert_eq!(receipt.pointer("/session_report").unwrap(), "spooled");

    // The claim is a local file rename, independent of the daemon: the
    // child's own name claims the record, never the launcher's.
    let claimed = crate::launch_record::claimed_edge(h.root(), "ses_envtest1")
        .expect("the launcher's own report claims its pending record");
    assert_eq!(claimed.launch.name.as_deref(), Some("wk-env-test"));
    assert_eq!(claimed.launch.node.as_deref(), Some("x-aaaa"));

    // The spooled frame carries only the launcher's explicit facts: the
    // launch's own name, never the launcher's "the-lead", and no pane (the
    // launcher's own FNO_PANE=99 never rides).
    let spool = std::fs::read_to_string(h.agent_hooks_spool()).unwrap_or_default();
    let line = spool.lines().next_back().expect("one spooled frame");
    let frame: serde_json::Value = serde_json::from_str(line).unwrap();
    assert!(
        frame.pointer("/params/pane").is_none(),
        "no pane rides: {frame}"
    );
    assert_eq!(
        frame.pointer("/params/launch_record/name").unwrap(),
        "wk-env-test",
        "{frame}"
    );
    assert_eq!(
        frame.pointer("/params/launch_child_name").unwrap(),
        "wk-env-test",
        "{frame}"
    );
}

#[test]
fn dispatch_refuses_name_collision() {
    let dir = tempfile::tempdir().unwrap();
    let h = home(dir.path());
    std::fs::create_dir_all(h.registry_json().parent().unwrap()).unwrap();
    std::fs::write(
        &h.registry_json(),
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [{
                "name": "wk-taken",
                "harness": "opencode",
                "cwd": "/x",
                "status": "live",
                "created_at": "2026-01-01T00:00:00Z",
            }],
        })
        .to_string(),
    )
    .unwrap();
    let out = dispatch_opencode_serve_inner(
        &h,
        "wk-taken",
        "m",
        "op",
        Path::new("/tmp"),
        None,
        None,
        None,
        &[],
        "fno",
    );
    assert_eq!(out.exit_code, 2);
}

#[test]
fn an_agent_caller_is_refused_on_allow_and_a_human_falls_through() {
    let dir = tempfile::tempdir().unwrap();
    let h = home(dir.path());
    let agent = crate::spawn_gate_admission::AnswerCaller::agent("w-fix");
    let out = answer_registered_session_with_caller(&h, "oc", "allow_once", None, &agent);
    assert_eq!(out.exit_code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("only the user"), "{}", out.stderr);
    // The admit arms: a human caller and a deny answer pass the gate and
    // fail later on the registry read (empty home), never on the gate.
    let human = crate::spawn_gate_admission::AnswerCaller::human();
    let out = answer_registered_session_with_caller(&h, "oc", "allow_once", None, &human);
    assert_eq!(out.exit_code, 13, "{}", out.stderr);
    assert!(out.stderr.contains("has no registry row"), "{}", out.stderr);
    // An unproven caller reads the same as an agent: no positive proof,
    // no grant.
    let unproven = crate::spawn_gate_admission::AnswerCaller::unproven();
    let out = answer_registered_session_with_caller(&h, "oc", "allow_once", None, &unproven);
    assert_eq!(out.exit_code, 2, "{}", out.stderr);
    let out = answer_registered_session_with_caller(&h, "oc", "deny", None, &agent);
    assert_eq!(out.exit_code, 13, "{}", out.stderr);
}
