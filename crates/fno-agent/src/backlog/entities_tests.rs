use crate::backlog::model::Node;
use rusqlite::Connection;
use tempfile::TempDir;

fn store() -> (TempDir, Connection) {
    let dir = TempDir::new().unwrap();
    let graph = dir.path().join("graph.json");
    std::fs::write(&graph, b"{\"entries\": []}").unwrap();
    let connection = crate::backlog::open(&graph).unwrap();
    (dir, connection)
}

fn base(extra: serde_json::Value) -> serde_json::Value {
    let mut node = serde_json::json!({
        "id": "x-a", "slug": "a", "title": "A", "type": "feature",
        "status": "ready", "priority": "p2", "domain": "code",
        "created_at": "2026-09-11T00:00:00+00:00",
    });
    for (key, value) in extra.as_object().unwrap() {
        node[key] = value.clone();
    }
    node
}

#[test]
fn an_empty_harness_is_refused_by_name() {
    let (_dir, connection) = store();
    let node = Node::from_json(&base(serde_json::json!({"sessions": [
        {"phase": "do", "harness": "", "session_id": "abc"}
    ]})))
    .unwrap();
    let error = crate::backlog::save_aggregate(&connection, &node).unwrap_err();
    assert!(
        error.to_string().contains("harnesses_id_nonempty"),
        "{error}"
    );
}
