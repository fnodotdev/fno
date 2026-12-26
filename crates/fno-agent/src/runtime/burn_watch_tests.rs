use super::*;

fn sample(cost: Option<f64>, head: Option<&str>, touched: Option<i64>) -> Sample {
    Sample {
        cost_usd: cost,
        head: head.map(str::to_string),
        commits: head.map(|_| 1),
        touched_at: touched,
        last_thread_at: None,
        own_note_at: None,
        last_commit_at: touched,
    }
}

#[test]
fn unknown_inputs_never_fire_either_arm() {
    let prev = BurnState {
        cost_usd: None,
        head: None,
        commits: None,
        touched_at: None,
        ..Default::default()
    };
    // No ledger cost history and no parsable touch: nothing may fire,
    // however old the sample looks.
    let (d, _) = decide(Some(&prev), &Sample::default(), 99_999, 7200, 0.01);
    assert_eq!(d, Decision::StandDown);
    // First sighting records the sample and never fires.
    let (d, next) = decide(
        None,
        &sample(Some(9.0), Some("a"), Some(1)),
        99_999,
        7200,
        0.01,
    );
    assert_eq!(d, Decision::FirstSight);
    assert_eq!(next.cost_usd, Some(9.0));
}

#[test]
fn the_budget_escalates_once_then_holds() {
    let flat = sample(Some(2.0), Some("a"), Some(1000));
    let prev = BurnState {
        cost_usd: Some(1.0),
        head: Some("a".into()),
        commits: Some(1),
        touched_at: Some(1000),
        ..Default::default()
    };
    let mut state = prev;
    for attempt in 1..=crate::pr_nudge::MAX_ATTEMPTS {
        let (d, mut next) = decide(Some(&state), &flat, 9000, 7200, 0.01);
        assert!(matches!(d, Decision::Wake(_)), "attempt {attempt}");
        next.attempts = attempt;
        state = next;
    }
    let (d, escalated) = decide(Some(&state), &flat, 9000, 7200, 0.01);
    assert!(matches!(d, Decision::Escalate(_)));
    assert!(escalated.escalated);
    let (d, _) = decide(Some(&escalated), &flat, 9000, 7200, 0.01);
    assert_eq!(d, Decision::Hold);
}

#[test]
fn an_exit14_failed_live_leg_wake_maps_to_the_durable_hold_counting_one_queue() {
    // The refused-live-leg arm: the send door prints the demotion JSON
    // ("queued (durable)"), then report_landing appends the
    // failed-live-leg ladder, whose last line is the re-send rung - so a
    // last-line parse reads neither verdict, and the copy the door
    // already queued durably (mail_receipt.rs NOT_LANDED_EXIT=14) would
    // fall to an unflagged resume carrying the full text. The busy arm
    // ends on the durable lane with one queue (the mail leg only); the
    // idle arm's resume carries --message-already-queued, so the body
    // never types twice. Fixtures ride the real renderers, so rewording
    // either verdict fails beside its own test.
    let stdout = format!(
        "{}\n{}",
        crate::mail_receipt::demotion(
            "fmail-14",
            Some("no-pane-ref"),
            6.0,
            Some("s-1"),
            None,
            None,
            None,
            None,
        ),
        crate::mail_receipt::failed_live_leg("fmail-14", "s-1", Some("no-pane-ref")),
    );
    let mut calls: Vec<Vec<String>> = Vec::new();
    let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
        calls.push(argv.to_vec());
        if argv.get(1).is_some_and(|step| step == "mail") {
            (14, stdout.clone(), String::new())
        } else {
            panic!("busy durable hold must not run a resume");
        }
    };
    let (landed, via) = wake_with_text("s-1", true, "body", "fno/notice-router", &mut runner);
    assert_eq!((landed, via), (false, "durable"));
    assert_eq!(
        calls.len(),
        1,
        "exit-14 busy hold: the mail leg is the only leg"
    );

    // The idle arm: the resume runs flagged, and its refusal records as
    // the durable lane - the sitting copy owns the body.
    let mut calls: Vec<Vec<String>> = Vec::new();
    let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
        calls.push(argv.to_vec());
        if argv.get(1).is_some_and(|step| step == "mail") {
            (14, stdout.clone(), String::new())
        } else {
            (
                16,
                String::new(),
                "already queued and will not be resent".into(),
            )
        }
    };
    let (landed, via) = wake_with_text("s-1", false, "body", "fno/notice-router", &mut runner);
    assert_eq!((landed, via), (false, "durable"));
    assert!(calls
        .last()
        .is_some_and(|argv| argv.iter().any(|a| a == "--message-already-queued")));
}

#[test]
fn a_held_send_reads_durable_and_the_queued_copy_never_requeues() {
    // The notice-router's live lane: the send door prints the demotion
    // JSON whose status names "queued (durable)", then report_landing
    // appends the held text, whose last line is only the verify hint -
    // so a last-line receipt parse reads neither verdict. With
    // busy=false (the notice leg's only posture) the wake must still
    // end on the durable lane: the resume carries
    // --message-already-queued, and its not-delivered exit records, so
    // the next beat stays silent. Fixtures ride the real renderers, so
    // rewording either verdict fails this test beside its own.
    let stdout = format!(
        "{}\n{}",
        crate::mail_receipt::demotion(
            "fmail-1",
            Some("not-confirmed"),
            6.0,
            Some("s-1"),
            None,
            None,
            None,
            None,
        ),
        crate::mail_receipt::held_for_turn("fmail-1", "s-1"),
    );
    let mut calls: Vec<Vec<String>> = Vec::new();
    let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
        calls.push(argv.to_vec());
        if argv.get(1).is_some_and(|step| step == "mail") {
            (0, stdout.clone(), String::new())
        } else {
            (
                16,
                String::new(),
                "already queued and will not be resent".into(),
            )
        }
    };
    let (landed, via) = wake_with_text("s-1", false, "body", "fno/notice-router", &mut runner);
    assert_eq!((landed, via), (false, "durable"));
    assert_eq!(calls.len(), 2, "held send: one mail leg, one wake resume");
    assert!(calls
        .last()
        .is_some_and(|argv| argv.iter().any(|a| a == "--message-already-queued")));

    // The idle arm: the same held stdout, the resume wakes the session.
    let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
        if argv.get(1).is_some_and(|step| step == "mail") {
            (0, stdout.clone(), String::new())
        } else {
            (0, String::new(), String::new())
        }
    };
    let (landed, via) = wake_with_text("s-1", false, "body", "fno/notice-router", &mut runner);
    assert_eq!((landed, via), (true, "resume"));
}

