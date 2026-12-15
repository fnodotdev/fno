use super::*;

#[test]
fn migration_preserves_authority_and_history_refuses_conflicts_and_is_once_only() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("registry.json");
    std::fs::write(&path, r#"{"schema_version":39,"agents":[{"name":"stable-row","crown_level":2,"crown_scope":"epic-alpha","crown_grantor":"human"}]}"#).unwrap();
    let events = tmp.path().join("events.jsonl");
    std::fs::write(
        &events,
        "{\"type\":\"reign_checkin\",\"data\":{\"heir_name\":\"Avery\"}}\n",
    )
    .unwrap();
    run_at(tmp.path()).unwrap();
    let migrated = std::fs::read_to_string(&path).unwrap();
    let value: Value = serde_json::from_str(&migrated).unwrap();
    assert_eq!(value["agents"][0]["role_scope"], "epic-alpha");
    assert_eq!(value["agents"][0]["role_level"], 2);
    assert_eq!(value["agents"][0]["role_grantor"], "human");
    assert_eq!(value["agents"][0]["name"], "stable-row");
    assert_eq!(value["schema_version"], 40);
    assert!(!migrated.contains("crown"));
    assert!(std::fs::read_to_string(events)
        .unwrap()
        .contains("lead_checkin"));
    run_at(tmp.path()).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), migrated);
    let mut history = serde_json::json!({"data":{"registry":{"schema_version":39,"agents":[{"crown_scope":"epic-alpha"}]}}});
    migrate_value(&mut history, "").unwrap();
    assert_eq!(history["data"]["registry"]["schema_version"], 39);
    assert_eq!(
        history["data"]["registry"]["agents"][0]["role_scope"],
        "epic-alpha"
    );
    let mut conflict = serde_json::json!({"crown_scope":"old","role_scope":"new"});
    assert!(migrate_value(&mut conflict, "").is_err());
    assert_eq!(retired_verb("king"), Some("fno agent hq <action>"));
    assert_eq!(retired_verb("lead"), None);
    let mut node = serde_json::json!({"source_crown":"L1 project", "title":"preserved"});
    assert!(migrate_node_provenance(&mut node).unwrap());
    assert_eq!(node["source_team"], "L1 project");
    assert_eq!(node["title"], "preserved");
    assert!(!migrate_node_provenance(&mut node).unwrap());
    let mut db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE events_meta(key TEXT PRIMARY KEY, value TEXT); CREATE TABLE events(seq INTEGER PRIMARY KEY, event_id TEXT, type TEXT, line TEXT, row_hash BLOB UNIQUE);").unwrap();
    db.execute(
        "INSERT INTO events VALUES(1, 'stable-id', 'reign_checkin', ?1, x'01')",
        [r#"{"type":"reign_checkin","data":{"heir_name":"Avery"}}"#],
    )
    .unwrap();
    db.execute(
        "INSERT INTO events VALUES(2, 'second-id', 'lead_checkin', ?1, x'02')",
        [r#"{"type":"lead_checkin","data":{"successor_name":"Avery"}}"#],
    )
    .unwrap();
    upgrade_event_store(&mut db).unwrap();
    upgrade_event_store(&mut db).unwrap();
    let row: (String, String, String) = db
        .query_row(
            "SELECT event_id, type, line FROM events WHERE seq = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(row.0, "stable-id");
    assert_eq!(
        db.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        db.query_row("SELECT event_id FROM events WHERE seq = 2", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "second-id"
    );
    assert_eq!(row.1, "lead_checkin");
    assert!(row.2.contains("successor_name"));
    assert!(!row.2.contains("heir_name"));
}

#[test]
fn a_legacy_role_dir_folds_into_the_live_one_and_keeps_both_copies() {
    let tmp = tempfile::tempdir().unwrap();
    let space = tmp.path().join("spaces").join("repo");
    let (kings, leads) = (space.join("kings"), space.join("leads"));
    std::fs::create_dir_all(&kings).unwrap();
    std::fs::create_dir_all(&leads).unwrap();
    std::fs::write(kings.join("fno.md"), "scope: fno\nshape: court\n").unwrap();
    std::fs::write(kings.join("ops.md"), "scope: ops\n").unwrap();
    std::fs::write(leads.join("fno.md"), "scope: fno\nshape: team\n").unwrap();
    run_at(tmp.path()).unwrap();
    assert!(!kings.exists());
    assert_eq!(
        std::fs::read_to_string(leads.join("fno.md")).unwrap(),
        "scope: fno\nshape: team\n"
    );
    assert!(std::fs::read_to_string(leads.join("fno.md.superseded"))
        .unwrap()
        .contains("court"));
    assert_eq!(
        std::fs::read_to_string(leads.join("ops.md")).unwrap(),
        "scope: ops\n"
    );

    let state = tmp.path().join("linked");
    let moved = tmp.path().join("moved-spaces");
    std::fs::create_dir_all(moved.join("repo").join("kings")).unwrap();
    std::fs::create_dir_all(state.join("migrations")).unwrap();
    std::fs::write(state.join("migrations/role-vocabulary-v1.done"), "1\n").unwrap();
    std::os::unix::fs::symlink(&moved, state.join("spaces")).unwrap();
    run_at(&state).unwrap();
    assert!(moved.join("repo").join("leads").is_dir());
    assert!(!moved.join("repo").join("kings").exists());
}

#[test]
fn folded_markers_alone_end_the_run_before_it_takes_the_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("install/migrations");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("role-vocabulary-v2.done"), "1\n").unwrap();
    std::fs::write(dir.join("role-registry-table-v1.done"), "1\n").unwrap();
    run_at(tmp.path()).unwrap();
    assert!(!dir.join("role-vocabulary-v2.lock").exists());
    assert!(!tmp.path().join("migrations").exists());
}

#[test]
fn a_retired_flag_driver_or_config_root_reads_as_its_current_spelling() {
    assert_eq!(current_spelling("--to-king").as_deref(), Some("--to-lead"));
    assert_eq!(current_spelling("king").as_deref(), Some("lead"));
    assert_eq!(
        current_spelling("king.enabled").as_deref(),
        Some("lead.enabled")
    );
    assert_eq!(current_spelling("--to-lead"), None);
    assert_eq!(current_spelling("target"), None);
}
