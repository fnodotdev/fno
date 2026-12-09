use super::*;

/// Serializes the env-rung tests: the rungs read process-global state.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn record(holder: &str) -> crate::claims::ClaimRecord {
    crate::claims::ClaimRecord {
        schema_version: 1,
        key: "node:adopt-rung".into(),
        holder: holder.into(),
        acquired_at: 0,
        pid: None,
        host: String::new(),
        pid_unavailable: false,
        expires_at: None,
        reason: None,
        harness: None,
        session_id: None,
        pid_provenance: None,
        machine_id: None,
        metadata: Default::default(),
    }
}

fn seed_claimed_record(root: &Path, child: &str, worker: &str) {
    seed_launch(root, child, Some(worker), None);
}

fn seed_launch(root: &Path, child: &str, worker: Option<&str>, node: Option<&str>) {
    let record = crate::spawn::launch_record::Record {
        launch: crate::spawn::launch_record::Launch {
            harness: "claude".into(),
            name: worker.map(Into::into),
            node: node.map(Into::into),
            slot: None,
            provider: None,
            resume: None,
            model: None,
            cwd: "/tmp/seed".into(),
        },
        node_basis: None,
        launcher_session: "lead-lead".into(),
        launcher_harness: None,
        launcher_cwd: None,
        launched_at_ms: 0,
        command: String::new(),
        launch_short_id: None,
        child_session: Some(child.into()),
        claimed_at_ms: Some(0),
        no_merge: false,
    };
    let dir = root.join("launches").join("claimed");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{child}.json")),
        serde_json::to_string(&record).unwrap(),
    )
    .unwrap();
}

#[test]
fn a_handover_window_adopts_only_through_a_launch_record_naming_its_worker() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for var in [
        "FNO_NODE_CLAIM_HOLDER",
        "FNO_WORKER_NAME",
        "TARGET_SESSION_ID",
        "CODEX_THREAD_ID",
        "CLAUDE_CODE_SESSION_ID",
        "FNO_AGENT_HOME",
    ] {
        std::env::remove_var(var);
    }
    let minter = "a19c2d3e-aaaa-bbbb-cccc-000000000001";
    let beneficiary = "a19c2d3e-aaaa-bbbb-cccc-000000000002";
    let sibling = "a19c2d3e-aaaa-bbbb-cccc-000000000003";
    let worker = "t-no-such-worker";
    let holder = "spawn-handover:t-no-such-worker";
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_AGENT_HOME", home.path());
    // The beneficiary's record answers the worker's name; the minter's
    // own record (it was spawned too) answers a different name.
    seed_claimed_record(home.path(), beneficiary, worker);
    seed_claimed_record(home.path(), minter, "lead-m");
    let window = |session: &str| {
        let mut rec = record(holder);
        rec.pid_unavailable = true;
        rec.session_id = Some(session.into());
        rec
    };
    let pinned = window(beneficiary);
    let minted_by_minter = window(minter);
    assert!(pinned.metadata.is_empty() && minted_by_minter.metadata.is_empty());

    // The join alone: it adopts only when the window's recorded session
    // equals the env id AND the record that id names answers the worker.
    let root = home.path();
    assert!(handover_launch_record_names_session(
        root,
        worker,
        &pinned,
        Some(beneficiary)
    ));
    assert!(!handover_launch_record_names_session(
        root,
        worker,
        &pinned,
        Some(minter)
    ));
    assert!(!handover_launch_record_names_session(
        root,
        worker,
        &minted_by_minter,
        Some(beneficiary)
    ));
    assert!(!handover_launch_record_names_session(
        root,
        worker,
        &minted_by_minter,
        Some(minter)
    ));
    let stray = tempfile::tempdir().unwrap();
    seed_claimed_record(stray.path(), minter, worker);
    assert!(!handover_launch_record_names_session(
        stray.path(),
        worker,
        &pinned,
        Some(beneficiary)
    ));

    // The own-id rung adopts only a beneficiary stamp: a window naming
    // the minter, alone or as its own dispatcher, or the minter metadata
    // alone, refuses the minter's id.
    let stamp = |session: Option<&str>| {
        let mut rec = window(minter);
        rec.session_id = session.map(Into::into);
        rec.metadata
            .insert("dispatched_by_session".into(), minter.into());
        rec
    };
    assert!(handover_beneficiary_is(
        &stamp(Some(beneficiary)),
        Some(beneficiary)
    ));
    assert!(!handover_beneficiary_is(
        &stamp(Some(beneficiary)),
        Some(minter)
    ));
    for minted in [&minted_by_minter, &stamp(Some(minter)), &stamp(None)] {
        assert!(!handover_beneficiary_is(minted, Some(minter)));
    }

    // Through the chain, with no registry row and two disagreeing family
    // markers so own resolution yields nothing: the refused fleet state,
    // where the env id and its launch record are the only proof left.
    std::env::set_var("CODEX_THREAD_ID", sibling);
    std::env::set_var("CLAUDE_CODE_SESSION_ID", beneficiary);
    assert!(claim_names_current_session(holder, &pinned));
    // A child that inherited the minter's env id refuses the window
    // pinned to the beneficiary.
    std::env::set_var("CLAUDE_CODE_SESSION_ID", minter);
    assert!(!claim_names_current_session(holder, &pinned));
    // A window whose session_id IS the minter, with no stored metadata,
    // refuses the child carrying the minter's id: the record that id
    // names answers another worker. With no minter record at all, the
    // same window still refuses.
    assert!(!claim_names_current_session(holder, &minted_by_minter));
    std::fs::remove_file(
        root.join("launches")
            .join("claimed")
            .join(format!("{minter}.json")),
    )
    .unwrap();
    assert!(!claim_names_current_session(holder, &minted_by_minter));
    // With the minter's id as the only marker, whatever the resolver
    // makes of it, the minter-pinned window still refuses.
    std::env::remove_var("CODEX_THREAD_ID");
    assert!(!claim_names_current_session(holder, &minted_by_minter));

    // A carrier naming a DIFFERENT holder decides nothing; a foreign
    // live pid refuses.
    std::env::remove_var("CLAUDE_CODE_SESSION_ID");
    std::env::remove_var("CODEX_THREAD_ID");
    let mut rec = record("target-session:s-elsewhere");
    rec.pid = Some(999_999_999);
    std::env::set_var("FNO_NODE_CLAIM_HOLDER", "spawn-handover:t-other-w");
    assert!(!claim_names_current_session(&rec.holder, &rec));
    std::env::remove_var("FNO_NODE_CLAIM_HOLDER");
    std::env::remove_var("FNO_AGENT_HOME");
}