#[test]
fn a_refused_mail_falls_back_to_the_resume() {
    // One table over the two mail answers: a durable receipt never types
    // a resume over a busy turn; a refused send falls back to the resume.
    // A codex turn that went out unanswered can be running, so no resume
    // starts it again.
    let unacked = Some("turn-start-unacked;waited-1s");
    let unacked = crate::mail_receipt::demotion("m", unacked, 6.0, None, None, None, None, None);
    for (code, stdout, busy, expect_calls, expect_landed, expect_via) in [
        (0, unacked.as_str(), false, 1, true, "mail"),
        (
            0,
            "queued (durable): will deliver at the next turn",
            true,
            1,
            false,
            "durable",
        ),
        (1, "", false, 2, true, "resume"),
    ] {
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
            calls.push(argv.to_vec());
            if argv[1] == "mail" {
                (code, stdout.into(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        let (landed, via) = wake("s-1", "x-1", busy, "spend grew", &mut runner);
        assert_eq!(landed, expect_landed);
        assert_eq!(via, expect_via);
        assert_eq!(calls.len(), expect_calls);
    }

    let watch = crate::watch_expiry::Watch {
        event_id: "watch-1".into(),
        seq: 1,
        session_id: "s-1".into(),
        pr: None,
        node: "x-1".into(),
        blocker: "local".into(),
        task_id: Some("task-7".into()),
        reason: Some("local build".into()),
        run_id: String::new(),
        harness: String::new(),
        cwd: String::new(),
        expires_at_ms: 100,
        ts_ms: 50,
    };
    assert!(!crate::watch_expiry::should_wake(&watch, 99, &[]));
    assert!(crate::watch_expiry::should_wake(&watch, 100, &[]));
    let paired_idle = crate::watch_expiry::Evidence {
        event_id: "loop-check-watch".into(),
        seq: 2,
        ts_ms: 51,
        kind: "loop_check".into(),
        session_id: Some("s-1".into()),
        data: serde_json::json!({"intent": "watching"}),
    };
    assert!(crate::watch_expiry::should_wake(
        &watch,
        100,
        &[paired_idle]
    ));
    let acted = crate::watch_expiry::Evidence {
        event_id: "activity-1".into(),
        seq: 2,
        ts_ms: 101,
        kind: "loop_check".into(),
        session_id: Some("s-1".into()),
        data: serde_json::json!({"intent": "plain"}),
    };
    assert!(!crate::watch_expiry::should_wake(&watch, 101, &[acted]));
    let renewed = crate::watch_expiry::Evidence {
        event_id: "watch-2".into(),
        seq: 3,
        ts_ms: 102,
        kind: "loop_check_watch_idle".into(),
        session_id: Some("s-1".into()),
        data: serde_json::json!({}),
    };
    assert!(!crate::watch_expiry::should_wake(&watch, 102, &[renewed]));
    let receipt = crate::watch_expiry::Evidence {
        event_id: "wake-1".into(),
        seq: 4,
        ts_ms: 103,
        kind: "loop_check_watch_expiry_wake".into(),
        session_id: Some("s-1".into()),
        data: serde_json::json!({"watch_event_id": "watch-1"}),
    };
    assert!(crate::watch_expiry::is_current_watch(
        &watch,
        &[receipt.clone()]
    ));
    assert!(!crate::watch_expiry::should_wake(&watch, 103, &[receipt]));

    // A build park wakes before its deadline once its parked cargo is
    // gone, and never while that cargo still runs.
    let mut park = watch.clone();
    park.event_id = "park-1".into();
    park.blocker = "build".into();
    let park_row = |cargo_pid: u32| crate::watch_expiry::Evidence {
        event_id: "park-1".into(),
        seq: 1,
        ts_ms: 50,
        kind: "loop_check_watch_idle".into(),
        session_id: Some("s-1".into()),
        data: serde_json::json!({
            "blocker": "build",
            "build_cargo_pid": cargo_pid,
            "build_since_ms": crate::claims::now_ms(),
        }),
    };
    let mut gone = std::process::Command::new("true").spawn().unwrap();
    let gone_pid = gone.id();
    gone.wait().unwrap();
    assert!(crate::watch_expiry::should_wake(
        &park,
        10,
        &[park_row(gone_pid)]
    ));
    assert!(!crate::watch_expiry::should_wake(
        &park,
        10,
        &[park_row(std::process::id())]
    ));
    assert!(crate::watch_expiry::message(&park).contains("cargo build this session parked on"));

    let mut review_watch = watch.clone();
    review_watch.reason = Some("review".into());
    let review_message = crate::watch_expiry::message(&review_watch);
    assert!(!review_message.contains("local watch expired"));
    assert!(review_message.contains("Your review watch expired"));
    assert!(review_message.contains("reason: review"));

    let _env_guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    struct RestoreClaimsRoot(Option<std::ffi::OsString>);
    impl Drop for RestoreClaimsRoot {
        fn drop(&mut self) {
            if let Some(value) = self.0.take() {
                std::env::set_var("FNO_CLAIMS_ROOT", value);
            } else {
                std::env::remove_var("FNO_CLAIMS_ROOT");
            }
        }
    }
    let _restore_claims_root = RestoreClaimsRoot(std::env::var_os("FNO_CLAIMS_ROOT"));
    let temp = tempfile::tempdir().unwrap();
    let claims_root = temp.path().join("claims-root");
    std::fs::create_dir_all(&claims_root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &claims_root);
    let home = crate::paths::AgentsHome::at(temp.path().join("agents"));
    std::fs::create_dir_all(home.root()).unwrap();
    let mut legacy_entry = crate::state::RegistryEntry::default();
    legacy_entry.name = "legacy-watch-owner".into();
    legacy_entry.session_id = Some("s-legacy".into());
    legacy_entry.status = crate::AgentStatus::Live;
    let mut registry = crate::state::Registry::default();
    registry.entries.push(legacy_entry.clone());
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let acquired = crate::claims::acquire(
        "node:x-legacy",
        "target-session:s-legacy",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            // A claude pid dies with its session, so the live pid
            // vouches for the claim with no session witness.
            identity: Some(("s-legacy".into(), "claude".into())),
            root: None,
            events_dir: Some(temp.path().join("claim-events")),
            ..Default::default()
        },
    );
    // A lead owns several live node claims at once; its watch still reads.
    let second = crate::claims::acquire(
        "node:x-legacy-two",
        "target-session:s-legacy",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            identity: Some(("s-legacy".into(), "claude".into())),
            root: None,
            events_dir: Some(temp.path().join("claim-events")),
            ..Default::default()
        },
    );
    assert!(matches!(second, crate::claims::AcquireOutcome::Acquired(_)));
    let legacy_claims =
        crate::watch_expiry::current_node_claims(&home, &["s-legacy"].into()).unwrap();
    let legacy_owner = legacy_claims.get("s-legacy").cloned().unwrap();

    let global_events = crate::daemon::global_events_path(&home);
    std::fs::write(
        &global_events,
        format!(
            "{}\n",
            serde_json::json!({
                "ts": chrono::Utc::now().to_rfc3339(),
                "type": "loop_check_watch_idle",
                "source": "hook",
                "data": {
                    "session_id": "s-legacy",
                    "node": "x-legacy",
                    "blocker": "local",
                    "reason": "local build",
                    "task_id": "task-7",
                    "expires_at_ms": 0,
                    "lease_ms": 1000
                }
            })
        ),
    )
    .unwrap();

    let overdue = crate::watch_expiry::overdue(&home).unwrap();
    assert_eq!(overdue.len(), 1);
    assert_eq!(overdue[0].session_id, "s-legacy");
    assert!(overdue[0].overdue_ms > 0);

    // A genuine watch woken before recovery keeps its receipt: the copy
    // batch must not change the identity that receipt names.
    let mut genuine_entry = crate::state::RegistryEntry::default();
    genuine_entry.name = "genuine-watch-owner".into();
    genuine_entry.harness_session_id = Some("s-genuine".into());
    genuine_entry.status = crate::AgentStatus::Live;
    registry.entries.push(genuine_entry);
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let acquired_genuine = crate::claims::acquire(
        "node:x-genuine",
        "target-session:s-genuine",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            identity: Some(("s-genuine".into(), "claude".into())),
            root: None,
            events_dir: Some(temp.path().join("claim-events")),
            ..Default::default()
        },
    );
    assert!(matches!(
        acquired_genuine,
        crate::claims::AcquireOutcome::Acquired(_)
    ));
    let genuine_watch = serde_json::json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "type": "loop_check_watch_idle",
        "source": "hook",
        "data": {
            "session_id": "s-genuine",
            "node": "x-genuine",
            "blocker": "ci",
            "expires_at_ms": 0
        }
    })
    .to_string();
    std::io::Write::write_all(
        &mut std::fs::OpenOptions::new()
            .append(true)
            .open(&global_events)
            .unwrap(),
        format!("{genuine_watch}\n").as_bytes(),
    )
    .unwrap();
    crate::events::EventEmitter::new(global_events.clone(), "daemon")
        .emit(
            crate::watch_expiry::WAKE_EVENT,
            &serde_json::json!({
                "session_id": "s-genuine",
                "node": "x-genuine",
                "watch_event_id": format!(
                    "sha256:{:x}",
                    <sha2::Sha256 as sha2::Digest>::digest(genuine_watch.as_bytes())
                ),
                "blocker": "ci",
                "task_id": null,
                "expires_at_ms": 0,
                "delivered": true,
                "via": "mail",
                "reason": "watch deadline expired"
            }),
        )
        .unwrap();

    // Copied-store replay contract: a watch row known only through the
    // recovered store must never wake, while a fresh live watch still
    // wakes exactly once.
    crate::event_store::sync(&global_events).unwrap();
    let replay_store = crate::event_store::store_path(&global_events);
    let db = rusqlite::Connection::open(&replay_store).unwrap();
    db.execute_batch(
            "CREATE TABLE IF NOT EXISTS recovery_history(event_id TEXT PRIMARY KEY, batch TEXT NOT NULL);\n             INSERT INTO recovery_history SELECT event_id, 'copy-batch' FROM events WHERE session_id = 's-legacy';",
        )
        .unwrap();
    drop(db);
    let mut fresh_entry = crate::state::RegistryEntry::default();
    fresh_entry.name = "fresh-watch-owner".into();
    fresh_entry.harness_session_id = Some("s-fresh".into());
    fresh_entry.status = crate::AgentStatus::Live;
    registry.entries.push(fresh_entry);
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let acquired_fresh = crate::claims::acquire(
        "node:x-fresh",
        "target-session:s-fresh",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            identity: Some(("s-fresh".into(), "claude".into())),
            root: None,
            events_dir: Some(temp.path().join("claim-events")),
            ..Default::default()
        },
    );
    assert!(matches!(
        acquired_fresh,
        crate::claims::AcquireOutcome::Acquired(_)
    ));
    let fresh_emitter = crate::events::EventEmitter::new(global_events.clone(), "hook");
    fresh_emitter
        .emit(
            "loop_check_watch_idle",
            &serde_json::json!({
                "session_id": "s-fresh",
                "node": "x-fresh",
                "pr": null,
                "blocker": "ci",
                "lease_ms": 60_000,
                "expires_at_ms": std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64
                    - 1_000,
            }),
        )
        .unwrap();
    let mut replay_mails: Vec<Vec<String>> = Vec::new();
    let woke = {
        let replay_runner: crate::burn_watch::Runner = &mut |argv: &[String], _: &str| {
            if argv.len() > 2 && argv[1] == "mail" {
                replay_mails.push(argv.to_vec());
            }
            (0, "msg-1 accepted-new-turn".to_string(), String::new())
        };
        crate::watch_expiry::run_pass_with(&home, replay_runner).unwrap();
        crate::watch_expiry::run_pass_with(&home, replay_runner).unwrap();
        replay_mails
            .iter()
            .map(|argv| argv[7].clone())
            .collect::<Vec<String>>()
    };
    assert!(
        !woke.contains(&"s-genuine".to_string()),
        "a receipt predating recovery_history still names its genuine watch"
    );
    assert_eq!(
        woke,
        vec!["s-fresh"],
        "copied-store replay: recovered history stays silent, only the fresh watch wakes once"
    );
    let replay_text = crate::event_store::journal_text(&global_events, &["loop_check_watch_idle"]);
    assert!(
        replay_text.contains("s-legacy"),
        "recovered watch history stays readable"
    );

    // The error-path sections below need a due watch to reach the claims
    // read; the passes above consumed the replayed watches' receipts.
    let errorpath_emitter = crate::events::EventEmitter::new(global_events.clone(), "hook");
    errorpath_emitter
        .emit(
            "loop_check_watch_idle",
            &serde_json::json!({
                "session_id": "s-fresh",
                "node": "x-fresh",
                "pr": null,
                "blocker": "ci",
                "lease_ms": 60_000,
                "expires_at_ms": std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64
                    - 1_000,
            }),
        )
        .unwrap();

    let store = rusqlite::Connection::open(
        crate::registry_store::database_path(&home.registry_json()).unwrap(),
    )
    .unwrap();
    let document: String = store
        .query_row(
            "SELECT value FROM registry_meta WHERE key='document'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    store
        .execute(
            "UPDATE registry_meta SET value='[' WHERE key='document'",
            [],
        )
        .unwrap();
    let registry_error = crate::watch_expiry::run_pass(&home);
    store
        .execute(
            "UPDATE registry_meta SET value=?1 WHERE key='document'",
            [document],
        )
        .unwrap();

    // The due watch's session, so the pass reaches the claims read.
    legacy_entry.harness_session_id = Some("s-fresh".into());
    registry.entries = vec![legacy_entry];
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let broken_claims_root = temp.path().join("claims-root-file");
    std::fs::write(&broken_claims_root, "unreadable claims root").unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &broken_claims_root);
    let claims_error = crate::watch_expiry::run_pass(&home);

    assert!(matches!(
        acquired,
        crate::claims::AcquireOutcome::Acquired(_)
    ));
    assert_eq!(
        legacy_owner,
        vec!["x-legacy".to_string(), "x-legacy-two".to_string()]
    );
    assert_eq!(
        crate::watch_expiry::claimed_node(&legacy_owner, ""),
        Err(crate::watch_expiry::AmbiguousClaims(vec![
            "x-legacy".into(),
            "x-legacy-two".into()
        ]))
    );
    assert!(
        registry_error.is_err(),
        "registry read failure must surface"
    );
    assert!(claims_error.is_err(), "claim read failure must surface");
}
#[test]
fn the_cwd_join_reads_the_nodes_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let space = temp.path().join("space");
    for name in ["w1", "w2", "w3"] {
        std::fs::create_dir_all(space.join("worktrees").join(name)).unwrap();
    }
    std::fs::create_dir_all(temp.path().join("never/w1")).unwrap();
    std::fs::create_dir_all(temp.path().join("never/w2")).unwrap();
    let manifest = |name: &str, body: String| {
        std::fs::write(
            space.join("worktrees").join(name).join("target-state.md"),
            body,
        )
        .unwrap()
    };
    manifest(
        "w1",
        format!(
            "graph_node_id: x-1\nharness_session_id: sess-1\nowner_cwd: {}\n",
            temp.path().join("never/w1").display()
        ),
    );
    manifest(
        "w2",
        format!(
            "graph_node_id: x-1\nharness_session_id: sess-2\nowner_cwd: {}\n",
            temp.path().join("never/w2").display()
        ),
    );
    manifest(
        "w3",
        format!(
            "graph_node_id: x-2\nowner_cwd: {}\n",
            temp.path().join("never/w1").display()
        ),
    );
    let map = manifest_cwds(&space);
    // The session-matching manifest wins over the sorted first pick.
    assert_eq!(
        resolve_worker_cwd(&map, &[], "sess-2", "x-1", "/canonical"),
        Some(temp.path().join("never/w2").to_str().unwrap().to_string())
    );
    assert_eq!(
        resolve_worker_cwd(&map, &[], "sess-1", "x-1", "/canonical"),
        Some(temp.path().join("never/w1").to_str().unwrap().to_string())
    );
    // An unmatched sid among several manifests is ambiguous: unmeasured.
    assert_eq!(
        resolve_worker_cwd(&map, &[], "other", "x-1", "/canonical"),
        None
    );
    // One manifest resolves without a sid match.
    assert_eq!(
        resolve_worker_cwd(&map, &[], "nope", "x-2", "/canonical"),
        Some(temp.path().join("never/w1").to_str().unwrap().to_string())
    );
    // No manifest: the row's own cwd answers; an empty one does not.
    assert_eq!(
        resolve_worker_cwd(&map, &[], "s", "x-9", "/canonical"),
        Some("/canonical".to_string())
    );
    assert_eq!(resolve_worker_cwd(&map, &[], "s", "x-9", ""), None);
}

