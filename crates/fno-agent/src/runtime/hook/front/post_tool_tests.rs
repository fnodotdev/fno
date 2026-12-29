use super::*;

#[test]
fn spend_drift_warns_once_per_latch() {
    assert!(models_match("claude-opus-4-8", "claude-opus-4-8[1m]"));
    assert!(!models_match("glm-4.6", "claude-opus-4-8"));
    assert!(!models_match("claude-opus-4-8", "claude-sonnet-4-5"));
    assert!(models_match("", "claude-opus-4-8"));
    assert!(models_match("claude-opus-5", "<synthetic>"));

    let fresh = Latch::default();
    let decide = decide_spend_drift;
    assert_eq!(decide(None, Some(999.0), None, None, fresh).0, None);
    assert_eq!(decide(Some(5.0), Some(4.99), None, None, fresh).0, None);
    let (msg, at_cap) = decide(Some(5.0), Some(5.0), None, None, fresh);
    let msg = msg.expect("cost == cap warns");
    assert!(msg.starts_with("BUDGET CAP: ") && msg.contains("$5.00 of the $5.00 cap"));
    assert!(at_cap.budget_warned && !at_cap.budget_escalated);
    assert_eq!(decide(Some(5.0), Some(5.5), None, None, at_cap).0, None);
    let (msg, doubled) = decide(Some(5.0), Some(10.5), None, None, fresh);
    assert!(msg.expect("2x warns").contains("(2x)"));
    assert!(doubled.budget_escalated && doubled.budget_warned);
    let (msg, drift) = decide(
        Some(5.0),
        Some(99.0),
        Some("glm-4.6"),
        Some("claude-opus-4-8"),
        fresh,
    );
    assert_eq!(
        msg.as_deref(),
        Some(
            "MODEL DRIFT: attested 'glm-4.6' but this session is running 'claude-opus-4-8'. \
                 A routing failure slipped past the SessionStart env check (class). \
                 Verify your provider routing before trusting this run."
        )
    );
    assert!(drift.drift_warned && !drift.budget_warned);
    let (msg, _) = decide(
        Some(5.0),
        Some(6.0),
        Some("claude-opus-4-8"),
        Some("claude-opus-4-8[1m]"),
        fresh,
    );
    assert!(msg
        .expect("coherent model falls to budget")
        .starts_with("BUDGET CAP: "));
    assert_eq!(
        decide(None, None, Some("glm-4.6"), Some("claude-opus-4-8"), drift).0,
        None
    );
    assert_eq!(js_parse_float("5.0.1"), Some(5.0));
    assert_eq!(js_parse_float("."), None);
}

