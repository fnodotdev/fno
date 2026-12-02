use super::*;
use tempfile::TempDir;

/// A seeded schema-3 store. The SQL lives outside src/ so the
/// table-ownership scan never reads its raw writes.
const V3_FIXTURE: &str = include_str!("../../tests/fixtures/graph_db_schema_v3.sql");

fn v3_store() -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let graph = dir.path().join("graph.json");
    std::fs::write(&graph, b"{\"entries\": []}").unwrap();
    // The layout resolver answers the new spelling for a fresh root;
    // this seeder opens the resolved path directly, so the db/ folder
    // must exist before the connection.
    std::fs::create_dir_all(dir.path().join("db")).unwrap();
    let connection = Connection::open(super::super::database_path(&graph)).unwrap();
    connection.execute_batch(V3_FIXTURE).unwrap();
    drop(connection);
    (dir, graph)
}

fn rows(connection: &Connection, sql: &str) -> Vec<String> {
    let mut statement = connection.prepare(sql).unwrap();
    let found = statement.query_map([], |row| row.get(0)).unwrap();
    found.collect::<Result<Vec<String>, _>>().unwrap()
}

fn tables(connection: &Connection) -> Vec<String> {
    rows(
        connection,
        "SELECT name FROM sqlite_master WHERE type = 'table'
             AND name NOT LIKE 'sqlite_%' AND name NOT LIKE 'nodes_fts%' ORDER BY name",
    )
}

#[test]
fn a_schema_3_store_migrates_to_4_with_its_wire_json_kept() {
    // The claim projection rides every read, so pin an empty claims root:
    // the served word must not depend on the operator's live claims.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let claims_root = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", claims_root.path());
    let (dir, graph) = v3_store();
    let connection = crate::backlog::open(&graph).unwrap();
    assert_eq!(
        crate::backlog::meta(&connection, "schema_version").unwrap(),
        Some("4".into())
    );
    let violations = foreign_key_violations(&connection).unwrap();
    assert!(violations.is_empty(), "{violations:?}");
    for table in tables(&connection) {
        let columns = rows(
            &connection,
            &format!("SELECT name FROM pragma_table_info('{table}')"),
        );
        for stamp in ["created_at", "updated_at"] {
            assert!(
                columns.contains(&stamp.to_string()),
                "{table} has no {stamp}"
            );
        }
    }
    let snapshots: Vec<_> = std::fs::read_dir(dir.path().join("backups"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("graph-pre-v4.db.")
        })
        .collect();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(
        rows(
            &connection,
            "SELECT finding_id || ' ' || (resolved_at IS NOT NULL) || ' '
                        || (SELECT harness_id FROM agent_sessions WHERE id = 's-9')
                 FROM findings"
        ),
        vec!["f-1 1 annotate-import"],
        "a finding migrates with its entities, and a bad resolved stamp stays resolved"
    );
    let entries = crate::backlog::export_rows(&connection).unwrap();
    let a = entries.iter().find(|row| row["id"] == "x-a").unwrap();
    // The renamed and folded keys: the quoted `at` became started_at,
    // the encounter's ts is created_at, and the lock stays locked_at.
    assert_eq!(a["sessions"][0]["started_at"], "2026-07-19T16:43:13Z");
    assert!(a["sessions"][0].get("at").is_none());
    assert_eq!(
        a["encounters"][0]["created_at"],
        "2026-09-11T03:00:00+00:00"
    );
    assert!(a["encounters"][0].get("ts").is_none());
    // The retired mirror's stamps stay in storage (the fold minted the
    // claude-shaped session id and stamped the node's session_id), while
    // the served word projects the holder store: no live claim projects
    // no holder and no lock stamp.
    assert_eq!(
        rows(&connection, "SELECT session_id FROM nodes WHERE id = 'x-a'"),
        vec!["20260911T051456Z-cl67883-05ec5f".to_string()]
    );
    assert_eq!(a["locked_at"], serde_json::Value::Null);
    assert_eq!(a["blocked_by"], serde_json::json!(["x-9999"]));
    assert_eq!(a["request_origin"], "operator_request");
    assert_eq!(a["origin_evidence"], "said so");
    assert_eq!(
        a["cost_sessions"],
        serde_json::json!([
            {"session_id": "s-1", "cost_usd": 1.5, "timestamp": "2026-09-11T01:00:00+00:00"},
            {"session_id": "s-2", "cost_usd": 0.5}
        ])
    );
    assert_eq!(a["session_id"], serde_json::Value::Null);
    let b = entries.iter().find(|row| row["id"] == "x-b").unwrap();
    assert_eq!(
        b["progress_notes"][1],
        serde_json::json!({"ts": "T1", "text": "odd stamp"}),
        "a note stamp that is not UTC migrates into extras"
    );
    assert_eq!(
        b["cost_sessions"][0]["timestamp"], "2026-08-21T13:10:35.335800",
        "a naive cost timestamp stays in extras"
    );
    assert_eq!(
        rows(&connection, "SELECT node_id FROM node_costs ORDER BY seq"),
        vec!["x-a", "x-a"]
    );
    assert_eq!(
        rows(&connection, "SELECT node_id FROM node_decisions"),
        vec!["x-a"]
    );
    assert_eq!(
        rows(
            &connection,
            "SELECT related_node_id FROM relations_unresolved"
        ),
        vec!["x-a"]
    );
    assert_eq!(
        rows(
            &connection,
            "SELECT id FROM agent_sessions WHERE harness_id IS NULL ORDER BY id"
        ),
        vec![
            "20260911T051456Z-cl67883-05ec5f".to_string(),
            "s-3".into(),
            "s-8".into()
        ]
    );
    let report: serde_json::Value = serde_json::from_str(
        &crate::backlog::meta(&connection, "schema_v4_report")
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(report["quoted_at_fixed"], 1);
    assert_eq!(report["relations_parked"], 1);
    assert_eq!(report["relations_dropped"], 1);
    assert_eq!(report["cost_nodes_promoted"], 1);
    assert_eq!(report["cost_nodes_kept_in_extras"], 1);
    assert_eq!(
        crate::backlog::search::search(&crate::backlog::api::Store::new(&graph), "Alpha", None)
            .unwrap()
            .first()
            .map(String::as_str),
        Some("x-a"),
        "the fts index was rebuilt over the new rowids"
    );
}

#[test]
fn a_bad_timestamp_is_refused_by_its_constraint_name() {
    let (_dir, graph) = v3_store();
    let connection = crate::backlog::open(&graph).unwrap();
    let mut node = crate::backlog::nodes::load(&connection, "x-b")
        .unwrap()
        .unwrap();
    node.completed_at = Some("yesterday".into());
    let before = crate::backlog::export_rows(&connection).unwrap();
    let error = crate::backlog::save_aggregate(&connection, &node).unwrap_err();
    assert!(
        error.to_string().contains("nodes_completed_at_iso"),
        "{error}"
    );
    assert_eq!(crate::backlog::export_rows(&connection).unwrap(), before);
}