#[test]
fn the_claim_names_the_worktree_when_the_node_key_misses() {
    // 2026-11-12 specimen: the scope row's node string matched no
    // manifest's node key, the pre-fix resolver fell back to the row's
    // own cwd (the canonical checkout), and the pass mailed a clean
    // canonical tree for a worker whose worktree held 29 commits and
    // an open PR. The claim names the worktree, keyed by sid.
    let temp = tempfile::tempdir().unwrap();
    let worktree = temp.path().join("wt");
    std::fs::create_dir_all(&worktree).unwrap();
    let claims = vec![ClaimCwd {
        sid: "sess-1".to_string(),
        cwd: worktree.to_str().unwrap().to_string(),
    }];
    let map: HashMap<String, Vec<ManifestCwd>> = HashMap::new();
    assert_eq!(
        resolve_worker_cwd(&map, &claims, "sess-1", "x-9", "/canonical"),
        Some(worktree.to_str().unwrap().to_string())
    );
    // An unclaimed sid keeps the row-cwd fallback for rows that have
    // no manifest either.
    assert_eq!(
        resolve_worker_cwd(&map, &claims, "sess-2", "x-9", "/canonical"),
        Some("/canonical".to_string())
    );
}

#[test]
fn the_claim_disambiguates_manifests_the_sid_join_cannot() {
    let temp = tempfile::tempdir().unwrap();
    let space = temp.path().join("space");
    for name in ["w1", "w2"] {
        std::fs::create_dir_all(space.join("worktrees").join(name)).unwrap();
    }
    std::fs::create_dir_all(temp.path().join("never/w1")).unwrap();
    std::fs::create_dir_all(temp.path().join("never/w2")).unwrap();
    let manifest = |name: &str, body: String| {
        std::fs::write(
            space.join("worktrees").join(name).join("target-state.md"),
            body,
        )
        .unwrap()
    };
    manifest(
        "w1",
        format!(
            "graph_node_id: x-1\nharness_session_id: sess-2\nowner_cwd: {}\n",
            temp.path().join("never/w1").display()
        ),
    );
    manifest(
        "w2",
        format!(
            "graph_node_id: x-1\nharness_session_id: sess-3\nowner_cwd: {}\n",
            temp.path().join("never/w2").display()
        ),
    );
    let map = manifest_cwds(&space);
    let claim_tree = temp.path().join("never/w2");
    let claims = vec![ClaimCwd {
        sid: "sess-1".to_string(),
        cwd: claim_tree.to_str().unwrap().to_string(),
    }];
    // Two manifests for one node, neither names the sid: the claim
    // picks the live tree; without it the pick stays unmeasured.
    assert_eq!(
        resolve_worker_cwd(&map, &claims, "sess-1", "x-1", "/canonical"),
        Some(claim_tree.to_str().unwrap().to_string())
    );
    assert_eq!(
        resolve_worker_cwd(&map, &[], "sess-1", "x-1", "/canonical"),
        None
    );
}