#[test]
fn heartbeat_reads_manifest_identity_and_pr_evidence() {
    let text = "---\nsession_id: 20260707T203700Z-cl55246-f3fe72\n\
            claude_session_id: 182b29c8-owner-uuid\ncodex_thread_id: 019f48e4-owner-thread\n\
            ---\n# Mission\ngraph_node_id: x-aaaa\n\
            target_claim_holder: \"target-session:20260707T203700Z-cl55246-f3fe72\"\n";
    let m = parse_manifest(text).expect("manifest");
    assert_eq!(m.node, "x-aaaa");
    assert_eq!(m.holder, "target-session:20260707T203700Z-cl55246-f3fe72");
    assert_eq!(ledger_sid(&m), "20260707T203700Z-cl55246-f3fe72");
    assert_eq!(parse_manifest("session_id: s\ngraph_node_id: null\n"), None);
    let bare = parse_manifest("session_id: s1\ngraph_node_id: x-1\nclaude_session_id: c1\n")
        .expect("bare manifest");
    assert_eq!(bare.holder, "target-session:s1");

    fn claude(sid: &str) -> Identity<'_> {
        Identity {
            codex: false,
            claude_sid: sid,
            codex_thread: "",
        }
    }
    fn codex(thread: &str) -> Identity<'_> {
        Identity {
            codex: true,
            claude_sid: "",
            codex_thread: thread,
        }
    }
    // Claude: a match or an unknown identity owns; a mismatch never does.
    assert!(owns(&m, &claude("182b29c8-owner-uuid")));
    assert!(owns(&m, &claude("")));
    assert!(!owns(&m, &claude("other-uuid")));
    // Codex: the thread must match, and an absent identity fails closed.
    assert!(owns(&m, &codex("019f48e4-owner-thread")));
    let foreign = Manifest {
        holder: "target-session:someone-else".into(),
        ..parse_manifest(text).expect("manifest")
    };
    assert!(!owns(&foreign, &codex("019f48e4-owner-thread")));
    let codex_m = Manifest {
        holder: "target-session:019f48e4-owner-thread".into(),
        ..parse_manifest(text).expect("manifest")
    };
    assert!(owns(&codex_m, &codex("019f48e4-owner-thread")));
    assert!(!owns(&codex_m, &codex("other-thread")));
    assert!(!owns(&codex_m, &codex("  ")));
    let legacy = Manifest {
        codex_thread: String::new(),
        ..parse_manifest(text).expect("manifest")
    };
    assert!(!owns(&legacy, &codex("019f48e4-owner-thread")));

    let url = "https://github.com/o/r/pull/7";
    let ok = json!({"stdout": format!("{url}\n"), "exit_code": 0});
    assert_eq!(pr_urls(Some(&ok)).len(), 1);
    assert!(!tool_failed(Some(&ok)));
    assert!(tool_failed(Some(&json!({"stdout": url, "exitCode": "1"}))));
    assert!(tool_failed(Some(&json!({"isError": true}))));
    let two = json!({"stdout": format!("{url} https://github.com/o/r/pull/8 {url}")});
    assert_eq!(pr_urls(Some(&two)).len(), 2);
    assert_eq!(bind_reason("{\"refusal\":\"no node\"}\n", 1), "no node");
    assert_eq!(bind_reason("", 124), "timed out");
    assert_eq!(bind_reason("", 3), "binder exited 3");
}

#[test]
fn heartbeat_names_every_cycle_outcome() {
    let m = parse_manifest("session_id: s1\ngraph_node_id: x-1\n").expect("manifest");
    let gate = |v: Value| holder_gate(Some(&v), &m, "s1").map_err(|(o, _)| o);
    assert_eq!(
        holder_gate(None, &m, "s1").map_err(|(o, _)| o),
        Err("status_unreadable")
    );
    assert_eq!(gate(json!("Traceback")), Err("status_unreadable"));
    assert_eq!(gate(json!({"state": "weird"})), Err("status_unreadable"));
    assert_eq!(gate(json!({"state": "corrupted"})), Err("corrupted"));
    assert_eq!(gate(json!({"state": "free"})), Err("no_claim"));
    let (_, line) = holder_gate(Some(&json!({"state": "free"})), &m, "s1").unwrap_err();
    assert!(line.contains("UNPROTECTED") && line.contains("(state=free)"));
    assert_eq!(
        gate(json!({"state": "live", "holder": "other"})),
        Err("not_holder")
    );
    let ours = json!({"state": "live", "holder": "target-session:s1", "expires_at": 100});
    assert_eq!(gate(ours), Ok(Some(100)));

    let outcome = |a, pre, post| {
        let (o, e, _) = renewal_outcome(a, "x-1", pre, post);
        (o, e)
    };
    use RefreshAnswer::*;
    assert_eq!(
        outcome(Renewed(Some(200)), Some(100), Some(200)),
        ("renewed", Some(200))
    );
    assert_eq!(
        outcome(Renewed(Some(200)), None, Some(200)),
        ("renewed", Some(200))
    );
    assert_eq!(
        outcome(Renewed(Some(200)), Some(100), Some(100)),
        ("refresh_unverified", None)
    );
    assert_eq!(
        outcome(Renewed(Some(100)), Some(100), Some(100)),
        ("refresh_unverified", None)
    );
    assert_eq!(
        outcome(Renewed(None), Some(100), Some(200)),
        ("refresh_unverified", None)
    );
    assert_eq!(outcome(NoOp, Some(100), None), ("refresh_unverified", None));
    let (o, _, line) = renewal_outcome(Failed(4), "x-1", None, None);
    assert_eq!(o, "refresh_failed");
    assert!(line.expect("diagnostic").contains("rc=4"));

    let after = json!({"state": "suspect", "holder": "spawn-handover:a", "expires_at": 200});
    assert!(handover_renewed(Some(&after), "spawn-handover:a", 100));
    assert!(!handover_renewed(Some(&after), "spawn-handover:b", 100));
    assert!(!handover_renewed(Some(&after), "spawn-handover:a", 200));
    assert!(!handover_renewed(
        Some(&json!({"state": "stale", "holder": "spawn-handover:a", "expires_at": 300})),
        "spawn-handover:a",
        100
    ));
}

