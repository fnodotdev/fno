use super::*;
use tempfile::TempDir;

fn store() -> (TempDir, Connection) {
    let dir = TempDir::new().unwrap();
    let graph = dir.path().join("graph.json");
    std::fs::write(&graph, b"{\"entries\": []}").unwrap();
    let connection = crate::backlog::open(&graph).unwrap();
    (dir, connection)
}

fn open_rows(connection: &Connection) -> i64 {
    connection
        .query_row(
            "SELECT COUNT(*) FROM edges WHERE valid_to IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn an_appended_edge_reads_back_open_and_closes() {
    let (_dir, connection) = store();
    append(
        &connection,
        &EntityRef::agent("p-1"),
        &EntityRef::agent("c-1"),
        EdgeKind::Spawn,
    )
    .unwrap();
    append(
        &connection,
        &EntityRef::agent("p-2"),
        &EntityRef::agent("c-2"),
        EdgeKind::Spawn,
    )
    .unwrap();
    let seq: i64 = connection
        .query_row("SELECT seq FROM edges WHERE src_id = 'p-1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let (kind, valid_to): (String, Option<String>) = connection
        .query_row(
            "SELECT kind, valid_to FROM edges WHERE seq = ?1",
            [seq],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(kind, "spawn");
    assert!(valid_to.is_none());
    let closed = close(
        &connection,
        &EntityRef::agent("p-1"),
        &EntityRef::agent("c-1"),
        EdgeKind::Spawn,
    )
    .unwrap();
    assert_eq!(closed, 1);
    // A re-open appends a new row; the closed one stays closed, and a
    // close touches only its own endpoints.
    let again = append(
        &connection,
        &EntityRef::agent("p-1"),
        &EntityRef::agent("c-1"),
        EdgeKind::Spawn,
    )
    .unwrap();
    assert_ne!(seq, again);
    assert_eq!(open_rows(&connection), 2);
}