#[test]
fn a_sid_named_by_two_trees_stays_unmeasured() {
    let temp = tempfile::tempdir().unwrap();
    let tree_a = temp.path().join("a");
    let tree_b = temp.path().join("b");
    std::fs::create_dir_all(&tree_a).unwrap();
    std::fs::create_dir_all(&tree_b).unwrap();
    let claims = vec![
        ClaimCwd {
            sid: "sess-1".to_string(),
            cwd: tree_a.to_str().unwrap().to_string(),
        },
        ClaimCwd {
            sid: "sess-1".to_string(),
            cwd: tree_b.to_str().unwrap().to_string(),
        },
    ];
    let map: HashMap<String, Vec<ManifestCwd>> = HashMap::new();
    // The row's own cwd never answers for a claimed session.
    assert_eq!(
        resolve_worker_cwd(&map, &claims, "sess-1", "x-9", "/canonical"),
        None
    );
}

#[test]
fn the_manifest_sid_match_beats_the_claim() {
    let temp = tempfile::tempdir().unwrap();
    let space = temp.path().join("space");
    std::fs::create_dir_all(space.join("worktrees").join("w1")).unwrap();
    std::fs::create_dir_all(temp.path().join("never/w1")).unwrap();
    std::fs::create_dir_all(temp.path().join("never/w2")).unwrap();
    std::fs::write(
        space.join("worktrees").join("w1").join("target-state.md"),
        format!(
            "graph_node_id: x-1\nharness_session_id: sess-1\nowner_cwd: {}\n",
            temp.path().join("never/w1").display()
        ),
    )
    .unwrap();
    let map = manifest_cwds(&space);
    let claims = vec![ClaimCwd {
        sid: "sess-1".to_string(),
        cwd: temp.path().join("never/w2").to_str().unwrap().to_string(),
    }];
    // The sid-matched manifest is the first answer; the claim only
    // fills gaps the manifest leaves.
    assert_eq!(
        resolve_worker_cwd(&map, &claims, "sess-1", "x-1", "/canonical"),
        Some(temp.path().join("never/w1").to_str().unwrap().to_string())
    );
}