#[test]
fn bash_post_legs_run_in_process_and_stay_silent_off_bash() {
    let bash_legs = [
        "merge-capture",
        "diff-budget-commit",
        "refusal-streak-record",
        "spawn-watch-close",
    ];
    let table = legs();
    let payload = r#"{"tool_name":"Read","tool_input":{"file_path":"/x"},"cwd":"/tmp"}"#;
    for name in bash_legs {
        let leg = table
            .iter()
            .find(|l| l.name == name)
            .unwrap_or_else(|| panic!("PostToolUse front carries {name}"));
        assert_eq!(
            crate::hook::captured(payload, || (leg.run)(&[])),
            (0, String::new())
        );
    }
}

/// One launch record of `caller` for `cmd`, the hook's own write door, so
/// the stored command and its truncation match what a real call writes.
fn close_probe_record(home: &crate::paths::AgentsHome, cmd: &str, caller: &str, now: i64) {
    crate::launch_record::record_command(
        home.root(),
        cmd,
        &home.root().to_string_lossy(),
        Some(caller),
        Some("claude"),
        now,
    )
    .expect("probe record");
}

/// The spawn line one probe uses. The name rides --name, so every probe's
/// record, row and claim key are its own.
fn close_probe_cmd(name: &str) -> String {
    format!("fno agent spawn w-{name}-seed --name {name}")
}

/// The payload carries `command` verbatim, so each arm passes the exact
/// text its record stored and the matcher's command equality is real.
fn close_probe_payload(command: &str, caller: &str, tool_name: &str, response: Value) -> String {
    json!({
        "session_id": caller,
        "tool_name": tool_name,
        "tool_input": {"command": command},
        "tool_response": response,
    })
    .to_string()
}

/// Run the close leg once over `payload` and require a quiet exit-0 answer.
fn close_probe_run(payload: &str) {
    assert_eq!(
        crate::hook::captured(payload, || spawn_watch_close(&[])),
        (0, String::new())
    );
}

/// The answered texts of every watch in the home's spawn-watch dir.
fn close_probe_answered(home: &crate::paths::AgentsHome) -> Vec<String> {
    let mut answered = Vec::new();
    for entry in std::fs::read_dir(crate::spawn_watch::watch_dir(home))
        .into_iter()
        .flatten()
        .flatten()
    {
        if let Ok(watch) = serde_json::from_str::<Value>(
            &std::fs::read_to_string(entry.path()).unwrap_or_default(),
        ) {
            if let Some(text) = watch.pointer("/answered").and_then(Value::as_str) {
                answered.push(text.to_string());
            }
        }
    }
    answered
}

/// The pending or claimed record whose command or name carries `probe`.
fn close_probe_pending(
    home: &crate::paths::AgentsHome,
    probe: &str,
) -> Option<(std::path::PathBuf, crate::launch_record::Record)> {
    crate::launch_record::records(home.root(), 0)
        .into_iter()
        .find(|(_, r)| r.launch.name.as_deref() == Some(probe) || r.command.contains(probe))
}

