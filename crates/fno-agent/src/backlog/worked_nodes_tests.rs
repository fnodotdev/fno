use super::*;

fn row(name: &str, session: &str, node: Option<&str>) -> GateRow {
    GateRow {
        name: name.to_string(),
        label: name.to_string(),
        session: session.to_string(),
        node: node.map(|n| n.to_string()),
    }
}

fn node(id: &str, status: &str, sessions: Value) -> Value {
    serde_json::json!({"id": id, "status": status, "sessions": sessions})
}

fn open(sid: &str) -> Value {
    serde_json::json!({
        "phase": "execute", "harness": "claude", "session_id": sid,
        "started_at": "2026-10-05T00:00:00Z"
    })
}

fn closed(sid: &str) -> Value {
    serde_json::json!({
        "phase": "execute", "harness": "claude", "session_id": sid,
        "started_at": "2026-10-05T00:00:00Z",
        "ended_at": "2026-10-05T01:00:00Z"
    })
}

fn roles(names: &[&str]) -> HashSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

#[test]
fn a_promoted_lead_is_never_the_worker_at_any_fold() {
    let graph = vec![node(
        "x-1",
        "in_progress",
        serde_json::json!([open("role-s"), open("s-2")]),
    )];
    // The same role at all three admissions: a seated attributed row,
    // an unseated attributed row, and the sessionless unmeasurable name.
    let rows = vec![
        row("finch", "role-s", Some("x-1")),
        row("finch", "", Some("x-1")),
        row("finch", "", Some("x-1")),
        row("t-w", "s-2", Some("x-1")),
    ];
    let worked = join_worked(&rows, &graph, &roles(&["finch"]), &HashMap::new());
    assert_eq!(worked.get("x-1").unwrap(), &vec!["t-w".to_string()]);
}

#[test]
fn a_closed_session_frees_the_node() {
    let graph = vec![node(
        "x-1",
        "in_progress",
        serde_json::json!([closed("s-1")]),
    )];
    let rows = vec![row("t-w", "s-1", Some("x-1"))];
    let worked = join_worked(&rows, &graph, &HashSet::new(), &HashMap::new());
    assert!(worked.is_empty());
}