#[test]
fn the_claim_fold_reads_the_session_worktree_binding() {
    use crate::claims::ClaimRecord;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let wt = root.join("wt");
    std::fs::create_dir_all(&wt).unwrap();
    let record = |key: &str, sid: Option<&str>, tree: Option<String>| ClaimRecord {
        schema_version: 2,
        key: key.to_string(),
        holder: format!("target-session:{}", sid.unwrap_or("")),
        acquired_at: 1,
        pid: None,
        host: "t".into(),
        pid_unavailable: true,
        expires_at: Some(1),
        reason: Some("target dispatch".into()),
        harness: Some("claude".into()),
        session_id: sid.map(str::to_string),
        pid_provenance: None,
        machine_id: None,
        metadata: {
            let mut m = serde_json::Map::new();
            if let Some(tree) = tree {
                m.insert("worktree".to_string(), Value::String(tree));
            }
            m
        },
    };
    for (key, sid, tree) in [
        ("node:x-1", Some("sess-1"), Some(wt.display().to_string())),
        ("node:x-2", Some("sess-2"), None),
    ] {
        crate::claim_store::seed_at_path(
            &crate::claims::claim_path(key, Some(root)).unwrap(),
            &record(key, sid, tree),
        );
    }
    let got = node_claim_cwds(Some(root));
    assert_eq!(
        got,
        vec![ClaimCwd {
            sid: "sess-1".to_string(),
            cwd: wt.to_str().unwrap().to_string()
        }]
    );
}

/// One env var set for a test, restored on drop, so a failing assert
/// cannot poison the process env for sibling tests.
struct EnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
impl EnvGuard {
    fn set(key: &'static str, value: &std::ffi::OsStr) -> Self {
        let guard = EnvGuard(vec![(key, std::env::var_os(key))]);
        std::env::set_var(key, value);
        guard
    }
}
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in &self.0 {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

/// The red reads consult the fleet budget before they spawn, and the
/// budget gate resolves the ledger under `FNO_STATE_DIR`. Sibling tests
/// hold that var over a tempdir carrying a refusal ledger stamped at
/// real time; these tests read it at `now_ms = 1`, so any such window
/// still open reads as an active hold and the read answers None. Take
/// the shared env lock and pin the state dir to an empty tempdir so the
/// snapshot sees no ledger at all.
fn budget_hermetic() -> (
    std::sync::MutexGuard<'static, ()>,
    tempfile::TempDir,
    EnvGuard,
) {
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let env = EnvGuard::set("FNO_STATE_DIR", tmp.path().as_os_str());
    (lock, tmp, env)
}

#[test]
fn the_red_read_is_pinned_to_the_pr_head() {
    let (_lock, _tmp, _env) = budget_hermetic();
    let mut calls: Vec<Vec<String>> = Vec::new();
    let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
        calls.push(argv.to_vec());
        let path = argv.get(2).map(String::as_str).unwrap_or("");
        if path.contains("pulls/") {
            (
                    0,
                    r#"{"head": {"sha": "1111111111111111111111111111111111111111", "ref": "feature/x"}}"#.into(),
                    String::new(),
                )
        } else {
            (0, "[\"cli-ci\",\"CodeQL\"]".into(), String::new())
        }
    };
    let red = red_at_pr_head(42, "/w", &mut runner, 1);
    assert_eq!(red, Some(vec!["cli-ci".to_string(), "CodeQL".to_string()]));
    // The head read is a raw two-token api read (no --jq): the literalized
    // path is what makes an ETag row key possible, and the head sha/ref
    // parse in-process.
    let head_read = calls.first().expect("the pulls read went out");
    assert_eq!(head_read.len(), 3, "{head_read:?}");
    assert_eq!(
        head_read.get(2).map(String::as_str),
        Some("repos/{owner}/{repo}/pulls/42")
    );
    let listing = calls
        .iter()
        .find(|a| a.get(2).is_some_and(|p| p.contains("actions/runs?")))
        .expect("two gh reads");
    assert!(
        listing
            .get(2)
            .is_some_and(|p| p.contains("branch=feature/x")),
        "{listing:?}"
    );
    assert!(
        listing
            .get(2)
            .is_some_and(|p| p.contains("head_sha=1111111111111111111111111111111111111111")),
        "{listing:?}"
    );
    assert!(
        listing.get(2).is_some_and(|p| p.contains("status=failure")),
        "{listing:?}"
    );
    assert_eq!(listing.get(4), Some(&RUNS_AT_HEAD_JQ.to_string()));
}