/// The still-pending record (no child claimed it) whose command or name
/// carries `probe`.
fn close_probe_pending_open(
    home: &crate::paths::AgentsHome,
    probe: &str,
) -> Option<(std::path::PathBuf, crate::launch_record::Record)> {
    crate::launch_record::records(home.root(), 0)
        .into_iter()
        .find(|(_, r)| {
            r.child_session.is_none()
                && (r.launch.name.as_deref() == Some(probe) || r.command.contains(probe))
        })
}

/// An rfc3339 stamp at `ms`, the registry row's created_at form.
fn close_probe_stamp(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .expect("stamp")
        .to_rfc3339()
}

/// A hand-written claimed record: the child took the launch, so the copy
/// sits in the claimed dir with its child session.
fn close_probe_claimed(
    home: &crate::paths::AgentsHome,
    name: &str,
    caller: &str,
    launched_at_ms: i64,
    command: &str,
) {
    let claimed = json!({
        "harness": "claude",
        "name": name,
        "cwd": home.root().to_string_lossy(),
        "launcher_session": caller,
        "launched_at_ms": launched_at_ms,
        "command": command,
        "child_session": format!("sess-{name}"),
        "claimed_at_ms": launched_at_ms + 5_000,
    });
    let claimed_dir = home.root().join("launches").join("claimed");
    std::fs::create_dir_all(&claimed_dir).expect("claimed dir");
    std::fs::write(
        claimed_dir.join(format!("{name}.json")),
        claimed.to_string(),
    )
    .expect("claimed file");
}

#[test]
fn spawn_watch_close_closes_a_launch_the_world_cannot_prove() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior_home = std::env::var_os("FNO_AGENT_HOME");
    let prior_claims = std::env::var_os("FNO_CLAIMS_ROOT");
    let dir = tempfile::tempdir().expect("tempdir");
    std::env::set_var("FNO_AGENT_HOME", dir.path().join("agents"));
    std::env::set_var("FNO_CLAIMS_ROOT", dir.path());
    let home = crate::paths::AgentsHome::at(dir.path().join("agents"));
    std::fs::create_dir_all(home.root()).expect("agents root");
    let caller = "t1-closeprobe-aaaa1111";
    let t0 = crate::claims::now_ms();

    close_arm_off_bash_and_close(&home, caller, t0);
    close_arm_interrupted(&home, caller, t0);
    close_arm_timeout(&home, caller, t0);
    close_arm_head(&home, caller, t0);
    close_arm_twin_no_head(&home, caller, t0);
    close_arm_row(&home, caller, t0);
    close_arm_claim(&home, dir.path(), caller, t0);
    close_arm_claimed_record(&home, caller, t0);

    match prior_home {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match prior_claims {
        Some(v) => std::env::set_var("FNO_CLAIMS_ROOT", v),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
}

/// Close arm and off-Bash skip. The response is the piped-refusal shape:
/// the shell returns 0, so the payload reads as a success.
fn close_arm_off_bash_and_close(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt1p1"), caller, t0);
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt1p1"),
        caller,
        "Read",
        json!({}),
    ));
    assert!(
        close_probe_pending(home, "wt1p1").is_some(),
        "a Read call closes nothing"
    );
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt1p1"),
        caller,
        "Bash",
        json!({"stdout": "refused: no node\n", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "wt1p1").is_none(),
        "a piped refusal with no launch evidence closes"
    );
    assert_eq!(
        close_probe_answered(home),
        vec!["the call ended before any launch".to_string()],
        "the watch answers naming the close"
    );
}

/// A killed call may have launched its worker, so the watch stays.
fn close_arm_interrupted(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt1p2"), caller, t0 + 60_000);
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt1p2"),
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": true}),
    ));
    assert!(
        close_probe_pending(home, "wt1p2").is_some(),
        "an interrupted call stays open"
    );
}

