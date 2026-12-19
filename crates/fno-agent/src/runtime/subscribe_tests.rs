use super::*;

#[test]
fn classifies_hook_report_without_name() {
    let t = classify(&json!({
        "type": "inside_leg_report",
        "data": {"session_id": "sid-1", "seq": 3, "state": "blocked"}
    }))
    .unwrap();
    assert_eq!(t.category, "state");
    assert_eq!(t.authority, "hook");
    assert_eq!(t.agent, None);
    assert_eq!(t.session_id.as_deref(), Some("sid-1"));
    assert_eq!(t.state, "blocked");
    assert_eq!(t.seq, Some(3));
}

#[test]
fn cleared_screen_state_reads_idle() {
    let t = classify(&json!({
            "type": "screen_state_change",
            "data": {"name": "wkA", "state": Value::Null, "rule": Value::Null, "seq": 2, "cleared": true}
        }))
        .unwrap();
    assert_eq!(t.category, "state");
    assert_eq!(t.authority, "screen");
    assert_eq!(t.agent.as_deref(), Some("wkA"));
    assert_eq!(t.state, "idle");
}

#[test]
fn ignores_non_transition_kinds() {
    assert!(classify(&json!({"type": "agent_spawned", "data": {"name": "wkA"}})).is_none());
    assert!(classify(&json!({"type": "daemon_started", "data": {"pid": 1}})).is_none());
    assert!(classify(&json!({"no_type": true})).is_none());
}

fn stamp_rfc3339(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[test]
fn poll_streams_a_row_committed_after_the_cursor() {
    // AC8-HP: the connect cursor skips pre-connect rows; one post-connect
    // commit streams once.
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    let now_ms = chrono::Utc::now().timestamp_millis();
    let pre = json!({"ts": stamp_rfc3339(now_ms - 5_000), "type": "inside_leg_report",
            "source": "daemon", "data": {"session_id": "s0", "seq": 1, "state": "working"}});
    crate::event_store::append_envelope(&journal, &pre.to_string(), None).unwrap();
    let mut cursor = connect_cursor(&journal, now_ms);
    let history = json!({"ts": stamp_rfc3339(now_ms + 5_000), "type": "inside_leg_report",
            "source": "daemon", "data": {"session_id": "historical", "seq": 1, "state": "blocked"}});
    let receipt = crate::event_store::append_envelope(
        &journal,
        &history.to_string(),
        Some("historical-transition"),
    )
    .unwrap();
    let db = rusqlite::Connection::open(receipt.store).unwrap();
    db.execute_batch(
        "CREATE TABLE recovery_history(event_id TEXT PRIMARY KEY, batch TEXT NOT NULL)",
    )
    .unwrap();
    db.execute(
        "INSERT INTO recovery_history VALUES (?1,?2)",
        rusqlite::params![receipt.event_id, "copy-batch"],
    )
    .unwrap();
    drop(db);
    let post = json!({"ts": stamp_rfc3339(now_ms + 5_000), "type": "inside_leg_report",
            "source": "daemon", "data": {"session_id": "s1", "seq": 1, "state": "blocked"}});
    crate::event_store::append_envelope(&journal, &post.to_string(), None).unwrap();
    let lines = poll(&journal, &mut cursor);
    assert_eq!(
        lines.len(),
        1,
        "only the post-connect row streams: {lines:?}"
    );
    assert!(lines[0].contains("s1"), "{lines:?}");
    assert!(
        poll(&journal, &mut cursor).is_empty(),
        "delivered rows never repeat"
    );
}
