use super::*;

fn make_store(path: &Path, rows: i64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("CREATE TABLE t (n INTEGER); CREATE TABLE u (n INTEGER);")
        .unwrap();
    for n in 0..rows {
        conn.execute("INSERT INTO t VALUES (?1)", [n]).unwrap();
    }
}

#[test]
fn save_then_restore_round_trips_and_keeps_the_old_store() {
    let src = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let bundle = tempfile::tempdir().unwrap();
    make_store(&src.path().join("db/graph.db"), 7);
    make_store(&src.path().join("spaces/x/events.db"), 3);
    // Not stores: wrong magic, empty file, skipped dir.
    std::fs::write(src.path().join("db/notes.db"), "plain text").unwrap();
    std::fs::write(src.path().join("graph.db"), "").unwrap();
    make_store(&src.path().join("cargo-build/cache.db"), 1);
    make_store(&src.path().join("cache/cargo-build/cache.db"), 1);

    let out = bundle.path().join("b");
    let manifest = snapshot(src.path(), &out, 4).unwrap();
    let rels: Vec<_> = manifest.stores.iter().map(|s| s.rel.as_str()).collect();
    assert_eq!(rels, ["db/graph.db", "spaces/x/events.db"]);
    assert_eq!(manifest.stores[0].rows(), 7);

    // The target root must match the bundle's, so rewrite the manifest
    // to name the tempdir the restore runs against.
    let mut m: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join(MANIFEST)).unwrap()).unwrap();
    m["state_root"] = dst.path().to_string_lossy().to_string().into();
    std::fs::write(out.join(MANIFEST), m.to_string()).unwrap();

    make_store(&dst.path().join("db/graph.db"), 99);
    let done = restore_stores(dst.path(), &out).unwrap();
    assert_eq!(
        done,
        [
            ("db/graph.db".to_string(), 7),
            ("spaces/x/events.db".to_string(), 3)
        ]
    );
    let restored = Connection::open(dst.path().join("db/graph.db")).unwrap();
    assert_eq!(table_counts(&restored).unwrap()["t"], 7);
    let aside = std::fs::read_dir(dst.path().join("db"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".pre-cutover-"))
        .count();
    assert_eq!(aside, 1, "the replaced store is moved aside, never deleted");
}

#[test]
fn restore_refuses_a_foreign_state_root_and_a_tampered_backup() {
    let src = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let bundle = tempfile::tempdir().unwrap();
    make_store(&src.path().join("db/graph.db"), 5);
    let out = bundle.path().join("b");
    snapshot(src.path(), &out, 1).unwrap();

    let err = restore_stores(dst.path(), &out).unwrap_err();
    assert!(err.contains("absolute paths"), "{err}");

    let mut m: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join(MANIFEST)).unwrap()).unwrap();
    m["state_root"] = dst.path().to_string_lossy().to_string().into();
    std::fs::write(out.join(MANIFEST), m.to_string()).unwrap();
    let good = m.to_string();
    m["stores"][0]["rel"] = "../evil.db".into();
    std::fs::write(out.join(MANIFEST), m.to_string()).unwrap();
    let err = restore_stores(dst.path(), &out).unwrap_err();
    assert!(err.contains("escapes"), "{err}");
    std::fs::write(out.join(MANIFEST), good).unwrap();
    let backup = Connection::open(out.join("stores/db/graph.db")).unwrap();
    backup.execute("DELETE FROM t", []).unwrap();
    drop(backup);
    let err = restore_stores(dst.path(), &out).unwrap_err();
    assert!(err.contains("no longer matches"), "{err}");
    assert!(
        !dst.path().join("db/graph.db").exists(),
        "nothing installed on refusal"
    );
}