/// Exit 124 or more is the timeout wrapper's kill, not a refusal: a real
/// spawn that hangs still mails at four minutes.
fn close_arm_timeout(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt1p3"), caller, t0 + 120_000);
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt1p3"),
        caller,
        "Bash",
        json!("Exit code 124: timed out after 4m"),
    ));
    assert!(
        close_probe_pending(home, "wt1p3").is_some(),
        "a timeout kill keeps the watch for the deadline judge"
    );
}

/// The launcher stamped the session head it observed.
fn close_arm_head(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt1p4"), caller, t0 + 180_000);
    assert!(crate::launch_record::amend_launch_short_id(
        home.root(),
        "wt1p4",
        "abcd1234"
    ));
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt1p4"),
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "wt1p4").is_some(),
        "a head-amended record stays open"
    );
}

/// The native lane's second record proves the program started even when it
/// printed no head yet - exactly the hang the deadline must still mail.
fn close_arm_twin_no_head(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt1p5"), caller, t0 + 240_000);
    crate::launch_record::write_record(
        home.root(),
        crate::launch_record::Launch {
            harness: "claude".into(),
            resume: None,
            name: Some("wt1p5".into()),
            node: None,
            slot: None,
            provider: None,
            model: None,
            cwd: home.root().to_string_lossy().into_owned(),
        },
        caller,
        Some("claude"),
        &home.root().to_string_lossy(),
        t0 + 245_000,
    )
    .expect("twin record");
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt1p5"),
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "wt1p5").is_some(),
        "a twin record with no head keeps the watch open"
    );
}

/// A registry row born since the call from this caller on this harness is
/// the dispatcher lanes' evidence.
fn close_arm_row(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt1p6"), caller, t0 + 300_000);
    let mut row = crate::state::RegistryEntry::new(
        // The resolvable-handle invariant refuses a brand-new row with no
        // pid, no log_path and no session, so the row carries a session id.
        Some("sess-wt1p6".into()),
        crate::state::Lineage::captured((
            Some(caller.into()),
            Some("claude".into()),
            Some(home.root().to_string_lossy().into_owned()),
        )),
    );
    row.name = "wt1p6".into();
    row.harness = Some("claude".into());
    row.created_at = close_probe_stamp(t0 + 308_000);
    crate::state::update_registry(&home.registry_json(), |r| r.entries.push(row)).expect("row");
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt1p6"),
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "wt1p6").is_some(),
        "a row born since the call keeps the watch open"
    );
}

/// The admitted spawn's slot claim is live, so the watch stays.
fn close_arm_claim(home: &crate::paths::AgentsHome, root: &Path, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt1p7"), caller, t0 + 360_000);
    let acquired = crate::claims::acquire(
        "worker:wt1p7",
        "t1-holder",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            ttl_ms: Some(600_000),
            root: Some(root.to_path_buf()),
            ..Default::default()
        },
    );
    assert!(
        matches!(acquired, crate::claims::AcquireOutcome::Acquired(_)),
        "probe claim"
    );
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt1p7"),
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "wt1p7").is_some(),
        "a live worker claim keeps the watch open"
    );
}

/// The child already took the record, so the close has nothing to match and
/// the claimed copy stays untouched.
fn close_arm_claimed_record(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt1p8"), caller, t0 + 420_000);
    let (pending_path, _) = close_probe_pending(home, "wt1p8").expect("probe record");
    close_probe_claimed(
        home,
        "wt1p8",
        caller,
        t0 + 420_000,
        &close_probe_cmd("wt1p8"),
    );
    std::fs::remove_file(&pending_path).expect("pending copy removed");
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt1p8"),
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    let (_, claimed) = close_probe_pending(home, "wt1p8").expect("claimed copy");
    assert!(
        claimed.child_session.as_deref() == Some("sess-wt1p8"),
        "the claimed copy keeps its child binding"
    );
}