#[test]
fn an_unanswered_red_read_stays_unmeasured() {
    let (_lock, _tmp, _env) = budget_hermetic();
    for (pr_code, runs_code, pr_out, runs_out, expect) in [
        (1, 0, "", "[]", None),
        (
            0,
            1,
            r#"{"head": {"sha": "1111111111111111111111111111111111111111", "ref": "feature/x"}}"#,
            "[]",
            None,
        ),
        (0, 0, "", "[]", None),
        (
            0,
            0,
            r#"{"head": {"sha": "short", "ref": "feature/x"}}"#,
            "[]",
            None,
        ),
        (
            0,
            0,
            r#"{"head": {"sha": "1111111111111111111111111111111111111111", "ref": "feature/x"}}"#,
            "not-json",
            None,
        ),
        (
            0,
            0,
            r#"{"head": {"sha": "1111111111111111111111111111111111111111", "ref": "feature/x"}}"#,
            "[]",
            Some(Vec::new()),
        ),
    ] {
        let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
            if argv.get(2).is_some_and(|p| p.contains("pulls/")) {
                (pr_code, pr_out.into(), refused(pr_code))
            } else {
                (runs_code, runs_out.into(), refused(runs_code))
            }
        };
        assert_eq!(red_at_pr_head(42, "/w", &mut runner, 1), expect);
    }
}

#[test]
fn a_flaky_github_head_read_retries_then_answers() {
    let (_lock, _tmp, _env) = budget_hermetic();
    let mut calls = 0u32;
    let mut waits: Vec<u64> = Vec::new();
    let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
        calls += 1;
        if calls <= 2 {
            (1, String::new(), "gh: Server Error (HTTP 502)".into())
        } else if argv.get(2).is_some_and(|p| p.contains("pulls/")) {
            (
                    0,
                    r#"{"head": {"sha": "1111111111111111111111111111111111111111", "ref": "feature/x"}}"#.into(),
                    String::new(),
                )
        } else {
            (0, "[\"cli-ci\"]".into(), String::new())
        }
    };
    let sleep_fn = &mut |secs: u64| waits.push(secs);
    let red = red_at_pr_head_with(42, "/w", &mut runner, 1, 3, 1, sleep_fn);
    assert_eq!(red, Some(vec!["cli-ci".to_string()]));
    assert_eq!(
        calls, 4,
        "two 502s, then the recovered PR read and the runs read"
    );
    assert_eq!(waits, vec![1, 2], "backoff doubles between attempts");

    let mut calls = 0u32;
    let mut runner: Runner = &mut |_argv: &[String], _cwd: &str| {
        calls += 1;
        (1, String::new(), "gh: Server Error (HTTP 502)".into())
    };
    let sleep_fn = &mut |_secs: u64| {};
    let red = red_at_pr_head_with(42, "/w", &mut runner, 1, 2, 0, sleep_fn);
    assert_eq!(
        red, None,
        "an exhausted read is an absent result, never a verdict"
    );
    assert_eq!(calls, 2, "both attempts spent");
}

/// A failure stderr GitHub answered with a named refusal, so the read
/// gives up at once and the row never waits out a backoff.
fn refused(code: i32) -> String {
    if code == 0 {
        String::new()
    } else {
        "gh: Not Found (HTTP 404)".to_string()
    }
}

#[test]
fn red_trips_name_the_workflows_and_note_marks_a_measured_green() {
    let t = Thresholds::default();
    let trip = Counters {
        red: Some(vec![
            "cli-ci".into(),
            "guards".into(),
            "main-binaries".into(),
        ]),
        red_pr: Some(1234),
        ..Default::default()
    };
    let trips = escalation_trips(&trip, &t);
    assert_eq!(trips.len(), 1, "{trips:?}");
    assert_eq!(trips.first().map(|(s, _)| *s), Some("red-at-pr-head"));
    assert!(
        trips
            .first()
            .is_some_and(|(_, p)| p.contains("cli-ci, guards, main-binaries")),
        "{trips:?}"
    );
    assert!(
        trips
            .first()
            .is_some_and(|(_, p)| p.contains("threshold 3") && p.contains("PR #1234 head")),
        "{trips:?}"
    );
    let clean = Counters {
        red: Some(Vec::new()),
        ..Default::default()
    };
    assert!(escalation_trips(&clean, &t).is_empty());
    let unread = Counters {
        red: None,
        ..Default::default()
    };
    assert!(escalation_trips(&unread, &t).is_empty());
    let note = escalation_note_text("x-1", "s-1", "claude", "m", &clean, &[]);
    assert!(note.contains("no workflow red at the PR head"), "{note}");
    let note = escalation_note_text("x-1", "s-1", "claude", "m", &unread, &[]);
    assert!(note.contains("PR-head CI unread"), "{note}");
}

#[test]
fn the_once_note_outlives_a_scope_exit() {
    let temp = tempfile::tempdir().unwrap();
    let home = crate::paths::AgentsHome::at(temp.path().join("agents"));
    std::fs::create_dir_all(home.root()).unwrap();
    save_noted(
        &home,
        "aabb",
        &Noted {
            escalation: vec!["red-at-pr-head".to_string()],
            first_edit: false,
        },
    );
    assert_eq!(
        load_noted(&home, "aabb"),
        Noted {
            escalation: vec!["red-at-pr-head".to_string()],
            first_edit: false
        }
    );
    // A sid that fails validation stores nothing and reads default.
    assert_eq!(load_noted(&home, ""), Noted::default());
    assert_eq!(load_noted(&home, "../escape"), Noted::default());
}

/// The text a resume argv carries.
fn resume_turn(argv: &[String]) -> String {
    let at = argv.iter().position(|arg| arg == "--message");
    at.and_then(|at| argv.get(at + 1))
        .cloned()
        .expect("the wake resume carries a message")
}

#[test]
fn a_resumed_wake_carries_one_header_the_store_backs() {
    let _root = crate::paths::DeclaredRoot::declare("wake-header");
    let mut turns: Vec<String> = Vec::new();
    let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
        if argv.get(1).is_some_and(|step| step == "mail") {
            return (1, String::new(), "refused".into());
        }
        let turn = resume_turn(argv);
        let id = crate::mail_header::delivered_msg_id(&turn).expect("the turn names its mail id");
        // The claude resume refuses a header the store does not back, so the
        // row stands before the resume runs.
        assert_eq!(
            crate::chats::message_sender(&id).as_deref(),
            Some("fno/notice-router")
        );
        turns.push(turn);
        // The first resume fails, and the next pass sends the same text.
        let code = if turns.len() == 1 { 16 } else { 0 };
        (code, String::new(), String::new())
    };
    let sender = "fno/notice-router";
    assert_eq!(
        wake_with_text("s-1", false, "body", sender, &mut runner),
        (false, "resume")
    );
    assert!(
        !crate::mail_paths::live_bus_log().exists(),
        "a wake that missed records no delivery"
    );
    assert_eq!(
        wake_with_text("s-1", false, "body", sender, &mut runner),
        (true, "resume")
    );
    let headed = turns.first().cloned().unwrap_or_default();
    let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
        if argv.get(1).is_some_and(|step| step == "mail") {
            return (1, String::new(), "refused".into());
        }
        turns.push(resume_turn(argv));
        (0, String::new(), String::new())
    };
    assert_eq!(
        wake_with_text("s-1", false, &headed, sender, &mut runner),
        (true, "resume")
    );
    assert!(
        headed.starts_with("`@fno/notice-router \u{b7} fmail-"),
        "{headed}"
    );
    assert_eq!(headed.lines().nth(1), Some("body"));
    assert_eq!(
        turns,
        vec![headed.clone(); 3],
        "a repeat keeps its id, and a text with a header gets no second one"
    );
    let rows = std::fs::read_to_string(crate::mail_paths::live_bus_log()).unwrap();
    assert_eq!(rows.lines().count(), 1, "one delivery row: {rows}");
    assert!(rows.contains("hosted"), "{rows}");
}

