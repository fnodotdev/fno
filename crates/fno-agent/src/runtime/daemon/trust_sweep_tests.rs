use super::*;

// The auto-answer: a codex pane parked on the folder-trust modal is
// answered with its pinned key and the attempt is journaled; a claude
// permission row is never answered; the 60s interval floor holds.
#[test]
fn the_daemon_answers_a_parked_codex_trust_modal_and_journals_it() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home_dir = tempfile::tempdir().unwrap();
    let saved_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", home_dir.path());
    let events = home_dir.path().join("events-test.jsonl");
    let emitter = EventEmitter::new(&events, "daemon");

    // Registry: one live codex row joined to the stub pane.
    let reg = crate::state::Registry {
        entries: vec![{
            let mut e = crate::state::RegistryEntry::default();
            e.name = "trust-me".into();
            e.harness = Some("codex".into());
            e.status = crate::AgentStatus::Live;
            e.fno_id = Some("fid-77".into());
            e.cwd = "/tmp/trust-target".into();
            e
        }],
        ..Default::default()
    };
    crate::registry_store::seed_raw(
        AgentsHome::from_env().registry_json(),
        serde_json::to_string(&reg).unwrap(),
    );

    // A stand-in mux server: pane 9 shows the codex 1.x trust modal.
    let ls_path = home_dir.path().join("ls.json");
    let read_path = home_dir.path().join("read.txt");
    std::fs::write(
        &ls_path,
        r#"[{"pane_id":9,"squad_id":1,"tab_id":1,"cwd":"/tmp","child_pid":null,"title":null,"fno_id":"fid-77"}]"#,
    )
    .unwrap();
    std::fs::write(
        &read_path,
        "Folder access\n/tmp\nTrust this folder?\n\n› 1. Trust and continue\n  2. Back to Agent Command Center",
    )
    .unwrap();
    let mux_dir = home_dir.path().join("mux");
    std::fs::create_dir_all(&mux_dir).unwrap();
    let _mux = crate::claims::EnvVarGuard::set("FNO_MUX_DIR", mux_dir.to_str().unwrap());
    let _server_name = crate::claims::EnvVarGuard::set("FNO_SERVER", "main");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sock = mux_dir.join("main.sock");
    let server = crate::scrape::tests::serve_fake_mux(
        &sock,
        ls_path.clone(),
        read_path.clone(),
        stop.clone(),
    );

    let sent = std::sync::Mutex::new(None);
    let home = AgentsHome::from_env();
    let answered = trust_answer_sweep(&home, &emitter, 1_000, &|pane, key| {
        *sent.lock().unwrap() = Some((pane, key.to_string()));
        true
    });
    assert_eq!(answered, 1);
    assert_eq!(
        sent.lock().unwrap().as_ref(),
        Some(&(9u64, "1".to_string()))
    );

    // The journal names the row, the pane, the answer, and the landing;
    // the store commit is the emitter's acknowledgement boundary.
    let store = crate::event_store::store_path(&events);
    let conn = crate::event_store::open_read(&store).unwrap();
    let line: String = conn
        .query_row(
            "SELECT line FROM events WHERE type = 'trust_prompt_answered'",
            [],
            |r| r.get(0),
        )
        .expect("the answer is journaled");
    assert!(line.contains("\"sent\":true"), "{line}");
    assert!(line.contains("\"holder\":\"trust-me\""), "{line}");

    // The interval floor: a pass 59s later answers nothing.
    let again = trust_answer_sweep(&home, &emitter, 1_059, &|_, _| {
        panic!("the floor holds");
    });
    assert_eq!(again, 0);

    // A claude permission row is report-only, never auto-answered.
    let reg = crate::state::Registry {
        entries: vec![{
            let mut e = crate::state::RegistryEntry::default();
            e.name = "claude-ask".into();
            e.harness = Some("claude".into());
            e.status = crate::AgentStatus::Live;
            e.fno_id = Some("fid-88".into());
            e.cwd = "/tmp/claude-target".into();
            e
        }],
        ..Default::default()
    };
    crate::registry_store::seed_raw(
        AgentsHome::from_env().registry_json(),
        serde_json::to_string(&reg).unwrap(),
    );
    std::fs::write(
        &ls_path,
        r#"[{"pane_id":12,"squad_id":1,"tab_id":1,"cwd":"/tmp","child_pid":null,"title":null,"fno_id":"fid-88"}]"#,
    )
    .unwrap();
    std::fs::write(&read_path, "Do you want to proceed?\n  ❯ 1. Yes\n  2. No").unwrap();
    let answered = trust_answer_sweep(&home, &emitter, 1_060, &|_, _| {
        panic!("claude approvals are never auto-answered");
    });
    assert_eq!(answered, 0);

    match saved_home {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = std::os::unix::net::UnixStream::connect(&sock);
    server.join().unwrap();
}
