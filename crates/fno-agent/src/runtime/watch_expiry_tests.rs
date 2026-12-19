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
        watch_blockers(&[watch.clone()])
            .get("session")
            .map(String::as_str),
        Some("ci_tier")
    );
    let mut queued = wake.clone();
    queued.data = serde_json::json!({"via": "durable"});
    assert!(watch_blockers(&[watch.clone(), queued]).contains_key("session"));
    assert!(!watch_blockers(&[watch, wake]).contains_key("session"));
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
