use super::*;
use crate::backlog::api::Node;
use crate::backlog::{
    comments, costs, encounters, entities, findings, nodes, pull_requests, relations, sessions,
};
use serde_json::json;

fn db() -> Connection {
    // The schema subset nodes::save/load touches (the nodes row plus
    // the child aggregates their helpers read and clear). nodes_fts is
    // deliberately absent: tests that need it call ensure_table
    // themselves, so the backfill test seeds into an indexless db.
    let connection = Connection::open_in_memory().unwrap();
    nodes::ensure_table(&connection).unwrap();
    for ensure in [
        entities::ensure_table,
        costs::ensure_table,
        sessions::ensure_table,
        comments::ensure_table,
        encounters::ensure_table,
        pull_requests::ensure_table,
        relations::ensure_table,
        findings::ensure_table,
    ] {
        ensure(&connection).unwrap();
    }
    connection
}

fn seed(connection: &Connection, id: &str, title: &str, description: &str) {
    // Test rows are composed through the owning module's API; no raw
    // nodes SQL may live in this file (table_ownership scanner).
    let node = Node::from_json(&json!({
        "id": id, "slug": id, "title": title, "type": "feature",
        "status": "ready", "priority": "p2", "domain": "code",
        "description": description,
        "created_at": "2026-09-11T00:00:00+00:00"
    }))
    .unwrap();
    nodes::save(connection, &node).unwrap();
}

#[test]
fn fts_triggers_keep_the_index_in_step() {
    let connection = db();
    ensure_table(&connection).unwrap();
    seed(&connection, "x-a", "Resume handler", "checkpoint resume");
    assert_eq!(
        query_nodes(&connection, "resume", None).unwrap(),
        vec!["x-a"]
    );
    let mut node = nodes::load(&connection, "x-a").unwrap().unwrap();
    node.title = "Dispatch loop".into();
    node.description = Some("spawn workers".into());
    nodes::save(&connection, &node).unwrap();
    assert!(query_nodes(&connection, "resume", None).unwrap().is_empty());
    assert_eq!(
        query_nodes(&connection, "dispatch", None).unwrap(),
        vec!["x-a"]
    );
    nodes::delete(&connection, "x-a").unwrap();
    assert!(query_nodes(&connection, "dispatch", None)
        .unwrap()
        .is_empty());
}