#[test]
fn a_resume_after_a_queued_send_carries_the_queued_id() {
    let _root = crate::paths::DeclaredRoot::declare("wake-queued-id");
    let mut turns: Vec<String> = Vec::new();
    let mut runner: Runner = &mut |argv: &[String], _cwd: &str| {
        if argv.get(1).is_some_and(|step| step == "mail") {
            return (
                1,
                "{\"msg_id\":\"fmail-0123456789ab\",\"status\":\"not-confirmed\"}".into(),
                String::new(),
            );
        }
        turns.push(resume_turn(argv));
        (0, String::new(), String::new())
    };
    let (landed, via) = wake_with_text("s-1", false, "body", "fno/notice-router", &mut runner);
    assert_eq!((landed, via), (true, "resume"));
    let turn = turns.first().cloned().unwrap_or_default();
    assert!(
        turn.starts_with("`@fno/notice-router \u{b7} fmail-0123456789ab`\nbody"),
        "{turn}"
    );
    assert!(
        !crate::mail_paths::live_bus_log().exists(),
        "the send already wrote the row"
    );
}

#[test]
fn the_shared_rows_pick_the_workers_the_store_read_acts_on() {
    use crate::gc_sweep::graph_snapshot;
    use serde_json::json;
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let claims = dir.path().join("claims");
    let _claims = crate::claims::EnvVarGuard::set("FNO_CLAIMS_ROOT", claims.to_str().unwrap());
    let graph = dir.path().join("graph.db");
    let session = |sid: &str, phase: &str, ended: Value| {
        json!({"phase": phase, "harness": "claude", "session_id": sid,
               "started_at": "2026-12-23T10:00:00Z", "ended_at": ended,
               "observed_model": {"kind": "observed", "model": "m"}})
    };
    let open = |sid: &str| {
        let mut row = session(sid, "execute", Value::Null);
        if let Some(row) = row.as_object_mut() {
            row.remove("ended_at");
        }
        row
    };
    let epic = json!({"id": "x-e001", "type": "epic", "status": "in_progress",
                      "project": "fno", "cwd": "/w"});
    let worker = |status: &str| json!({"id": "x-a001", "parent": "x-e001", "status": status, "sessions": [open("s-1")]});
    let rest = [
        // The overlay reads this row blocked behind x-a001: still open.
        json!({"id": "x-a002", "status": "ready", "blocked_by": ["x-a001"],
               "sessions": [open("s-2")]}),
        json!({"id": "x-a003", "status": "done", "sessions": [open("s-3")]}),
        json!({"id": "x-a004", "status": "ready", "sessions": [
            session("s-4", "execute", json!("2026-12-23T11:00:00Z")),
            session("s-5", "execute", Value::Null),
            open("s-6"),
            open("s-1"),
        ]}),
        json!({"id": "x-a005", "status": "ready", "sessions": [
            {"phase": "review", "harness": "codex", "session_id": "s-7",
             "started_at": "2026-12-23T10:00:00Z"},
        ]}),
    ];
    let mut seeded = vec![epic.clone(), worker("in_progress")];
    seeded.extend(rest.iter().cloned());
    crate::graph_store::seed_rows(&graph, &seeded).unwrap();

    // Today's pass read, and the shared rows the pass now picks from.
    let today = store_rows(&graph, None).unwrap();
    let shared = graph_snapshot::advisory(|| graph_snapshot::working_rows(&graph)).unwrap();
    let nodes = acting_nodes(&shared, |_| true);
    let acted_on = scope_sessions(&store_rows(&graph, Some(nodes)).unwrap());
    assert_eq!(acted_on, scope_sessions(&today));
    for sid in ["s-1", "s-2", "s-6"] {
        assert!(acted_on.contains_key(sid), "{sid} is an open worker");
    }
    for sid in ["s-3", "s-4", "s-7"] {
        assert!(!acted_on.contains_key(sid), "{sid} is out of scope");
    }
    // Owner notes route from the shared rows: the fields territory reads.
    let owner_fields = |rows: &[Value]| -> Vec<Vec<Option<Value>>> {
        rows.iter()
            .map(|row| {
                ["id", "type", "parent", "project", "cwd"]
                    .iter()
                    .map(|key| row.get(*key).filter(|value| !value.is_null()).cloned())
                    .collect()
            })
            .collect()
    };
    assert_eq!(owner_fields(shared.as_slice()), owner_fields(&today));

    // The pass picks from rows up to this old, so it acts on the store read.
    assert_eq!(
        graph_snapshot::BACKGROUND_MAX_AGE,
        std::time::Duration::from_secs(180)
    );
    let mut closed = vec![epic, worker("done")];
    closed.extend(rest.iter().cloned());
    crate::graph_store::seed_rows(&graph, &closed).unwrap();
    let held = graph_snapshot::advisory(|| graph_snapshot::working_rows(&graph)).unwrap();
    assert!(std::sync::Arc::ptr_eq(&held, &shared));
    assert!(scope_sessions(&held).contains_key("s-1"));
    let fresh = store_rows(&graph, Some(vec!["x-a001".into()])).unwrap();
    assert!(!scope_sessions(&fresh).contains_key("s-1"));
}