/// A `claude --bg` worker is forked by the daemon, so the only env it sees is
/// its `--settings` env block. The settings file the spawn writes must carry
/// both carriers, and the rungs must adopt the handover from them alone.
#[test]
fn a_bg_worker_adopts_its_handover_from_the_settings_env_alone() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _state = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let vars = [
        "FNO_NODE_CLAIM_HOLDER",
        "FNO_WORKER_NAME",
        "TARGET_SESSION_ID",
        "CODEX_THREAD_ID",
        "CLAUDE_CODE_SESSION_ID",
        "FNO_AGENT_HOME",
        "FNO_STATE_DIR",
    ];
    for var in vars {
        std::env::remove_var(var);
    }
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_AGENT_HOME", home.path());
    std::env::set_var("FNO_STATE_DIR", home.path());
    let holder = "spawn-handover:t-bg-worker";

    let base = home.path().join("floor.json");
    std::fs::write(&base, r#"{"env":{}}"#).unwrap();
    let settings = crate::route_settings::with_env(
        &base,
        &[
            ("FNO_WORKER_NAME", "t-bg-worker"),
            ("FNO_NODE_CLAIM_HOLDER", holder),
        ],
        home.path(),
    )
    .unwrap();
    let doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    let carried = doc.pointer("/env").unwrap().as_object().unwrap().clone();

    // The spawning shell has neither carrier; the worker has only the file's.
    assert!(!claim_names_current_session(holder, &record(holder)));
    for (key, value) in &carried {
        std::env::set_var(key, value.as_str().unwrap());
    }
    assert!(claim_names_current_session(holder, &record(holder)));
    std::env::remove_var("FNO_NODE_CLAIM_HOLDER");
    assert!(
        claim_names_current_session(holder, &record(holder)),
        "the worker-name rung alone adopts a handover named for it"
    );
    for var in vars {
        std::env::remove_var(var);
    }
}

#[test]
fn a_thread_window_adopts_through_the_launch_record_naming_its_node() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let thread = "b27d1e4f-aaaa-bbbb-cccc-000000000001";
    let stranger = "b27d1e4f-aaaa-bbbb-cccc-000000000002";
    let named = "b27d1e4f-aaaa-bbbb-cccc-000000000003";
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    // A thread launch carries no worker name: the title lands later, so the
    // stored registry row has no label to join on at the first turn.
    seed_launch(root, thread, None, Some("x-adopt"));
    seed_launch(root, named, Some("t-someone-else"), Some("x-adopt"));
    let mut window = record("spawn-handover:t-thread");
    window.key = "node:x-adopt".into();
    let worker = "t-thread";

    assert!(handover_launch_record_names_node(
        root,
        worker,
        &window,
        Some(thread)
    ));
    // No claimed record for the session: a spawner's own id never answers.
    assert!(!handover_launch_record_names_node(
        root,
        worker,
        &window,
        Some(stranger)
    ));
    // A record naming another worker belongs to that worker's window.
    assert!(!handover_launch_record_names_node(
        root,
        worker,
        &window,
        Some(named)
    ));
    // The window's node must equal the launch's node.
    let mut other_node = window.clone();
    other_node.key = "node:x-other".into();
    assert!(!handover_launch_record_names_node(
        root,
        worker,
        &other_node,
        Some(thread)
    ));
    assert!(!handover_launch_record_names_node(
        root, worker, &window, None
    ));
    // A launch stamped long after the window was minted is a later launch for
    // the same node.
    let mut older = window.clone();
    older.acquired_at = -3_600_000;
    assert!(!handover_launch_record_names_node(
        root,
        worker,
        &older,
        Some(thread)
    ));
}

