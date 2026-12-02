use super::*;

#[test]
fn store_conn_writes_wal_full_reads_read_only_and_refuses_non_databases() {
    assert!(rusqlite::version_number() >= 3_051_003);
    let dir = tempfile::tempdir().unwrap();
    let absent = dir.path().join("absent.db");
    let error = open_read(&absent).unwrap_err();
    assert!(error.starts_with(&absent.display().to_string()), "{error}");
    assert!(!absent.exists(), "a read never creates the store");

    let path = dir.path().join("nested/graph.db");
    let writer = open_write(&path).unwrap();
    let mode: String = writer
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    let synchronous: i64 = writer
        .query_row("PRAGMA synchronous", [], |row| row.get(0))
        .unwrap();
    assert_eq!((mode.as_str(), synchronous), ("wal", 2));
    writer
        .execute_batch("CREATE TABLE t (v TEXT); INSERT INTO t VALUES ('row');")
        .unwrap();
    let reader = open_read(&path).unwrap();
    let value: String = reader
        .query_row("SELECT v FROM t", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "row");
    assert!(reader.execute_batch("INSERT INTO t VALUES ('no')").is_err());

    let junk = dir.path().join("junk.db");
    for bytes in [
        b"{".as_slice(),
        b"not a database, but long enough".as_slice(),
    ] {
        std::fs::write(&junk, bytes).unwrap();
        assert_eq!(
            open_write(&junk).unwrap_err(),
            format!("{}: file is not a database", junk.display())
        );
        assert!(open_read(&junk)
            .unwrap_err()
            .contains("file is not a database"));
        assert_eq!(std::fs::read(&junk).unwrap(), bytes);
    }
}

/// The reused handle serves later writes, follows a replaced file, and
/// a nested read of the same path still answers.
#[test]
fn the_shared_read_handle_sees_new_rows_and_a_replaced_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared.db");
    let count = |conn: &Connection| -> i64 {
        conn.query_row("SELECT count(*) FROM t", [], |row| row.get(0))
            .unwrap()
    };
    let writer = open_write(&path).unwrap();
    writer
        .execute_batch("CREATE TABLE t (v TEXT); INSERT INTO t VALUES ('a');")
        .unwrap();
    assert_eq!(with_read(&path, count).unwrap(), 1);
    writer.execute("INSERT INTO t VALUES ('b')", []).unwrap();
    assert_eq!(
        with_read(&path, count).unwrap(),
        2,
        "a held handle reads new rows"
    );
    let nested = with_read(&path, |_| with_read(&path, count).unwrap()).unwrap();
    assert_eq!(nested, 2, "a nested read takes its own handle");
    drop(writer);

    let other = dir.path().join("other.db");
    open_write(&other)
        .unwrap()
        .execute_batch("CREATE TABLE t (v TEXT);")
        .unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let from = dir.path().join(format!("other.db{suffix}"));
        let to = dir.path().join(format!("shared.db{suffix}"));
        std::fs::remove_file(&to).ok();
        if from.exists() {
            std::fs::rename(&from, &to).unwrap();
        }
    }
    assert_eq!(
        with_read(&path, count).unwrap(),
        0,
        "a replaced file reopens"
    );
    std::fs::remove_file(&path).unwrap();
    assert!(
        with_read(&path, count).is_err(),
        "a gone file never reads from the old handle"
    );
}

/// The clean-exit mint: a WAL store whose sidecars are gone (the daemon
/// exited clean and the -shm left with the -wal) must still read. The
/// immutable retry fires only where the plain open refuses - which is
/// platform-shaped: modern SQLite reads a sidecar-less mint plainly,
/// and the refusing shapes (a -wal left with no -shm) take the retry.
/// The pin is the reader outcome: the row comes back.
#[test]
fn a_sidecar_less_wal_store_still_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("minted.db");
    let writer = open_write(&path).unwrap();
    writer
        .execute_batch("CREATE TABLE t (v TEXT); INSERT INTO t VALUES ('row');")
        .unwrap();
    drop(writer);
    // A clean close already checkpoints and removes the sidecars; the
    // header still says WAL. Anything left over is removed by hand so
    // the fixture is the minted shape regardless of close behavior.
    for suffix in ["-wal", "-shm"] {
        let sidecar = path.with_file_name(format!("minted.db{suffix}"));
        std::fs::remove_file(&sidecar).ok();
    }
    assert!(!path.with_file_name("minted.db-wal").exists());
    let reader = open_read(&path).unwrap();
    let value: String = reader
        .query_row("SELECT v FROM t", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "row");
}
