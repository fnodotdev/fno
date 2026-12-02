use super::*;

fn led(json: &str) -> Vec<Value> {
    serde_json::from_str::<Vec<Value>>(json).unwrap()
}

fn facts<'a>(session: &'a str, node: Option<&'a str>, reason: &'a str) -> TerminalRouteFacts<'a> {
    TerminalRouteFacts {
        cwd: Path::new("/nonexistent-cwd-for-decide-only"),
        session_id: session,
        harness_session_id: None,
        node,
        reason,
        postmortem: None,
        elapsed_min: None,
        claim_key: None,
        claim_holder: None,
        project_events: Path::new("/nonexistent-events"),
        global_events: Path::new("/nonexistent-events"),
    }
}

#[test]
fn budget_ladder_routes_by_node_history() {
    // First trip on the node rides the rung-0 resume timer: no prior
    // Budget terminal on this node in the ledger.
    let ledger: Vec<Value> = Vec::new();
    let f = facts("cur", Some("x-n"), "Budget");
    let (class, rung, _) = decide(&f, &ledger).unwrap();
    assert_eq!(class, HelpClass::Budget);
    assert_eq!(rung, 0);

    // Second trip with no delivered step between: a resume burns the cap
    // again for nothing, so the run routes stuck.
    let ledger = led(r#"[
            {"fno_id":"a1","graph_node_id":"x-n","termination_reason":"Budget"},
            {"fno_id":"a2","graph_node_id":"x-n","termination_reason":"Budget"},
            {"fno_id":"cur","graph_node_id":"x-n","termination_reason":"Budget"}
        ]"#);
    let (class, rung, _) = decide(&f, &ledger).unwrap();
    assert_eq!(class, HelpClass::Stuck);
    assert_eq!(rung, 2);

    // Second trip after a delivered step asks the lead with the spend.
    let ledger = led(r#"[
            {"fno_id":"a1","graph_node_id":"x-n","termination_reason":"Budget"},
            {"fno_id":"a2","graph_node_id":"x-n","termination_reason":"DonePRGreen"},
            {"fno_id":"cur","graph_node_id":"x-n","termination_reason":"Budget"}
        ]"#);
    let (class, rung, _) = decide(&f, &ledger).unwrap();
    assert_eq!(class, HelpClass::Budget);
    assert_eq!(rung, 1);

    // Rows from other nodes never count as priors: the ladder is
    // node-scoped.
    let ledger = led(r#"[
            {"fno_id":"a1","graph_node_id":"other","termination_reason":"Budget"},
            {"fno_id":"cur","graph_node_id":"x-n","termination_reason":"Budget"}
        ]"#);
    let (class, rung, _) = decide(&f, &ledger).unwrap();
    assert_eq!(class, HelpClass::Budget);
    assert_eq!(rung, 0);
}

#[test]
fn terminal_evidence_reports_unmetered_cost() {
    // The row data carries the run's postmortem path: the pair rule
    // reads it from a prior run's row. Absent reads as null, never an
    // omitted key.
    let mut f = facts("cur", Some("x-n"), "Budget");
    f.postmortem = Some("/tmp/pm-cur.md");
    let data = terminal_data(
        &f,
        &HelpClass::Budget,
        "terminal Budget",
        0,
        "terminal:Budget",
        "axis=cost value=1.5 cap=0.5",
    );
    assert_eq!(
        data.get("postmortem").and_then(Value::as_str),
        Some("/tmp/pm-cur.md")
    );
    let bare = facts("cur", Some("x-n"), "Budget");
    let data = terminal_data(
        &bare,
        &HelpClass::Budget,
        "terminal Budget",
        0,
        "terminal:Budget",
        "ev",
    );
    assert_eq!(data.get("postmortem").map(Value::is_null), Some(true));
    let unmetered = facts("session-without-meter", Some("x-n"), "Budget");
    assert!(terminal_evidence(&unmetered).contains("spend=unmetered"));

    // The pair evidence names both postmortems; a legacy row without
    // the key reads as unrecorded.
    let prior = serde_json::json!({
        "run": "a1",
        "data": {"kind": "terminal", "postmortem": "/tmp/pm-a1.md"}
    });
    let ev = pair_evidence(
        "x-n",
        &prior,
        Some("/tmp/pm-cur.md"),
        "axis=cost value=1.5 cap=0.5; spend=$1.50",
    );
    assert!(ev.contains("postmortems: /tmp/pm-cur.md and /tmp/pm-a1.md"));
    let legacy = serde_json::json!({"run": "a0", "data": {"kind": "terminal"}});
    let ev = pair_evidence("x-n", &legacy, None, "terminal Budget on node");
    assert!(ev.contains("unrecorded (row predates the terminal route)"));

    // The budget axis facts read cap and value off the termination row;
    // a malformed cap reads as absent while the trip stays real.
    let row = serde_json::json!({
        "ts": "2026-10-10T12:00:00Z",
        "data": {"session_id": "cur", "axis": "cost", "cap": 0.5, "value": 1.5}
    });
    let (axis, cap, value) = budget_axis_facts(&row).unwrap();
    assert_eq!(axis, "cost");
    assert_eq!(cap.as_deref(), Some("0.5"));
    assert_eq!(value, "1.5");
    let bare = serde_json::json!({
        "ts": "2026-10-10T12:00:00Z",
        "data": {"session_id": "cur", "axis": "cost", "value": 1.5}
    });
    let (axis, cap, _) = budget_axis_facts(&bare).unwrap();
    assert_eq!(axis, "cost");
    assert_eq!(cap, None);
}
