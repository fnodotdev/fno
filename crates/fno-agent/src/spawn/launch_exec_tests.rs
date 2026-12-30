use super::*;

/// The env-mutating tests take the crate's claims lock (one env suite at
/// a time) and snapshot the world pins: a sibling test's FNO_CONFIG would
/// otherwise name this test's config read mid-flight, and this test's
/// pins would leak into the sibling. FNO_STATE_DIR pins too, or the
/// settings write lands in the runner's real state root.
struct EnvPin {
    _lock: std::sync::MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvPin {
    fn take(dir: &Path) -> Self {
        let lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved: Vec<(&'static str, Option<std::ffi::OsString>)> = vec![
            ("FNO_AGENT_HOME", std::env::var_os("FNO_AGENT_HOME")),
            ("FNO_CONFIG", std::env::var_os("FNO_CONFIG")),
            (
                "FNO_GLOBAL_SETTINGS_PATH",
                std::env::var_os("FNO_GLOBAL_SETTINGS_PATH"),
            ),
            ("FNO_STATE_DIR", std::env::var_os("FNO_STATE_DIR")),
            ("FNO_AGENT_SELF", std::env::var_os("FNO_AGENT_SELF")),
            ("FNO_AGENT_HARNESS", std::env::var_os("FNO_AGENT_HARNESS")),
            ("FNO_HARNESS_NAME", std::env::var_os("FNO_HARNESS_NAME")),
            (
                "FNO_HARNESS_SESSION_ID",
                std::env::var_os("FNO_HARNESS_SESSION_ID"),
            ),
            (
                "FNO_NODE_CLAIM_HOLDER",
                std::env::var_os("FNO_NODE_CLAIM_HOLDER"),
            ),
        ];
        std::env::remove_var("FNO_CONFIG");
        std::env::remove_var("FNO_GLOBAL_SETTINGS_PATH");
        std::env::set_var("FNO_STATE_DIR", dir.join("state"));
        Self { _lock: lock, saved }
    }
}

impl Drop for EnvPin {
    fn drop(&mut self) {
        for (key, value) in &self.saved {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

/// A `.fno/config.toml` carrying the one row the tests' provider/model
/// axes resolve: its `launch` keeps the tests off the real claude.
fn stage_row(dir: &Path) {
    stage_row_with(dir, &format!("{BACKGROUNDED}; exit 0"));
}

/// The line a real `claude --bg` prints once the session exists.
const BACKGROUNDED: &str = "echo 'backgrounded \u{b7} 2ee23622 \u{b7} w'";

fn stage_row_with(dir: &Path, exit: &str) {
    std::fs::create_dir_all(dir.join(".fno")).unwrap();
    std::fs::write(
            dir.join(".fno/config.toml"),
            format!(
                "[[routing.models]]\nname = \"t-lane\"\nharness = \"claude\"\nmodel = \"tm-1\"\nroute = \"zai/tm-1\"\nlaunch = [\"sh\", \"-c\", \"{exit}\", \"{{name}}\", \"{{payload}}\"]\n"
            ),
        )
        .unwrap();
    crate::agents_config::read_as_machine_file(&dir.join(".fno/config.toml"));
}

/// The door's full path: the record lands pending (with the provider, so
/// the gate counts it), the fill runs, and the child's exit code comes
/// back. The lane resolves from a staged config row, so the test never
/// touches real claude.
#[test]
fn execs_the_native_line_and_writes_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let _env = EnvPin::take(dir.path());
    std::env::set_var("FNO_AGENT_HOME", dir.path().join("agents-home"));
    stage_row(dir.path());
    let out = exec_lane(&serde_json::json!({
        "harness": "claude", "name": "w1",
        "payload": "/fno:target x-aaaa",
        "launcher_session": "lead-1", "launcher_harness": "claude",
        "provider": "zai", "model": "tm-1", "node": "x-aaaa", "cwd": dir.path(),
    }))
    .unwrap();
    assert_eq!(out, 0);
    let home = crate::paths::AgentsHome::at(dir.path().join("agents-home"));
    let pending =
        crate::launch_record::pending_for_provider(home.root(), "zai", crate::claims::now_ms());
    assert_eq!(pending, vec!["w1".to_string()], "the record holds the lane");
}

/// A record with no parent proves nothing: the door refuses before the
/// record and before the exec.
#[test]
fn refuses_a_record_with_no_parent() {
    let dir = tempfile::tempdir().unwrap();
    let _env = EnvPin::take(dir.path());
    std::env::set_var("FNO_AGENT_HOME", dir.path().join("agents-home"));
    let error = exec_lane(&serde_json::json!({
        "harness": "claude", "name": "w1",
        "payload": "/fno:target x-aaaa",
    }))
    .unwrap_err();
    assert!(error.contains("launcher_session"), "{error}");
    let home = crate::paths::AgentsHome::at(dir.path().join("agents-home"));
    assert!(crate::launch_record::pending_for_provider(
        home.root(),
        "zai",
        crate::claims::now_ms()
    )
    .is_empty());
}

/// The child's own failure surfaces as its exit code: the launch may
/// have happened, so the record stays and the window lapses it. The lane
/// resolves from a staged failing row; the child's exit still wins.
#[test]
fn a_failing_child_returns_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let _env = EnvPin::take(dir.path());
    std::env::set_var("FNO_AGENT_HOME", dir.path().join("agents-home"));
    stage_row_with(dir.path(), "exit 3");
    let out = exec_lane(&serde_json::json!({
        "harness": "claude", "name": "w2",
        "payload": "/x",
        "launcher_session": "lead-1",
        "provider": "zai", "model": "tm-1", "cwd": dir.path(),
    }))
    .unwrap();
    assert_eq!(out, 3);
}

/// A child that exits 0 without printing the `backgrounded` line started
/// no session: the door refuses and names it instead of reporting a launch.
#[test]
fn a_zero_exit_with_no_backgrounded_line_is_a_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let _env = EnvPin::take(dir.path());
    std::env::set_var("FNO_AGENT_HOME", dir.path().join("agents-home"));
    stage_row_with(dir.path(), "exit 0");
    let error = exec_lane(&serde_json::json!({
        "harness": "claude", "name": "w3",
        "payload": "/x",
        "launcher_session": "lead-1",
        "provider": "zai", "model": "tm-1", "cwd": dir.path(),
    }))
    .unwrap_err();
    assert!(
        error.contains("no harness session started for w3"),
        "{error}"
    );
}

/// The native lane carries the worker identity into the actual child but
/// keeps the dispatch handover proof available for target init.
#[test]
fn native_child_gets_session_identity_and_handover_holder() {
    let dir = tempfile::tempdir().unwrap();
    let _env = EnvPin::take(dir.path());
    let capture = dir.path().join("child-env");
    std::env::set_var("FNO_AGENT_HOME", dir.path().join("agents-home"));
    std::env::set_var("FNO_NODE_CLAIM_HOLDER", "handover-w1");
    std::env::remove_var("FNO_AGENT_SELF");
    std::env::remove_var("FNO_AGENT_HARNESS");
    std::env::remove_var("FNO_HARNESS_NAME");
    stage_row_with(
        dir.path(),
        &format!("env > {}; {BACKGROUNDED}", capture.display()),
    );

    exec_lane(&serde_json::json!({
        "harness": "claude", "name": "w1",
        "payload": "/fno:target x-aaaa",
        "launcher_session": "lead-1", "provider": "zai", "model": "tm-1",
        "node": "x-aaaa", "cwd": dir.path(),
    }))
    .unwrap();

    let child_env = std::fs::read_to_string(capture).unwrap();
    assert!(child_env.lines().any(|line| line == "FNO_AGENT_SELF=w1"));
    assert!(child_env
        .lines()
        .any(|line| line == "FNO_AGENT_HARNESS=claude"));
    assert!(child_env
        .lines()
        .any(|line| line == "FNO_HARNESS_NAME=claude"));
    assert!(child_env
        .lines()
        .any(|line| line == "FNO_NODE_CLAIM_HOLDER=handover-w1"));
}

/// The streamed scan: a `backgrounded` line amends the pending record
/// with the head it names; the forward stays byte-faithful; a stream
/// with no head line leaves every record untouched.
#[test]
fn the_streamed_scan_amends_the_record_with_the_launched_head() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_string_lossy().into_owned();
    crate::launch_record::write_record(
        dir.path(),
        crate::launch_record::Launch {
            harness: "claude".into(),
            resume: None,
            name: Some("w-scan".into()),
            node: None,
            slot: None,
            provider: None,
            model: None,
            cwd: cwd.clone(),
        },
        "lead-1",
        Some("claude"),
        &cwd,
        1_000_000,
    )
    .unwrap();
    let stream = "noise first\n\
                      backgrounded \u{b7} 2ee23622 \u{b7} w-scan\n\
                      tail\n";
    let mut sink: Vec<u8> = Vec::new();
    let got = forward_scan(stream.as_bytes(), &mut sink, "w-scan", dir.path());
    assert_eq!(got.as_deref(), Some("2ee23622"));
    assert_eq!(sink, stream.as_bytes());
    let pending = dir.path().join("launches").join("pending");
    let path = std::fs::read_dir(&pending)
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .path();
    let record: crate::launch_record::Record =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(record.launch_short_id.as_deref(), Some("2ee23622"));
    // A stream with no backgrounded line amends nothing.
    let mut sink: Vec<u8> = Vec::new();
    let got = forward_scan("plain output\n".as_bytes(), &mut sink, "w-scan", dir.path());
    assert_eq!(got, None);
    assert_eq!(sink, "plain output\n".as_bytes());
}

/// A spawn-carried `--no-merge` rides the pending record the pool-spare
/// worker later claims, so `target init` can read it with no inherited env.
#[test]
fn the_no_merge_amend_survives_the_claim() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_string_lossy().into_owned();
    crate::launch_record::write_record(
        dir.path(),
        crate::launch_record::Launch {
            harness: "claude".into(),
            resume: None,
            name: Some("w-nm".into()),
            node: None,
            slot: None,
            provider: None,
            model: None,
            cwd: cwd.clone(),
        },
        "lead-1",
        Some("claude"),
        &cwd,
        1_000_000,
    )
    .unwrap();
    assert!(crate::launch_record::amend_launch_no_merge(
        dir.path(),
        "w-nm"
    ));
    let child = crate::launch_record::Child {
        harness: "claude".into(),
        session_id: "sess-nm".into(),
        cwd,
        name: Some("w-nm".into()),
        started_at_ms: 1_000_500,
        job_short: None,
    };
    assert!(crate::launch_record::claim(dir.path(), &child).is_some());
    assert!(crate::launch_record::claimed_no_merge(
        dir.path(),
        "sess-nm"
    ));
    assert!(!crate::launch_record::claimed_no_merge(dir.path(), "other"));
}
