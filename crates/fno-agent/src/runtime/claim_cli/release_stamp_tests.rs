use super::*;
use crate::claims::SCHEMA_VERSION;

fn fill_claim() -> crate::claims::ClaimRecord {
    crate::claims::ClaimRecord {
        schema_version: SCHEMA_VERSION,
        key: "node:rel-fill".into(),
        holder: "target-session:sess-r".into(),
        acquired_at: 1_760_000_000_000,
        pid: None,
        host: "test-host".into(),
        pid_unavailable: false,
        expires_at: None,
        reason: None,
        harness: Some("claude".into()),
        session_id: Some("sess-r".into()),
        pid_provenance: None,
        machine_id: None,
        metadata: serde_json::Map::new(),
    }
}

fn isolate_graph() -> (tempfile::TempDir, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db/graph.db");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let backup = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", root.path());
    (root, backup.unwrap_or_default().into())
}

fn restore_graph(root: tempfile::TempDir, backup: std::path::PathBuf) {
    match backup.as_os_str().is_empty() {
        true => std::env::remove_var("FNO_STATE_DIR"),
        false => std::env::set_var("FNO_STATE_DIR", backup),
    }
    let _ = std::fs::remove_dir_all(root);
}

fn seed_node(db: &std::path::Path, sessions: Value) {
    crate::graph_store::seed_rows(
        db,
        &[serde_json::json!({
            "id": "rel-fill",
            "title": "release stamp fixture",
            "status": "ready",
            "project": "fno",
            "slug": "release-stamp-fixture",
            "sessions": sessions,
        })],
    )
    .unwrap();
}

fn read_sessions(db: &std::path::Path) -> Vec<Value> {
    crate::graph_store::read_rows_strict(db)
        .unwrap()
        .into_iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some("rel-fill"))
        .map(|e| {
            e.get("sessions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

/// The release stamp closes the row acquire opened: `ended_at` lands on
/// the matched row, no second row appears.
#[test]
fn release_stamp_fills_the_open_row_acquire_opened() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (root, backup) = isolate_graph();
    let db = root.path().join("db/graph.db");
    seed_node(
        &db,
        serde_json::json!([
            {"session_id": "sess-r", "phase": "execute", "harness": "claude",
             "started_at": "2026-10-25T00:00:00Z"},
        ]),
    );
    stamp_do_on_release("node:rel-fill", &fill_claim(), "target-session:sess-r");
    let rows = read_sessions(&db);
    assert_eq!(rows.len(), 1, "the fill must not add a row: {rows:?}");
    assert!(
        rows[0].get("ended_at").and_then(Value::as_str).is_some(),
        "the fill must close the row: {rows:?}"
    );
    restore_graph(root, backup);
}