#[test]
fn spawn_watch_close_custody_and_match_arms() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior_home = std::env::var_os("FNO_AGENT_HOME");
    let prior_claims = std::env::var_os("FNO_CLAIMS_ROOT");
    let dir = tempfile::tempdir().expect("tempdir");
    std::env::set_var("FNO_AGENT_HOME", dir.path().join("agents"));
    std::env::set_var("FNO_CLAIMS_ROOT", dir.path());
    let home = crate::paths::AgentsHome::at(dir.path().join("agents"));
    std::fs::create_dir_all(home.root()).expect("agents root");
    let caller = "t2-closeprobe-bbbb2222";
    let other = "t2-othersid-cccc3333";
    let t0 = crate::claims::now_ms();

    custody_arm_foreign_session(&home, caller, other, t0);
    custody_arm_notified_watch(&home, caller, t0);
    custody_arm_pair_same_text(&home, caller, t0);
    custody_arm_pi_omp(&home, caller, t0);
    custody_arm_claimed_twin(&home, caller, t0);
    custody_arm_unattributed_twin(&home, caller, t0);
    custody_arm_unnamed_close(&home, caller, t0);
    custody_arm_relay_no_receipt(&home, caller, t0);

    match prior_home {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match prior_claims {
        Some(v) => std::env::set_var("FNO_CLAIMS_ROOT", v),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
}

/// The close matches this session's records, so another session's record
/// with the same command text never closes.
fn custody_arm_foreign_session(
    home: &crate::paths::AgentsHome,
    caller: &str,
    other: &str,
    t0: i64,
) {
    let foreign_cmd = "fno agent spawn w-t2foreign-seed";
    close_probe_record(home, foreign_cmd, other, t0 + 60_000);
    close_probe_run(&close_probe_payload(
        foreign_cmd,
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "w-t2foreign-seed").is_some(),
        "another session's record never closes"
    );
}

/// A watch the watcher already notified keeps its record, and the watch
/// carries no answered stamp over the mail.
fn custody_arm_notified_watch(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt2p3"), caller, t0 + 120_000);
    let (_, record) = close_probe_pending(home, "wt2p3").expect("notified probe record");
    let watch_dir = crate::spawn_watch::watch_dir(home);
    std::fs::create_dir_all(&watch_dir).expect("watch dir");
    let watch = json!({
        "caller": caller,
        "harness": "claude",
        "cwd": home.root().to_string_lossy(),
        "name": "wt2p3",
        "called_at_ms": t0 + 120_000,
        "notified": true,
    });
    let watch_path = watch_dir.join(format!("{}.json", crate::spawn_watch::record_key(&record)));
    std::fs::write(&watch_path, watch.to_string()).expect("notified watch");
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt2p3"),
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "wt2p3").is_some(),
        "a watch the watcher notified keeps its record"
    );
    let reread =
        serde_json::from_str::<Value>(&std::fs::read_to_string(&watch_path).expect("watch reread"))
            .expect("watch json");
    assert_eq!(reread.pointer("/notified"), Some(&json!(true)));
    assert_eq!(
        reread.pointer("/answered"),
        None,
        "no answered stamp over a notified watch"
    );
}

/// Two spawns in one call store the same command text: the twin test's
/// command equality keeps neither open, and each closes on its own
/// evidence.
fn custody_arm_pair_same_text(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    let pair_cmd = "fno agent spawn --name wt2p4a seed-a && fno agent spawn --name wt2p4b seed-b";
    close_probe_record(home, pair_cmd, caller, t0 + 180_000);
    let payload = json!({
        "session_id": caller,
        "tool_name": "Bash",
        "tool_input": {"command": pair_cmd},
        "tool_response": {"stdout": "", "interrupted": false},
    })
    .to_string();
    close_probe_run(&payload);
    assert!(
        close_probe_pending(home, "wt2p4a").is_none()
            && close_probe_pending(home, "wt2p4b").is_none(),
        "two records of one call do not keep each other open"
    );
}

