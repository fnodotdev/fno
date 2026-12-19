use super::*;
use serde_json::json;

const OLD: &str = "ab-aaaaaaaa";
const NEW: &str = "x-7777";

static ENV_LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
    std::sync::LazyLock::new(crate::claims::test_env_lock);

fn seed(graph: &Path, rows: &[Value]) {
    graph_store::seed_rows(graph, rows).unwrap();
}

fn read(graph: &Path) -> Vec<Value> {
    graph_store::read_rows(graph).unwrap()
}

#[test]
fn reid_renames_row_satellites_and_aliases_old() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let state = tempfile::tempdir().unwrap();
    let _fno_state =
        crate::claims::EnvVarGuard::set("FNO_STATE_DIR", state.path().to_str().unwrap());
    let graph = state.path().join("graph.db");
    seed(
        &graph,
        &[
            json!({
                "id": OLD, "slug": "old-one", "title": "t", "type": "bug",
                "status": "idea", "priority": "p2",
                "sessions": [{"phase": "blueprint", "harness": "claude", "session_id": "s1"}]
            }),
            json!({"id": "ab-bbbbbbbb", "slug": "kid", "title": "kid", "type": "bug",
                       "status": "idea", "priority": "p2", "parent": OLD}),
        ],
    );
    // One edge endpoint naming the old id, written through the edge
    // aggregate on the connection open() returns: node endpoints read
    // 'node', and open() resolves the SQLite file the way every other
    // reader does (the raw path is only the anchor).
    let conn = crate::backlog::open(&graph).unwrap();
    crate::backlog::edges::append(
        &conn,
        &crate::backlog::edges::EntityRef::node(OLD),
        &crate::backlog::edges::EntityRef::node("ab-bbbbbbbb"),
        crate::backlog::edges::EdgeKind::Backlog,
    )
    .unwrap();
    // A decision naming the old id as its subject: the join row and the
    // data-JSON subject both move with the rename.
    crate::backlog::decisions::record(
        &conn,
        &json!({
            "type": "operator_decision",
            "source": "test",
            "data": {
                "decision_id": "d-reid0001",
                "decision": "the subject text follows the rename",
                "subject": OLD
            }
        }),
    )
    .unwrap();
    // The join lands at record time; this splits an attach failure from
    // a rename that loses the row.
    let pre = crate::backlog::decisions::node_decisions(&conn, OLD).unwrap();
    assert_eq!(pre.len(), 1, "the join lands at record time");
    drop(conn);

    let code = reid_write(&graph, OLD, NEW);
    assert_eq!(code, 0, "reid_write refused: see stderr");

    let rows = read(&graph);
    let row = rows
        .iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(NEW))
        .expect("renamed row present");
    let aliases: Vec<&str> = row
        .get("aliases")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    assert_eq!(aliases, vec![OLD], "old id kept as the alias");
    assert!(
        !rows
            .iter()
            .any(|e| e.get("id").and_then(Value::as_str) == Some(OLD)),
        "no row keeps the old id"
    );
    let kid = rows
        .iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some("ab-bbbbbbbb"))
        .unwrap();
    assert_eq!(
        kid.get("parent").and_then(Value::as_str),
        Some(NEW),
        "sibling parent pointer rewritten"
    );
    // Sessions survive the fold under the new key.
    let sessions = row
        .get("sessions")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    assert_eq!(sessions, 1, "session rows ride the rename");
    // The edge endpoint moved with the row.
    let conn = crate::backlog::open(&graph).unwrap();
    let stale_edges: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges WHERE src_id=?1 OR dst_id=?1",
            rusqlite::params![OLD],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stale_edges, 0, "no edge endpoint names the old id");
    let moved_edges: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges WHERE src_id=?1",
            rusqlite::params![NEW],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(moved_edges, 1, "the endpoint names the new id");
    // The decision join and its data-JSON subject moved too.
    let (decision_rows, damaged) = crate::backlog::decisions::read_rows(&conn).unwrap();
    assert_eq!(damaged, 0);
    assert_eq!(
        decision_rows[0]["subject"].as_str(),
        Some(NEW),
        "the data-JSON subject follows the rename"
    );
    let joins = crate::backlog::decisions::node_decisions(&conn, NEW).unwrap();
    assert_eq!(joins.len(), 1, "the join row rides the rename");
}

#[test]
fn reid_refuses_collision_and_leaves_the_store_unchanged() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let state = tempfile::tempdir().unwrap();
    let _fno_state =
        crate::claims::EnvVarGuard::set("FNO_STATE_DIR", state.path().to_str().unwrap());
    let graph = state.path().join("graph.db");
    seed(
        &graph,
        &[
            json!({"id": OLD, "title": "t", "type": "bug", "status": "idea", "priority": "p2"}),
            json!({"id": NEW, "title": "taken", "type": "bug", "status": "idea", "priority": "p2"}),
        ],
    );
    let before = read(&graph);
    let code = reid_write(&graph, OLD, NEW);
    assert_eq!(code, 2, "collision refuses with exit 2");
    let after = read(&graph);
    assert_eq!(
        graph_store::serialize_entries(&before),
        graph_store::serialize_entries(&after),
        "the store is unchanged"
    );
}
