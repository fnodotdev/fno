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

/// A save under home `a` restores under home `b` (the iMac bb16 -> m5max
/// jnchoi move): rows, slug dirs and store paths remap, counts verify.
#[test]
fn save_under_one_home_restores_under_another_and_keeps_the_old_store() {
    let base = tempfile::tempdir().unwrap();
    let bundle = tempfile::tempdir().unwrap();
    let (a, b) = (base.path().join("bb16"), base.path().join("jnchoi"));
    let (src, dst) = (a.join(".fno"), b.join(".fno"));
    let (a_slug, b_slug) = (crate::paths::space_slug(&a), crate::paths::space_slug(&b));
    let a_str = a.to_string_lossy().into_owned();
    let b_str = b.to_string_lossy().into_owned();

    make_store(&src.join("db/graph.db"), 7);
    let graph = Connection::open(src.join("db/graph.db")).unwrap();
    graph
        .execute_batch(
            "CREATE TABLE p (path TEXT);
             CREATE VIRTUAL TABLE p_fts USING fts5(path, content='p', content_rowid='rowid');
             CREATE TRIGGER p_au AFTER UPDATE ON p BEGIN INSERT INTO u VALUES (1); END;",
        )
        .unwrap();
    for path in [
        format!("{a_str}/code/x"),
        format!("{a_str}x/no"),
        format!("{a_str}/.fno/spaces/{a_slug}-code-x"),
        format!("state lives in {a_str}."),
        format!("{a_str}.bak"),
    ] {
        graph.execute("INSERT INTO p VALUES (?1)", [path]).unwrap();
    }
    graph
        .execute("INSERT INTO p_fts(p_fts) VALUES('rebuild')", [])
        .unwrap();
    drop(graph);
    make_store(&src.join(format!("spaces/{a_slug}-code-x/events.db")), 3);
    // Not stores: wrong magic, empty file, skipped dir.
    std::fs::write(src.join("db/notes.db"), "plain text").unwrap();
    std::fs::write(src.join("graph.db"), "").unwrap();
    make_store(&src.join("cargo-build/cache.db"), 1);
    make_store(&src.join("cache/cargo-build/cache.db"), 1);

    let out = bundle.path().join("b");
    let manifest = snapshot(&src, &out, 4, &a).unwrap();
    let rels: Vec<_> = manifest.stores.iter().map(|s| s.rel.as_str()).collect();
    assert_eq!(
        rels,
        [
            "db/graph.db".to_string(),
            format!("spaces/{a_slug}-code-x/events.db")
        ]
    );
    assert_eq!(manifest.stores.first().unwrap().tables.get("t"), Some(&7));

    // The rsync: plain files arrive under the source slug. The target
    // already holds a store of its own.
    let claim = format!("spaces/{a_slug}-code-x/claims/c.json");
    std::fs::create_dir_all(dst.join(&claim).parent().unwrap()).unwrap();
    std::fs::write(dst.join(&claim), "{}").unwrap();
    make_store(&dst.join("db/graph.db"), 99);
    std::fs::remove_dir_all(&src).unwrap();

    let err = restore_stores(&dst, &out, &b).unwrap_err();
    assert!(
        err.contains("does not resolve") && err.contains("ln -s"),
        "{err}"
    );
    std::fs::remove_dir_all(&a).unwrap();
    std::os::unix::fs::symlink(&b, &a).unwrap();

    let done = restore_stores(&dst, &out, &b).unwrap();
    assert_eq!(
        done.stores,
        [
            (
                "db/graph.db".to_string(),
                manifest.stores.first().unwrap().rows()
            ),
            (format!("spaces/{b_slug}-code-x/events.db"), 3)
        ]
    );
    let restored = Connection::open(dst.join("db/graph.db")).unwrap();
    let paths: Vec<String> = restored
        .prepare("SELECT path FROM p ORDER BY rowid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        paths,
        [
            format!("{b_str}/code/x"),
            format!("{a_str}x/no"),
            format!("{b_str}/.fno/spaces/{b_slug}-code-x"),
            format!("state lives in {b_str}."),
            format!("{a_str}.bak"),
        ]
    );
    let hits: i64 = restored
        .query_row(
            "SELECT count(*) FROM p_fts WHERE p_fts MATCH 'jnchoi'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hits, 3, "the fts index is rebuilt from the rewritten rows");
    assert_eq!(
        table_counts(&restored).unwrap().get("u"),
        Some(&0),
        "no trigger fired"
    );
    assert!(dst
        .join(format!("spaces/{b_slug}-code-x/claims/c.json"))
        .exists());
    assert!(!dst.join(&claim).exists());
    let aside = std::fs::read_dir(dst.join("db"))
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
    let home = Path::new("/nonexistent-cutover-home");
    make_store(&src.path().join("db/graph.db"), 5);
    let out = bundle.path().join("b");
    snapshot(src.path(), &out, 1, home).unwrap();

    let err = restore_stores(dst.path(), &out, home).unwrap_err();
    assert!(err.contains("absolute paths"), "{err}");

    let mut m: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join(MANIFEST)).unwrap()).unwrap();
    m["state_root"] = dst.path().to_string_lossy().to_string().into();
    std::fs::write(out.join(MANIFEST), m.to_string()).unwrap();
    let good = m.to_string();
    m["stores"][0]["rel"] = "../evil.db".into();
    std::fs::write(out.join(MANIFEST), m.to_string()).unwrap();
    let err = restore_stores(dst.path(), &out, home).unwrap_err();
    assert!(err.contains("escapes"), "{err}");
    std::fs::write(out.join(MANIFEST), good).unwrap();
    let backup = Connection::open(out.join("stores/db/graph.db")).unwrap();
    backup.execute("DELETE FROM t", []).unwrap();
    drop(backup);
    let err = restore_stores(dst.path(), &out, home).unwrap_err();
    assert!(err.contains("no longer matches"), "{err}");
    assert!(
        !dst.path().join("db/graph.db").exists(),
        "nothing installed on refusal"
    );
}