#[test]
fn a_claude_worker_adopts_its_handover_with_an_inherited_codex_transcript_var() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _state = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let vars = [
        "FNO_NODE_CLAIM_HOLDER",
        "FNO_WORKER_NAME",
        "TARGET_SESSION_ID",
        "CODEX_THREAD_ID",
        "CODEX_COMPANION_TRANSCRIPT_PATH",
        "CLAUDE_CODE_SESSION_ID",
        "FNO_AGENT_HOME",
        "FNO_STATE_DIR",
    ];
    for var in vars {
        std::env::remove_var(var);
    }
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_AGENT_HOME", home.path());
    std::env::set_var("FNO_STATE_DIR", home.path());
    let sid = "919c005b-5f26-4c8c-a12c-ed0189262926";
    let holder = "spawn-handover:t-inherited";
    crate::state::update_registry(&home.path().join("registry.json"), |r| {
        r.entries.push(crate::state::RegistryEntry {
            name: "t-inherited".into(),
            harness: Some("claude".into()),
            harness_session_id: Some(sid.into()),
            ..Default::default()
        });
    })
    .unwrap();
    std::env::set_var("CLAUDE_CODE_SESSION_ID", sid);
    std::env::set_var(
        "CODEX_COMPANION_TRANSCRIPT_PATH",
        "/tmp/rollout-2026-11-13T00-00-00-0190aaaa-bbbb-cccc-dddd-eeeeeeeeeeee.jsonl",
    );
    assert!(
        claim_names_current_session(holder, &record(holder)),
        "an inherited codex lineage var must not hide the claude session's own row"
    );
    for var in vars {
        std::env::remove_var(var);
    }
}

/// The native lane gives its worker no env carrier, and the launch record or
/// the registry title can both be missing at the first `target start`. The
/// claude job record the daemon wrote at launch still names the worker.
#[test]
fn a_native_lane_worker_adopts_its_handover_from_the_claude_job_record() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _state = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let vars = [
        "FNO_NODE_CLAIM_HOLDER",
        "FNO_WORKER_NAME",
        "TARGET_SESSION_ID",
        "CODEX_THREAD_ID",
        "CLAUDE_CODE_SESSION_ID",
        "FNO_AGENT_HOME",
        "FNO_STATE_DIR",
        "CLAUDE_CONFIG_DIR",
    ];
    for var in vars {
        std::env::remove_var(var);
    }
    let prior_home = std::env::var_os("HOME");
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", home.path());
    std::env::set_var("FNO_AGENT_HOME", home.path().join("agents"));
    std::env::set_var("FNO_STATE_DIR", home.path());
    let worker = "t-native-worker";
    let holder = "spawn-handover:t-native-worker";
    let own = "c3a91f20-aaaa-bbbb-cccc-000000000001";
    let lead = "d4b02e31-aaaa-bbbb-cccc-000000000002";
    let seed_job = |sid: &str, name: &str| {
        let dir = crate::claude_ask::ClaudeHome::at(home.path()).jobs_dir_for(&sid[..8]);
        std::fs::create_dir_all(&dir).unwrap();
        let state = serde_json::json!({
            "template": "bg",
            "respawnFlags": [
                "--settings", "/s/route.json",
                "--permission-mode", "auto",
                "--name", name,
                "--model", "claude-sonnet-5-5",
            ],
        });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    };
    seed_job(own, worker);
    seed_job(lead, "t-the-lead");

    // Only the harness-stamped session id exists: no carrier, no launch
    // record, no registry row.
    std::env::set_var("CLAUDE_CODE_SESSION_ID", own);
    assert!(claim_names_current_session(holder, &record(holder)));
    // A job named for another worker adopts nothing.
    let other = "spawn-handover:t-someone-else";
    assert!(!claim_names_current_session(other, &record(other)));
    // The spawner's own id reads the spawner's job, which names the lead.
    std::env::set_var("CLAUDE_CODE_SESSION_ID", lead);
    assert!(!claim_names_current_session(holder, &record(holder)));
    // No job record at all refuses.
    std::env::set_var(
        "CLAUDE_CODE_SESSION_ID",
        "e5c13f42-aaaa-bbbb-cccc-000000000003",
    );
    assert!(!claim_names_current_session(holder, &record(holder)));

    for var in vars {
        std::env::remove_var(var);
    }
    match prior_home {
        Some(h) => std::env::set_var("HOME", h),
        None => std::env::remove_var("HOME"),
    }
}
