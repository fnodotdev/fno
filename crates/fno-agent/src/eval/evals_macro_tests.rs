use super::*;

/// The Python test fixture's `_event(ts, type, session=..., node=..., **data)`.
fn event(
    ts: &str,
    event_type: &str,
    session: Option<&str>,
    node: Option<&str>,
    data: Value,
) -> Value {
    let mut payload = data.as_object().cloned().unwrap_or_default();
    if let Some(s) = session {
        payload.insert("session_id".into(), json!(s));
    }
    if let Some(n) = node {
        payload.insert("node_id".into(), json!(n));
    }
    json!({"ts": ts, "type": event_type, "data": payload})
}

fn rows_of(values: &[Value]) -> Vec<Row> {
    values.iter().map(Row::from_event).collect()
}

#[test]
fn leaderboard_ranks_upstream_suspect_for_repeated_failure() {
    let rows = rows_of(&[
        event(
            "2026-09-12T10:00:00Z",
            "loop_check_watch_idle",
            Some("s1"),
            Some("n1"),
            json!({"reason": "ci"}),
        ),
        event(
            "2026-09-12T10:01:00Z",
            "termination",
            Some("s1"),
            Some("n1"),
            json!({"reason": "Budget"}),
        ),
        event(
            "2026-09-12T11:00:00Z",
            "loop_check_watch_idle",
            Some("s2"),
            Some("n2"),
            json!({"reason": "ci"}),
        ),
        event(
            "2026-09-12T11:01:00Z",
            "termination",
            Some("s2"),
            Some("n2"),
            json!({"reason": "Budget"}),
        ),
        event(
            "2026-09-12T12:00:00Z",
            "loop_check_watch_idle",
            Some("s3"),
            Some("n3"),
            json!({"reason": "ci"}),
        ),
    ]);
    let board = build_leaderboard(&rows, false);
    let (_, acc) = board
        .iter()
        .find(|(p, _)| p == "termination:Budget")
        .unwrap();
    assert_eq!(acc.sessions.len(), 2);
    assert_eq!(acc.count, 2);
    assert_eq!(acc.nodes.len(), 2);
    let sessions = sessions_map(&rows);
    let suspects = suspects_for_pattern(&sessions, &rows, "termination:Budget", 20, false);
    assert_eq!(suspects[0]["pattern"], json!("loop_check_watch_idle:ci"));
    assert!((suspects[0]["lift"].as_f64().unwrap() - 1.6667).abs() < 1e-9);
}

#[test]
fn journals_report_malformed_lines_and_invalid_timestamps() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    std::fs::write(
        &journal,
        format!(
            "{}\nnot json\n{}\n{}\n{}\n",
            event(
                "2026-09-12T10:00:00Z",
                "termination",
                None,
                None,
                json!({"reason": "Budget"})
            ),
            event(
                "2026-09-12T10:01:00Z",
                "termination",
                None,
                None,
                json!({"reason": "NoProgress"})
            ),
            event(
                "not-a-timestamp",
                "termination",
                None,
                None,
                json!({"reason": "Interrupted"})
            ),
            event(
                "2026-09-12T10:02:00",
                "termination",
                None,
                None,
                json!({"reason": "Naive"})
            ),
        ),
    )
    .unwrap();
    let (raw, cov) = read_journals(
        &[journal],
        parse_since("2026-09-01").unwrap().timestamp_millis(),
    );
    let cutoff = parse_since("2026-09-01").unwrap();
    let (rows, coverage) = filter_since(raw, cutoff, cov);
    assert_eq!(rows.len(), 2);
    assert_eq!(coverage.malformed_lines, 1);
    assert_eq!(coverage.invalid_timestamps, Some(2));
    assert!(!coverage.complete);
}
