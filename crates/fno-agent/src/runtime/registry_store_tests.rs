use serde_json::json;

#[test]
fn import_drops_removed_rows_and_a_stale_file_is_fenced_off() {
    let temp = tempfile::tempdir().unwrap();
    let agents = temp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    let path = agents.join("registry.json");
    let row = |name: &str, sid: &str| json!({"name": name, "harness": "claude", "claude_session_uuid": sid});
    let legacy =
        json!({"schema_version": 4, "agents": [row("kept", "s-kept"), row("ghost", "s-ghost")]});
    std::fs::write(&path, legacy.to_string()).unwrap();
    std::fs::write(
        agents.join("rm_tombstones.json"),
        json!([{"harness": "claude", "session_id": "s-ghost", "removed_at": 0}]).to_string(),
    )
    .unwrap();
    let names = |doc: serde_json::Value| -> Vec<String> {
        doc["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(names(super::read(&path).unwrap()), ["kept"]);
    assert!(path.is_dir(), "the import leaves the fence");

    // A pre-import copy written back over the fence is moved aside on the
    // next open, and no reader serves its rows.
    std::fs::remove_dir_all(&path).unwrap();
    std::fs::write(&path, legacy.to_string()).unwrap();
    assert_eq!(names(super::read(&path).unwrap()), ["kept"]);
    assert!(path.is_dir(), "the stale file is fenced off");
    let aside = std::fs::read_dir(agents.join("registry-snapshots"))
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("stray.registry.json.")
        });
    assert!(aside, "the stale file is kept, not deleted");
}

#[test]
fn a_lost_store_under_a_standing_fence_refuses_to_reimport_empty() {
    let temp = tempfile::tempdir().unwrap();
    let agents = temp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    let path = agents.join("registry.json");
    let legacy = json!({"schema_version": 4, "agents": []});
    std::fs::write(&path, legacy.to_string()).unwrap();
    super::read(&path).unwrap();
    // The store vanishes under the standing fence (the 2026-10-30 CI
    // loss shape): both doors must refuse, never mint a fresh empty
    // roster over the loss.
    let database = super::database_path(&path).unwrap();
    std::fs::remove_file(&database).unwrap();
    let err = super::read(&path).unwrap_err().to_string();
    assert!(
        err.contains("is gone while the migration fence"),
        "the refusal names the loss: {err}"
    );
    assert!(super::begin(&path).is_err(), "the write door refuses too");
    assert!(path.is_dir(), "the fence survives the refusal");

    // A store truncated to zero bytes under the completed fence is the
    // same loss: SQLite never leaves a committed store empty.
    std::fs::write(&database, b"").unwrap();
    assert!(
        super::read(&path).is_err(),
        "a zero-byte store under a completed fence refuses"
    );

    // A 0-byte store under a PENDING fence only is the crashed-first-
    // attempt resume: it must pass and publish the fence.
    let agents3 = temp.path().join("agents3");
    std::fs::create_dir_all(&agents3).unwrap();
    let path3 = agents3.join("registry.json");
    let pending3 = super::pending_fence_path(&path3);
    std::fs::create_dir(&pending3).unwrap();
    std::fs::write(
        pending3.join("migration.json"),
        serde_json::to_vec(&json!({"storage": "graph.db"})).unwrap(),
    )
    .unwrap();
    let db3 = super::database_path(&path3).unwrap();
    std::fs::create_dir_all(db3.parent().unwrap()).unwrap();
    std::fs::write(&db3, b"").unwrap();
    super::read(&path3).unwrap();
    assert!(path3.is_dir(), "the resume publishes the fence");

    // A fresh install next door still imports: no fence, no store.
    let agents2 = temp.path().join("agents2");
    std::fs::create_dir_all(&agents2).unwrap();
    let path2 = agents2.join("registry.json");
    super::read(&path2).unwrap();
    assert!(path2.is_dir(), "a fresh install gets its fence");
}

#[test]
fn a_cached_read_follows_the_revision_across_writes() {
    let temp = tempfile::tempdir().unwrap();
    let agents = temp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    let path = agents.join("registry.json");
    let names = |doc: serde_json::Value| -> Vec<String> {
        doc["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect()
    };
    let doc = |name: &str| json!({"schema_version": 4, "agents": [{"name": name, "harness": "claude", "claude_session_uuid": "s"}]});
    super::replace_document(&path, doc("first"));
    assert_eq!(names(super::read(&path).unwrap()), ["first"]);
    assert_eq!(names(super::read(&path).unwrap()), ["first"]);
    super::replace_document(&path, doc("second"));
    assert_eq!(names(super::read(&path).unwrap()), ["second"]);
}