#[test]
fn a_session_is_judged_on_every_node_it_holds() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (dir.path().join("old"), dir.path().join("new"));
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(&new).unwrap();
    let path = |p: &std::path::Path| p.to_str().unwrap().to_string();
    let gone = path(&dir.path().join("gone"));
    let held = |node: &str, started: i64| ScopedSession {
        node: node.into(),
        observed_model: None,
        started_at: Some(started),
    };
    // The parked node opened first; the session works the newer one, which
    // shares its folder with a third; a fourth names a folder that is gone.
    let held = vec![
        held("x-park", 100),
        held("x-work", 200),
        held("x-twin", 150),
        held("x-gone", 300),
    ];
    let manifest = |cwd: &std::path::Path| {
        vec![ManifestCwd {
            cwd: path(cwd),
            sid: "s-1".into(),
        }]
    };
    let cwds = HashMap::from([
        ("x-park".to_string(), manifest(&old)),
        ("x-work".to_string(), manifest(&new)),
        ("x-twin".to_string(), manifest(&new)),
    ]);
    let checkouts = held_checkouts(&held, &cwds, &[], "s-1", &gone);
    let nodes: Vec<&str> = checkouts.iter().map(|(s, _)| s.node.as_str()).collect();
    assert_eq!(
        nodes,
        ["x-park", "x-work", "x-twin"],
        "a gone folder leaves the set"
    );
    assert_eq!(
        current_work(&checkouts).map(|(s, _)| s.node.as_str()),
        Some("x-work")
    );

    let heads = std::cell::RefCell::new(HashMap::from([(path(&old), 7u64), (path(&new), 3u64)]));
    let mut git = |argv: &[String], cwd: &str| {
        let n = heads.borrow().get(cwd).copied().unwrap_or_default();
        let out = if argv.get(1).map(String::as_str) == Some("log") {
            format!("h{n} 1000")
        } else {
            n.to_string()
        };
        (0, out, String::new())
    };
    let note = |writer: &str, ts: i64| NodeFacts {
        notes: vec![(writer.to_string(), ts)],
        last_thread_at: Some(ts),
        ..NodeFacts::default()
    };
    let mut facts = HashMap::from([("x-park".to_string(), note("lead", 500))]);
    let mut pass = |cost: f64, facts: &HashMap<String, NodeFacts>, prev: Option<&BurnState>| {
        let mut sample = sample_held("s-1", &checkouts, facts, &mut git);
        sample.cost_usd = Some(cost);
        decide(prev, &sample, 2000, 7200, 0.01)
    };
    let (d, state) = pass(1.0, &facts, None);
    assert_eq!(d, Decision::FirstSight);
    assert_eq!(
        state.commits,
        Some(10),
        "two nodes in one folder count once"
    );

    // Spend grew and the parked node sat flat, but the worked node committed.
    heads.borrow_mut().insert(path(&new), 4);
    let (d, state) = pass(2.0, &facts, Some(&state));
    assert_eq!(d, Decision::StandDown);
    // A lead's note on the parked node does not speak for the worker's spend.
    facts.insert("x-park".into(), note("lead", 600));
    let (d, state) = pass(3.0, &facts, Some(&state));
    assert!(matches!(d, Decision::Wake(_)), "{d:?}");
    // The worker's own note quiets the spend arm for one interval only.
    facts.insert("x-park".into(), note("s-1", 700));
    let (d, state) = pass(4.0, &facts, Some(&state));
    assert_eq!(d, Decision::StandDown);
    let (d, _) = pass(5.0, &facts, Some(&state));
    assert!(matches!(d, Decision::Wake(_)), "{d:?}");

    // An empty checkout is a missing first edit, until the node has a PR.
    let (work, cwd) = current_work(&checkouts).unwrap();
    let mut empty = |argv: &[String], _: &str| {
        let out = match argv.get(1).map(String::as_str) {
            Some("rev-parse") => "origin/main",
            Some("rev-list") => "0",
            _ => "",
        };
        (0, out.to_string(), String::new())
    };
    let mut overdue = |pr| first_edit_overdue(work, pr, "s-1", "claude", cwd, 20, &mut empty, 2000);
    assert!(overdue(None).is_some_and(|note| note.contains("node x-work")));
    assert_eq!(overdue(Some(1696)), None);
}

#[test]
fn a_session_parked_on_person_gets_no_burn_notice_unless_its_park_is_unread() {
    // A worker parked on a ruling with its PR green: each answer to a notice
    // cost about $0.10, past the floor, so it fired the next notice.
    let mut park = crate::park_sweep::Park::default();
    park.session_id = "s-parked".into();
    park.on = "D4063".into();
    let parked = Ok(vec![park]);
    let mut state = BurnState {
        cost_usd: Some(100.89),
        head: Some("a".into()),
        commits: Some(1),
        touched_at: Some(1000),
        ..Default::default()
    };
    for cost in [100.98, 101.08] {
        let flat = sample(Some(cost), Some("a"), Some(1000));
        let (d, next) = decide(Some(&state), &flat, 9000, 7200, 0.01);
        assert!(matches!(d, Decision::Wake(_)), "${cost} is a wake: {d:?}");
        assert_eq!(
            parked_on(&parked, "s-parked"),
            Some("D4063"),
            "parked_on_person holds the ${cost} notice"
        );
        state = next;
    }
    // A session with no park of its own is woken as before.
    assert_eq!(parked_on(&parked, "s-other"), None);
    assert_eq!(parked_on(&Ok(Vec::new()), "s-parked"), None);
    // A park record nobody could read proves no park, so the notice goes.
    let unread = Err(crate::park_sweep::SweepError::Read("locked".into()));
    assert_eq!(parked_on(&unread, "s-parked"), None);
}

#[test]
fn a_park_ends_when_its_session_works_again_so_parked_on_person_lifts() {
    use serde_json::json;
    use std::io::Write;
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let home = AgentsHome::at(td.path().join("agents"));
    home.ensure_root().unwrap();
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&crate::state::Registry::default()).unwrap(),
    );
    let append = |path: &Path, row: Value| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{row}").unwrap();
    };
    let now = chrono::Utc::now();
    let at = |minutes: i64| (now - chrono::Duration::minutes(minutes)).to_rfc3339();
    // A finished run, then a stop parked on its lead.
    append(
        &crate::daemon::global_events_path(&home),
        json!({"ts": at(90), "type": "loop_check_question_gate", "source": "hook", "data": {
            "session_id": "run-1", "harness_session_id": "s-lead-wait",
            "gate": "person_park", "held": ["lead"], "node": "x-1", "cwd": td.path()}}),
    );
    let now_ms = now.timestamp_millis();
    let parks = crate::park_sweep::current_parks(&home, now_ms);
    assert_eq!(parked_on(&parks, "s-lead-wait"), Some("lead"), "{parks:?}");
    // The lead's order starts a turn. From then on the session is at work,
    // and its later silence or spend is news the mailers must send.
    append(
        &home.events_jsonl(),
        json!({"ts": at(30), "type": "inside_leg_report", "source": "daemon",
               "data": {"session_id": "s-lead-wait", "state": "working"}}),
    );
    let parks = crate::park_sweep::current_parks(&home, now_ms);
    assert_eq!(parked_on(&parks, "s-lead-wait"), None, "{parks:?}");
}