/// The pi and omp one-shots mint no evidence of their own, so their records
/// stay open on every lane, and the gap is named in the docs.
fn custody_arm_pi_omp(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    let pi_cmd = "fno agent spawn -H pi w-t2pi-seed";
    close_probe_record(home, pi_cmd, caller, t0 + 240_000);
    close_probe_run(&close_probe_payload(
        pi_cmd,
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "w-t2pi-seed").is_some(),
        "a pi one-shot's record never closes"
    );
    let omp_cmd = "fno agent spawn -H omp w-t2omp-seed";
    close_probe_record(home, omp_cmd, caller, t0 + 250_000);
    close_probe_run(&close_probe_payload(
        omp_cmd,
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "w-t2omp-seed").is_some(),
        "an omp one-shot's record never closes"
    );
}

/// A claimed twin: the child claimed the launch machinery's second record
/// before the call ended, and the claimed copy still proves the launch.
fn custody_arm_claimed_twin(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt2p6"), caller, t0 + 300_000);
    close_probe_claimed(home, "wt2p6", caller, t0 + 305_000, "");
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt2p6"),
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending_open(home, "wt2p6").is_some(),
        "a claimed twin keeps the pending record open"
    );
}

/// An empty-session record is the serve's under a dropped edge:
/// unattributable, so it keeps the record open too.
fn custody_arm_unattributed_twin(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    close_probe_record(home, &close_probe_cmd("wt2p7"), caller, t0 + 330_000);
    crate::launch_record::write_record(
        home.root(),
        crate::launch_record::Launch {
            harness: "claude".into(),
            resume: None,
            name: Some("wt2p7".into()),
            node: None,
            slot: None,
            provider: None,
            model: None,
            cwd: home.root().to_string_lossy().into_owned(),
        },
        "",
        None,
        &home.root().to_string_lossy(),
        t0 + 335_000,
    )
    .expect("unattributed twin");
    close_probe_run(&close_probe_payload(
        &close_probe_cmd("wt2p7"),
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending_open(home, "wt2p7").is_some(),
        "an empty-session twin keeps the record open"
    );
}

/// An unnamed record closes by command equality alone, and it sits after
/// every other record of this caller so no later record reads as its twin.
fn custody_arm_unnamed_close(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    let unnamed_cmd = "fno agent spawn w-t2unnamed-seed";
    close_probe_record(home, unnamed_cmd, caller, t0 + 360_000);
    close_probe_run(&close_probe_payload(
        unnamed_cmd,
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "w-t2unnamed-seed").is_none(),
        "an unnamed record closes by command equality"
    );
    assert!(
        close_probe_answered(home)
            .iter()
            .any(|text| text == "the call ended before any launch"),
        "the unnamed close answers through close_watch"
    );
}

/// A relay with no receipt keeps its watch on purpose: the ssh hop can time
/// out after the worker started on the other host, and settle_relayed
/// closes only the calls that returned a receipt. Both relay marks hold a
/// record open on their own: a --machine pin in the command, and a name
/// whose @host half the record stores unstripped.
fn custody_arm_relay_no_receipt(home: &crate::paths::AgentsHome, caller: &str, t0: i64) {
    let machine_cmd = "fno agent spawn --machine relay-host w-t2relaym-seed --name wt2p8";
    close_probe_record(home, machine_cmd, caller, t0 + 370_000);
    close_probe_run(&close_probe_payload(
        machine_cmd,
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "wt2p8").is_some(),
        "a --machine relay with no receipt keeps the watch open"
    );
    let name_cmd = "fno agent spawn --name wt2p9@relay-host w-t2relayn-seed";
    close_probe_record(home, name_cmd, caller, t0 + 380_000);
    close_probe_run(&close_probe_payload(
        name_cmd,
        caller,
        "Bash",
        json!({"stdout": "", "interrupted": false}),
    ));
    assert!(
        close_probe_pending(home, "wt2p9").is_some(),
        "a --name relay with no receipt keeps the watch open"
    );
}
