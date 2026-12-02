#[test]
fn an_imported_registry_reads_its_rows_through_the_fence() {
    let temp = tempfile::tempdir().unwrap();
    let agents = temp.path().join("agents");
    std::fs::create_dir_all(agents.join("registry.json")).unwrap();
    let db = super::database_path(&agents.join("registry.json")).unwrap();
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let c = rusqlite::Connection::open(&db).unwrap();
    c.execute_batch(
        "CREATE TABLE registry (identity TEXT, ordinal INTEGER, payload TEXT);
             CREATE TABLE registry_meta (key TEXT, value TEXT);
             INSERT INTO registry_meta VALUES ('document','{\"schema_version\":6}');
             INSERT INTO registry VALUES ('fno:a',0,'{\"fno_id\":\"a\"}');",
    )
    .unwrap();
    drop(c);
    let text = super::registry_text(&agents.join("registry.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["agents"][0]["fno_id"], "a");
    assert_eq!(doc["schema_version"], 6);
}

#[test]
fn a_stale_file_beside_an_imported_table_is_never_read() {
    let temp = tempfile::tempdir().unwrap();
    let agents = temp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    let path = agents.join("registry.json");
    std::fs::write(&path, r#"{"agents":[{"name":"ghost"}]}"#).unwrap();
    assert!(
        !super::table_owns(&path),
        "no store yet: the file is the registry"
    );
    let db = super::database_path(&path).unwrap();
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let c = rusqlite::Connection::open(&db).unwrap();
    c.execute_batch(
        "CREATE TABLE registry (identity TEXT, ordinal INTEGER, payload TEXT);
             CREATE TABLE registry_meta (key TEXT, value TEXT);
             INSERT INTO registry_meta VALUES ('document','{}');",
    )
    .unwrap();
    assert!(
        !super::table_owns(&path),
        "a table with no import marker owns nothing"
    );
    c.execute_batch("INSERT INTO registry_meta VALUES ('imported','1');")
        .unwrap();
    drop(c);
    assert!(super::table_owns(&path));
    assert_eq!(super::revision(&path), None, "no revision row is unknown");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("INSERT INTO registry_meta VALUES ('revision','7');")
        .unwrap();
    assert_eq!(super::revision(&path), Some(7));
    let text = super::registry_text(&path).unwrap();
    assert!(!text.contains("ghost"), "{text}");
    std::fs::remove_file(&path).unwrap();
    assert!(
        super::registry_text(&path).is_ok(),
        "a missing path still reads the table"
    );
}
