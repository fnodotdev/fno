use super::*;

#[test]
fn tier_wake_releases_the_parked_seat() {
    let watch = Evidence {
        event_id: "watch".into(),
        seq: 1,
        ts_ms: 100,
        kind: WATCH_IDLE.into(),
        session_id: Some("session".into()),
        data: serde_json::json!({"blocker":"ci_tier", "expires_at_ms":1000}),
    };
    let wake = Evidence {
        event_id: "wake".into(),
        seq: 2,
        ts_ms: 200,
        kind: "ci_tier_wake".into(),
        session_id: Some("session".into()),
        data: serde_json::json!({}),
    };
    assert_eq!(
        watch_blockers(&[watch.clone()], &BTreeMap::new())
            .get("session")
            .map(String::as_str),
        Some("ci_tier")
    );
    let mut queued = wake.clone();
    queued.data = serde_json::json!({"via": "durable"});
    assert!(watch_blockers(&[watch.clone(), queued], &BTreeMap::new()).contains_key("session"));
    assert!(!watch_blockers(&[watch, wake], &BTreeMap::new()).contains_key("session"));
}

fn stage(path: &std::path::Path, row: Value) {
    use std::io::Write;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(f, "{row}").unwrap();
}

#[test]
fn a_daemon_stop_ends_its_session_watch_and_spares_a_same_name_respawn() {
    // The daemon journals agent_stopped in the agents home, by row name;
    // the hooks journal watches globally, by session. A stop read only
    // from the global stream, or never tied to a session, let quiet
    // recovery and the expiry arm wake a worker its lead stopped.
    let td = tempfile::TempDir::new().unwrap();
    let home = AgentsHome::at(td.path().join("agents"));
    let now = chrono::Utc::now();
    let at = |minutes: i64| (now - chrono::Duration::minutes(minutes)).to_rfc3339();
    let row = |name: &str, session: &str, born: String| {
        let mut entry = crate::state::RegistryEntry::default();
        entry.name = name.into();
        entry.harness_session_id = Some(session.into());
        entry.created_at = born;
        entry
    };
    let mut registry = crate::state::Registry::default();
    registry
        .entries
        .push(row("t-x-1-glm", "s-stopped", at(120)));
    // Born after its name's stop: a respawn the old stop must not touch.
    registry.entries.push(row("t-x-2-glm", "s-respawn", at(5)));
    home.ensure_root().unwrap();
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let watch = |session: &str| {
        serde_json::json!({"ts": at(30), "type": WATCH_IDLE, "source": "hook",
                "data": {"session_id": session, "node": "x-1", "blocker": "ci",
                    "expires_at_ms": now.timestamp_millis() + 60_000}})
    };
    stage(
        &crate::daemon::global_events_path(&home),
        watch("s-stopped"),
    );
    stage(&home.events_jsonl(), watch("s-daemon"));
    let stop = |name: &str, minutes: i64| {
        serde_json::json!({"ts": at(minutes), "type": "agent_stopped",
                "source": "daemon", "data": {"name": name}})
    };
    stage(&home.events_jsonl(), stop("t-x-1-glm", 10));
    stage(&home.events_jsonl(), stop("t-x-2-glm", 10));

    let evidence = read_evidence(&home, now.timestamp_millis() + 1000).unwrap();
    let stopped: Vec<_> = evidence
        .iter()
        .filter(|e| e.kind == "agent_stopped")
        .map(|e| {
            (
                e.data.get("name").and_then(Value::as_str).unwrap(),
                e.session_id.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        stopped,
        vec![("t-x-1-glm", Some("s-stopped")), ("t-x-2-glm", None)]
    );
    let found = watches(&evidence);
    assert_eq!(
        found
            .iter()
            .map(|w| w.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["s-stopped"],
        "a watch is the hook's to arm, never the daemon journal's"
    );
    assert!(!is_current_watch(&found[0], &evidence));
    let seqs: Vec<i64> = evidence.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, (0..evidence.len() as i64).collect::<Vec<_>>());
}

#[test]
#[allow(clippy::indexing_slicing)]
fn due_wakes_on_a_lost_host_or_a_spent_bound_and_stops_after_three() {
    const ARMED: i64 = 1_000_000;
    const BOUND: i64 = ARMED + 900_000;
    let watch_row = |blocker: &str| Evidence {
        event_id: "w".into(),
        seq: 0,
        ts_ms: ARMED,
        kind: WATCH_IDLE.into(),
        session_id: Some("harness".into()),
        data: serde_json::json!({"session_id": "run", "harness": "claude",
            "blocker": blocker, "expires_at_ms": BOUND}),
    };
    let wake = |ts_ms: i64| Evidence {
        event_id: format!("r{ts_ms}"),
        seq: 1,
        ts_ms,
        kind: WAKE_EVENT.into(),
        session_id: Some("harness".into()),
        data: serde_json::json!({"session_id": "harness", "watch_event_id": "w"}),
    };
    let minute = 60_000;
    let idle = Some((false, ARMED + 1));
    // (why, blocker, host start, newest turn, wakes sent, now, verdict)
    let cases = [
        (
            "inside the bound",
            "ci",
            None,
            idle,
            vec![],
            BOUND - 1,
            None,
        ),
        (
            "inside the grace",
            "ci",
            None,
            idle,
            vec![],
            BOUND + minute,
            None,
        ),
        (
            "an endless loop past the grace",
            "local",
            None,
            idle,
            vec![],
            BOUND + 2 * minute,
            Some(Due::Bound),
        ),
        (
            "a gate park has no watcher to wait for",
            "gh_read",
            None,
            idle,
            vec![],
            BOUND,
            Some(Due::Bound),
        ),
        (
            "the host restarted",
            "ci",
            Some(ARMED + minute),
            idle,
            vec![],
            ARMED + 2 * minute,
            Some(Due::WatcherGone),
        ),
        (
            "the new host already runs a turn",
            "ci",
            Some(ARMED + minute),
            Some((true, ARMED + 2 * minute)),
            vec![],
            BOUND + 3 * minute,
            None,
        ),
        (
            "a host older than the watch",
            "ci",
            Some(ARMED - 1),
            idle,
            vec![],
            BOUND - 1,
            None,
        ),
        (
            "a wake still has its five minutes",
            "ci",
            Some(ARMED + minute),
            idle,
            vec![ARMED + 2 * minute],
            ARMED + 6 * minute,
            None,
        ),
        (
            "no turn followed the wake",
            "ci",
            Some(ARMED + minute),
            idle,
            vec![ARMED + 2 * minute],
            ARMED + 7 * minute,
            Some(Due::WatcherGone),
        ),
        (
            "a turn followed the wake",
            "ci",
            Some(ARMED + minute),
            Some((false, ARMED + 3 * minute)),
            vec![ARMED + 2 * minute],
            ARMED + 9 * minute,
            None,
        ),
        (
            "three wakes went unanswered",
            "ci",
            Some(ARMED + minute),
            idle,
            vec![ARMED + 2 * minute, ARMED + 7 * minute, ARMED + 12 * minute],
            ARMED + 17 * minute,
            Some(Due::Unanswered),
        ),
        (
            "the raise is the last act",
            "ci",
            Some(ARMED + minute),
            idle,
            vec![
                ARMED + 2 * minute,
                ARMED + 7 * minute,
                ARMED + 12 * minute,
                ARMED + 17 * minute,
            ],
            ARMED + 60 * minute,
            None,
        ),
    ];
    for (why, blocker, started_ms, turn, wakes, now, verdict) in cases {
        let mut evidence = vec![watch_row(blocker)];
        evidence.extend(wakes.into_iter().map(wake));
        let watch = watch_of(&evidence[0]).unwrap();
        let host = HostFacts {
            started_ms,
            turn,
            ..Default::default()
        };
        assert_eq!(due(&watch, now, &evidence, Some(&host)), verdict, "{why}");
    }
    // A stop row that carries only the run id still ends the watch.
    let mut evidence = vec![watch_row("ci")];
    assert_eq!(current_watches(&evidence).len(), 1);
    evidence.push(Evidence {
        event_id: "t".into(),
        seq: 1,
        ts_ms: ARMED + 1,
        kind: "termination".into(),
        session_id: Some("run".into()),
        data: serde_json::json!({"session_id": "run"}),
    });
    let watch = watch_of(&evidence[0]).unwrap();
    assert_eq!(watch.session_id, "harness");
    assert!(!is_current_watch(&watch, &evidence));
    assert!(current_watches(&evidence).is_empty());
}

#[test]
#[allow(clippy::indexing_slicing)]
fn replay_a_resumed_host_wakes_its_session_once_by_the_harness_id() {
    // The measured order: a claude worker armed a ci watch under its run id,
    // its host restarted about three minutes later with no turn, and the
    // store held one row newer than the pass.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let claims_root = td.path().join("claims-root");
    std::fs::create_dir_all(&claims_root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &claims_root);
    let home = AgentsHome::at(td.path().join("agents"));
    home.ensure_root().unwrap();
    let mut entry = crate::state::RegistryEntry::default();
    entry.name = "t-live-count-reads".into();
    entry.harness = Some("claude".into());
    entry.harness_session_id = Some("s-harness".into());
    entry.status = crate::AgentStatus::Live;
    let mut registry = crate::state::Registry::default();
    registry.entries.push(entry);
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let acquired = crate::claims::acquire(
        "node:x-1",
        "target-session:s-harness",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            identity: Some(("s-harness".into(), "claude".into())),
            root: None,
            events_dir: Some(td.path().join("claim-events")),
            ..Default::default()
        },
    );
    assert!(matches!(
        acquired,
        crate::claims::AcquireOutcome::Acquired(_)
    ));
    let now = chrono::Utc::now();
    let at = |minutes: i64| (now - chrono::Duration::minutes(minutes)).to_rfc3339();
    let global = crate::daemon::global_events_path(&home);
    let watch = |ts: String, session: &str| {
        serde_json::json!({"ts": ts, "type": WATCH_IDLE, "source": "hook",
            "data": {"session_id": session, "harness_session_id": "s-harness",
                "harness": "claude", "pr": 1424, "blocker": "ci", "lease_ms": 1,
                "expires_at_ms": now.timestamp_millis() + 600_000}})
    };
    stage(&global, watch(at(5), "s-run"));
    // Newer than the pass: left for the next one, never an error.
    stage(&global, {
        let mut row = watch(at(-30), "s-other");
        row["data"]["harness_session_id"] = serde_json::json!("s-other");
        row
    });
    let report = |ts: String, kind: &str, data: Value| serde_json::json!({"ts": ts, "type": kind, "source": "daemon", "data": data});
    stage(
        &home.events_jsonl(),
        report(
            at(5),
            "inside_leg_report",
            serde_json::json!({"session_id": "s-harness", "seq": 1, "state": "done"}),
        ),
    );
    stage(
        &home.events_jsonl(),
        report(
            at(2),
            "session_report_stored",
            serde_json::json!({"session_id": "s-harness", "harness": "claude",
                "related_filled": false, "source": "resume"}),
        ),
    );

    let mut mails: Vec<(String, String)> = Vec::new();
    let runner: crate::burn_watch::Runner = &mut |argv: &[String], _: &str| {
        mails.push((argv[7].clone(), argv[8].clone()));
        (0, "msg-1 accepted-new-turn".to_string(), String::new())
    };
    run_pass_with(&home, runner).unwrap();
    run_pass_with(&home, runner).unwrap();
    assert_eq!(mails.len(), 1, "one wake for one watch: {mails:?}");
    assert_eq!(mails[0].0, "s-harness");
    assert!(mails[0].1.contains("PR #1424"), "{}", mails[0].1);
    assert!(mails[0].1.contains("watcher is gone"), "{}", mails[0].1);
}
