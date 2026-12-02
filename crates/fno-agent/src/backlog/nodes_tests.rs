use super::*;
use tempfile::TempDir;

fn store() -> (TempDir, Connection) {
    let dir = TempDir::new().unwrap();
    let graph = dir.path().join("graph.json");
    std::fs::write(&graph, b"{\"entries\": []}").unwrap();
    let connection = crate::backlog::open(&graph).unwrap();
    (dir, connection)
}

fn node(sessions: Value) -> Node {
    Node::from_json(&serde_json::json!({
        "id": "x-a", "slug": "a", "title": "A", "type": "feature",
        "status": "ready", "priority": "p2", "domain": "code",
        "created_at": "2026-09-11T00:00:00+00:00",
        "sessions": sessions,
        "blocked_by": ["x-a"],
    }))
    .unwrap()
}

fn two_sessions() -> Value {
    serde_json::json!([
        {"phase": "do", "harness": "claude", "session_id": "s-1"},
        {"phase": "review", "harness": "codex", "session_id": "s-2"},
    ])
}

fn column(connection: &Connection, sql: &str) -> Vec<i64> {
    let mut statement = connection.prepare(sql).unwrap();
    let rows = statement.query_map([], |row| row.get(0)).unwrap();
    rows.collect::<Result<Vec<i64>, _>>().unwrap()
}

#[test]
fn a_resave_keeps_node_owned_rows_and_their_rowids() {
    let (_dir, connection) = store();
    crate::backlog::save_aggregate(&connection, &node(two_sessions())).unwrap();
    crate::backlog::decisions::record(
        &connection,
        &serde_json::json!({
            "ts": "2026-09-16T00:00:01Z",
            "type": "operator_decision",
            "data": {"decision_id": "d-one", "decision": "keep", "subject": "x-a"},
        }),
    )
    .unwrap();
    let sessions_before = column(
        &connection,
        "SELECT rowid FROM sessions WHERE node_id = 'x-a' ORDER BY seq",
    );
    crate::backlog::save_aggregate(&connection, &node(two_sessions())).unwrap();
    assert_eq!(
        column(
            &connection,
            "SELECT COUNT(*) FROM node_decisions WHERE node_id = 'x-a'"
        ),
        vec![1],
        "a re-save must not cascade away the ruling join row"
    );
    assert_eq!(
        column(
            &connection,
            "SELECT rowid FROM sessions WHERE node_id = 'x-a' ORDER BY seq"
        ),
        sessions_before
    );
}
