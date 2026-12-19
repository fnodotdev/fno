use super::*;

/// Every table on the primary lands in a new file that opens as a local
/// claims store, virtual tables included, and a second export refuses
/// to overwrite it.
#[test]
fn store_export_copies_the_primary_into_a_store_that_opens_locally() {
    let root = tempfile::tempdir().unwrap();
    let dir = crate::claims::claims_dir_for(Some(root.path())).unwrap();
    let primary = crate::store_remote::test_primary::start();
    crate::claim_store::route_to_primary(Some((primary.remote.clone(), dir.clone())));
    let opts = crate::claims::AcquireOpts {
        root: Some(root.path().to_path_buf()),
        pid: Some(std::process::id()),
        ttl_ms: Some(60_000),
        ..Default::default()
    };
    let outcome = crate::claims::acquire("node:kept", "a", opts);
    assert!(
        matches!(outcome, crate::claims::AcquireOutcome::Acquired(_)),
        "{outcome:?}"
    );
    crate::claim_store::route_to_primary(None);
    primary
            .db
            .lock()
            .unwrap()
            .execute_batch("CREATE VIRTUAL TABLE notes USING fts5(body); INSERT INTO notes VALUES ('hello primary');")
            .unwrap();

    let out = crate::claim_store::database_path_from_directory(&dir).unwrap();
    std::fs::create_dir_all(out.parent().unwrap()).unwrap();
    let receipt = export(&primary.remote, &out).unwrap();
    assert_eq!(receipt["rows"]["claims"], 1, "{receipt}");
    assert!(export(&primary.remote, &out)
        .unwrap_err()
        .contains("exists"));
    let body: String = crate::store_conn::open_read(&out)
        .unwrap()
        .query_row(
            "SELECT body FROM notes WHERE notes MATCH 'primary'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(body, "hello primary");
    let kept = crate::claim_store::read("node:kept", Some(root.path()))
        .unwrap()
        .unwrap();
    assert_eq!(kept.holder, "a");
}

/// A child table sorting before its foreign-key parent still exports:
/// the load runs with enforcement off, the sqlite3 restore prescription,
/// because the bundled SQLite builds with foreign keys on by default.
#[test]
fn store_export_copies_children_before_their_foreign_key_parents() {
    let root = tempfile::tempdir().unwrap();
    let primary = crate::store_remote::test_primary::start();
    primary
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TABLE a_child (parent TEXT REFERENCES a_parent(id));
                 CREATE TABLE a_parent (id TEXT PRIMARY KEY);
                 INSERT INTO a_parent VALUES ('p1');
                 INSERT INTO a_child VALUES ('p1');",
        )
        .unwrap();
    let out = root.path().join("out.db");
    let receipt = export(&primary.remote, &out).unwrap();
    assert_eq!(
        receipt.pointer("/rows/a_child"),
        Some(&json!(1)),
        "{receipt}"
    );
    assert_eq!(
        receipt.pointer("/rows/a_parent"),
        Some(&json!(1)),
        "{receipt}"
    );
}

/// A reply too large for the primary halves the page until one fits and
/// the copy still lands every row.
#[test]
fn store_export_halves_the_page_until_a_reply_fits() {
    let root = tempfile::tempdir().unwrap();
    let primary = crate::store_remote::test_primary::start();
    let blob = "x".repeat(10_000);
    primary
            .db
            .lock()
            .unwrap()
            .execute_batch(&format!(
                "CREATE TABLE blobs (v TEXT);
                 INSERT INTO blobs VALUES ('{blob}'), ('{blob}'), ('{blob}'), ('{blob}'), ('{blob}');"
            ))
            .unwrap();
    primary.set_cap(12_000);
    let out = root.path().join("out.db");
    let receipt = export(&primary.remote, &out).unwrap();
    assert_eq!(receipt.pointer("/rows/blobs"), Some(&json!(5)), "{receipt}");
}

/// One row still over the primary's reply cap refuses, naming the table.
#[test]
fn a_single_row_over_the_reply_cap_refuses_and_names_the_table() {
    let root = tempfile::tempdir().unwrap();
    let primary = crate::store_remote::test_primary::start();
    let blob = "x".repeat(10_000);
    primary
        .db
        .lock()
        .unwrap()
        .execute_batch(&format!(
            "CREATE TABLE big_blobs (v TEXT);
                 INSERT INTO big_blobs VALUES ('{blob}');"
        ))
        .unwrap();
    primary.set_cap(5_000);
    let out = root.path().join("out.db");
    let error = export(&primary.remote, &out).unwrap_err();
    assert!(error.contains("big_blobs"), "{error}");
    assert!(error.contains("too large"), "{error}");
}

/// Orphan rows copied from a lax primary still export, and the receipt
/// names them per table instead of refusing.
#[test]
fn an_orphan_row_copies_and_the_receipt_names_it() {
    let root = tempfile::tempdir().unwrap();
    let primary = crate::store_remote::test_primary::start();
    primary
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "PRAGMA foreign_keys=OFF;
                 CREATE TABLE orphans (parent TEXT REFERENCES parents(id));
                 INSERT INTO orphans VALUES ('missing');",
        )
        .unwrap();
    let out = root.path().join("out.db");
    let receipt = export(&primary.remote, &out).unwrap();
    assert_eq!(
        receipt.pointer("/foreign_key_violations/orphans"),
        Some(&json!(1)),
        "{receipt}"
    );
}
