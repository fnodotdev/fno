use super::*;

fn trace(id: &str, session: &str, kind: &str, at: &str) -> Value {
    json!({"id": id, "session_id": {"value": session, "basis": "event"},
            "signal_kind": kind, "created_at": at})
}

#[test]
fn evals_ledger_scores_a_go_node_and_gates_a_persona_edit_on_a_gain() {
    let closed = DateTime::parse_from_rfc3339("2026-11-10T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let details =
        "cluster: layer=harness kind=no_progress\nsession s1 span t-s1/a\nsession s2 span t-s2/b";
    let traces = vec![
        trace("t1", "s1", "no_progress", "2026-11-05T00:00:00Z"),
        trace("t2", "s2", "no_progress", "2026-11-06T00:00:00Z"),
        trace("t3", "s3", "no_progress", "2026-11-12T00:00:00Z"),
        trace("t4", "s4", "revert", "2026-11-12T00:00:00Z"),
    ];
    let row = go_row(
        "go-1",
        details,
        Some("https://example.test/pr/9"),
        closed,
        &traces,
    );
    assert_eq!(row.trace_ids, ["t1", "t2"]);
    assert_eq!((row.score_before, row.score_after), (Some(2.0), Some(1.0)));
    assert_eq!(row.outcome, Outcome::Improved);
    assert_eq!(row.pr.as_deref(), Some("https://example.test/pr/9"));
    assert_eq!(row.golden, None);
    let line = serde_json::to_value(&row).unwrap();
    assert_eq!(line.pointer("/golden"), Some(&Value::Null), "{line}");
    assert_eq!(line.pointer("/go_node"), Some(&json!("go-1")), "{line}");

    // Append lands once, and a persona edit without a gain is refused.
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let base: Learning = serde_json::from_value(json!({"change": "c1", "kind": "pr",
            "trace_ids": [], "golden": "g", "score_before": 0.4, "pr": "u",
            "score_after": 0.6, "outcome": "improved"}))
    .unwrap();
    assert!(append(state, base.clone()).unwrap());
    assert!(!append(state, base).unwrap());
    let mut persona: Learning = serde_json::from_value(json!({"change": "persona-new-user@abc",
            "kind": "persona", "trace_ids": [], "score_before": 0.8, "score_after": 0.8,
            "outcome": "unmeasured"}))
    .unwrap();
    let refused = append(state, persona.clone()).unwrap_err().to_string();
    assert!(refused.contains("did not rise"), "{refused}");
    persona.score_after = Some(0.85);
    assert!(append(state, persona).unwrap());
    let rows = read(state);
    assert_eq!(rows.len(), 2);
    let last = rows.last().unwrap();
    assert_eq!(last.outcome, Outcome::Improved);
    assert!(last.recorded_at.is_some());
}
