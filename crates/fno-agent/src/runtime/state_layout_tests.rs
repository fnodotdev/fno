use super::*;

static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn tmp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-state-layout-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn clean(root: &Path) {
    std::fs::remove_dir_all(root).ok();
}

// The keep rows are the one closed set: every destination a row names
// starts with a kept folder, and a keep row stays where it is. A new
// top-level name therefore needs a keep row, and that row is the review.
#[test]
fn top_level_set_is_closed() {
    let table = parse_table(LAYOUT_TSV).expect("shipped table must parse");
    for row in &table {
        match row.kind {
            Kind::Keep => {
                assert_eq!(row.legacy, row.new, "keep row {} moves", row.legacy);
                assert!(!row.new.contains('/'), "keep row {} nests", row.legacy);
            }
            Kind::Park => assert_eq!(row.new, "-", "park row {} has a home", row.legacy),
            _ => {
                let first = row.new.split('/').next().unwrap_or(&row.new);
                assert!(
                    row.new.contains('/') && is_kept(first),
                    "row {} lands at {}, outside the kept folders",
                    row.legacy,
                    row.new
                );
            }
        }
    }
    assert!(rows().iter().all(|r| r.kind != Kind::Keep));
    assert!(
        find("agents").is_none(),
        "the resolvers never read a keep row"
    );
    assert!(
        is_kept("config.toml.bak-20261113-render"),
        "a keep glob admits its match"
    );
    assert!(
        is_carried("bus") && !is_kept("bus"),
        "a fold folder is owed a move"
    );
    assert!(
        !is_carried("profile-new"),
        "an undeclared name is carried by nothing"
    );
}

#[test]
fn dir_row_folds_children_parks_the_clash_and_reads_both() {
    let root = tmp_root("dirfold");
    std::fs::create_dir_all(root.join("flight")).unwrap();
    std::fs::write(root.join("flight").join("a.json"), b"A").unwrap();
    std::fs::create_dir_all(root.join("state").join("flight")).unwrap();
    std::fs::write(root.join("state").join("flight").join("a.json"), b"NEW").unwrap();
    std::fs::write(root.join("state").join("flight").join("b.json"), b"B").unwrap();
    let rows = parse_table("flight\tstate/flight\tdir\tdaemon\n").unwrap();
    let dry = migrate_rows(&root, &rows, false, "test");
    assert!(
        dry.iter().all(|e| e.status.is_pending()),
        "a dry run of a retargeted dir row is pending"
    );
    assert!(
        root.join("flight").join("a.json").exists(),
        "a dry run moves nothing"
    );
    let receipt = migrate_rows(&root, &rows, true, "test");
    assert!(
        receipt.iter().all(|e| matches!(e.status, Status::Moved)),
        "the fold happened: {receipt:?}"
    );
    assert!(
        !root.join("flight").exists(),
        "the emptied legacy folder is removed"
    );
    assert_eq!(
        std::fs::read(root.join("state").join("flight").join("a.json")).unwrap(),
        b"NEW",
        "the new side wins the clash"
    );
    let parked = std::fs::read_dir(root.join("backups").join("state-root-migration"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert!(parked >= 1, "the clashing legacy child parked");
    assert_eq!(
        std::fs::read(root.join("state").join("flight").join("b.json")).unwrap(),
        b"B"
    );
    // Readers follow the SHIPPED row: flight now folds under state/, so
    // place_dir answers the destination always, while the legacy dir
    // above still holds files. The synthetic fold must not leak into the
    // reader.
    assert_eq!(
        place_dir(&root, "flight"),
        Some(root.join("state").join("flight"))
    );
    clean(&root);

    // The pre-fold read: the file resolves through the legacy dir until
    // the mover folds it, and the merge-list read sees it too.
    let root = tmp_root("dirlegacy");
    std::fs::create_dir_all(root.join("flight")).unwrap();
    std::fs::write(root.join("flight").join("c.json"), b"C").unwrap();
    let rows = parse_table("flight\tstate/flight\tdir\tdaemon\n").unwrap();
    let _ = migrate_rows(&root, &rows, false, "test");
    assert_eq!(
        place_in(&root, "flight", "c.json"),
        root.join("flight").join("c.json")
    );
    let listed = list_dir_children(&root, "flight");
    assert_eq!(listed.len(), 1, "the list read sees the legacy child");
    clean(&root);
}

#[test]
fn cargo_and_plugin_stage_drains_preserve_live_payload_and_park_stale_residue() {
    fn age_tree(path: &Path, old: std::time::SystemTime) {
        if let Ok(file) = std::fs::File::options().read(true).open(path) {
            let _ = file.set_times(std::fs::FileTimes::new().set_modified(old));
        }
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                age_tree(&entry.path(), old);
            }
        }
    }

    let rows = parse_table(
            "cargo-build\tcache/cargo-build\tdir\tdaemon\nplugin-stage\tinstall/plugin-stage\tdir\tdaemon\n\
             route-settings\tstate/route-settings\tdir\tdaemon\nevals\tdb/evals\tdir\tdaemon\n",
        )
        .unwrap();
    let live = tmp_root("drain-live");
    let tagged = live.join("cargo-build/00/hash");
    std::fs::create_dir_all(&tagged).unwrap();
    std::fs::write(tagged.join("CACHEDIR.TAG"), b"Signature: cache\n").unwrap();
    let stage_file = live.join("plugin-stage/fno/hooks/stop.sh");
    std::fs::create_dir_all(stage_file.parent().unwrap()).unwrap();
    std::fs::write(&stage_file, b"live hook\n").unwrap();
    std::fs::create_dir_all(live.join("route-settings")).unwrap();
    std::fs::write(live.join("route-settings/fresh.json"), b"{}").unwrap();
    std::fs::create_dir_all(live.join("evals/claude-config")).unwrap();
    std::fs::write(live.join("evals/claude-config/.claude.json"), b"{}").unwrap();
    std::fs::write(live.join("evals/labels.jsonl"), b"{}\n").unwrap();

    let receipt = migrate_rows(&live, &rows, true, "live");
    let evals = receipt
        .iter()
        .find(|entry| entry.legacy == "evals")
        .unwrap();
    assert!(
        matches!(evals.status, Status::Pending(ref reason) if reason.contains("sealed eval login")),
        "the sealed login's folder stays and names its holder: {evals:?}"
    );
    assert!(live.join("evals/claude-config/.claude.json").is_file());
    assert!(live.join("db/evals/labels.jsonl").is_file());
    for name in ["cargo-build", "plugin-stage", "route-settings"] {
        let row = receipt.iter().find(|entry| entry.legacy == name).unwrap();
        assert!(
            matches!(row.status, Status::Pending(ref reason) if reason.starts_with("drains:")),
            "{name} must wait for its recorded path to drain: {row:?}"
        );
        assert!(live.join(name).exists(), "{name} must stay at its old path");
    }
    assert!(tagged.join("CACHEDIR.TAG").is_file());
    assert!(stage_file.is_file());
    clean(&live);

    let residue = tmp_root("drain-residue");
    let old_cargo = residue.join("cargo-build/fc/build/output");
    std::fs::create_dir_all(old_cargo.parent().unwrap()).unwrap();
    std::fs::write(&old_cargo, b"old untagged residue\n").unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(4 * 24 * 60 * 60);
    age_tree(&residue.join("cargo-build"), old);
    for name in [".fno.new-old", ".fno.old-old"] {
        let marker = residue.join("plugin-stage").join(name).join("marker");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(marker, b"stale swap residue\n").unwrap();
    }
    age_tree(&residue.join("plugin-stage"), old);
    std::fs::create_dir_all(residue.join("route-settings")).unwrap();
    std::fs::write(residue.join("route-settings/old.json"), b"{}").unwrap();
    age_tree(&residue.join("route-settings"), old);

    let receipt = migrate_rows(&residue, &rows, true, "test");
    for name in ["cargo-build", "plugin-stage", "route-settings"] {
        let row = receipt.iter().find(|entry| entry.legacy == name).unwrap();
        assert!(matches!(row.status, Status::Moved), "{row:?}");
        assert!(
            !residue.join(name).exists(),
            "empty {name} shell is removed"
        );
    }
    let parked = residue.join("backups/state-root-migration/test");
    assert!(parked.join("fc").join("build/output").is_file());
    assert!(parked.join(".fno.new-old/marker").is_file());
    assert!(parked.join(".fno.old-old/marker").is_file());
    assert!(parked.join("old.json").is_file());
    clean(&residue);
}

#[test]
fn dir_row_waits_for_a_held_child_lock() {
    let root = tmp_root("dirlock");
    std::fs::create_dir_all(root.join("locks")).unwrap();
    let lock_file = root.join("locks").join("plan-abc.lock");
    std::fs::write(&lock_file, b"").unwrap();
    let rows = parse_table("locks\tstate/locks\tdir\tdaemon\n").unwrap();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .open(&lock_file)
        .unwrap();
    let rc = unsafe {
        libc::flock(
            std::os::unix::io::AsRawFd::as_raw_fd(&held),
            libc::LOCK_EX | libc::LOCK_NB,
        )
    };
    assert_eq!(rc, 0, "test setup holds the lock");
    let receipt = migrate_rows(&root, &rows, true, "test");
    assert!(
        receipt
            .iter()
            .any(|e| matches!(e.status, Status::Pending(_))),
        "a held child lock keeps the row pending: {receipt:?}"
    );
    assert!(
        root.join("locks").join("plan-abc.lock").exists(),
        "nothing moved past a held lock"
    );
    use std::os::unix::fs::MetadataExt;
    let before = std::fs::metadata(root.join("locks")).unwrap();
    drop(held);
    let receipt = migrate_rows(&root, &rows, true, "test");
    assert!(
        receipt.iter().any(|e| matches!(e.status, Status::Moved)),
        "the fold runs once the lock releases: {receipt:?}"
    );
    assert!(!root.join("locks").exists(), "the emptied folder left");
    let moved = root.join("state").join("locks");
    let after = std::fs::metadata(&moved).expect("state/locks exists after the fold");
    assert!(
        after.dev() == before.dev() && after.ino() == before.ino(),
        "the fold is one whole-dir rename, not per-child moves: {before:?} -> {after:?}"
    );
    assert!(
        root.join("state")
            .join("locks")
            .join("plan-abc.lock")
            .exists(),
        "the child landed at the new path"
    );
    clean(&root);
}

#[test]
fn the_root_event_journal_imports_then_parks_with_a_receipt() {
    let root = tmp_root("journal-retire");
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", root.join("agents"));
    let root = std::fs::canonicalize(&root).unwrap();
    let ts = chrono::Utc::now().to_rfc3339();
    std::fs::write(
            root.join("events.jsonl"),
            format!(
                "{{\"ts\":\"{ts}\",\"type\":\"retire_probe\",\"source\":\"daemon\",\"data\":{{\"marker\":\"live\"}}}}\n"
            ),
        )
        .unwrap();
    std::fs::write(
            root.join("events.jsonl.1"),
            format!(
                "{{\"ts\":\"{ts}\",\"type\":\"retire_probe\",\"source\":\"daemon\",\"data\":{{\"marker\":\"rotated\"}}}}\n"
            ),
        )
        .unwrap();
    std::fs::write(root.join("events.jsonl.lock"), b"").unwrap();

    let receipt = migrate(&root, true);
    let journal_entries: Vec<_> = receipt
        .entries
        .iter()
        .filter(|e| e.legacy.contains("(journal)"))
        .collect();
    assert_eq!(journal_entries.len(), 2, "{receipt:?}");
    assert!(
        journal_entries
            .iter()
            .all(|e| matches!(e.status, Status::Merged)),
        "{receipt:?}"
    );
    let journal = root.join("events.jsonl");
    let rows = crate::event_store::query_events(
        &journal,
        &crate::event_store::EventQuery::of_types(&["retire_probe"]),
    )
    .unwrap();
    assert_eq!(rows.len(), 2, "both seeded rows committed");
    assert!(
        !journal.exists() && !root.join("events.jsonl.1").exists(),
        "the family left the root"
    );
    assert!(
        !root.join("events.jsonl.lock").exists(),
        "the lock parked beside the family"
    );
    let mut stamps = std::fs::read_dir(root.join("backups").join("state-root-migration"))
        .unwrap()
        .flatten();
    let stamp_dir = stamps.next().expect("one parked stamp folder").path();
    assert!(
        stamp_dir.join("events.jsonl").exists() && stamp_dir.join("events.jsonl.1").exists(),
        "the parked copies survive"
    );
    let receipts = crate::event_store::query_events(
        &journal,
        &crate::event_store::EventQuery::of_types(&["legacy_journal_retired"]),
    )
    .unwrap();
    assert_eq!(receipts.len(), 1, "one receipt row");
    assert!(
        serde_json::from_str::<serde_json::Value>(&receipts[0].line)
            .unwrap()
            .pointer("/data/repeat")
            == Some(&serde_json::Value::Bool(false)),
        "the first retire reads repeat false"
    );

    // A recreated file is a repeat: the new bytes ingest, the file parks
    // again, and the receipt says so. A root with no family file reports
    // no journal entry at all.
    std::fs::write(
            &journal,
            format!(
                "{{\"ts\":\"{ts}\",\"type\":\"retire_probe\",\"source\":\"daemon\",\"data\":{{\"marker\":\"again\"}}}}\n"
            ),
        )
        .unwrap();
    let receipt = migrate(&root, true);
    assert!(
        receipt
            .entries
            .iter()
            .any(|e| e.legacy.contains("(journal)")),
        "{receipt:?}"
    );
    let receipts = crate::event_store::query_events(
        &journal,
        &crate::event_store::EventQuery::of_types(&["legacy_journal_retired"]),
    )
    .unwrap();
    assert_eq!(receipts.len(), 2, "the repeat retires once more");
    assert!(
        serde_json::from_str::<serde_json::Value>(&receipts[1].line)
            .unwrap()
            .pointer("/data/repeat")
            == Some(&serde_json::Value::Bool(true)),
        "the recreated file retires as a repeat"
    );
    let quiet = migrate(&root, true);
    assert!(
        !quiet.entries.iter().any(|e| e.legacy.contains("(journal)")),
        "a root with no family file reports no journal entry"
    );

    // AC5-ERR: a question journal holding a row its store lacks stays
    // at the root, and the pass reads pending naming the file.
    let questions = root.join("questions.jsonl");
    std::fs::write(
        &questions,
        format!("{{\"ts\":\"{ts}\",\"type\":\"operator_question\"}}\n"),
    )
    .unwrap();
    let held = migrate(&root, true);
    assert!(
        held.entries
            .iter()
            .any(|e| e.legacy.contains("questions.jsonl")
                && matches!(e.status, Status::Pending(ref why) if why.contains("lacks"))),
        "{held:?}"
    );
    assert!(
        questions.is_file(),
        "the file stays until a read ingests it"
    );
    match prior_home {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    clean(&root);
}

#[test]
fn the_id_pool_merges_by_union_whichever_file_is_newer() {
    for legacy_newer in [true, false] {
        let root = tmp_root("pool-union");
        std::fs::create_dir_all(root.join("db")).unwrap();
        let legacy = root.join("id-tombstones.json");
        let new_path = root.join("db").join("id-tombstones.json");
        std::fs::write(&legacy, br#"["x-0001","x-0002"]"#).unwrap();
        std::fs::write(&new_path, br#"["x-0002","x-7dc9"]"#).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(90);
        set_mtime(if legacy_newer { &legacy } else { &new_path }, later);
        let _ = migrate(&root, true);
        let ids: Vec<String> = serde_json::from_slice(&std::fs::read(&new_path).unwrap()).unwrap();
        assert_eq!(
            ids,
            ["x-0001", "x-0002", "x-7dc9"],
            "legacy_newer={legacy_newer}: an id minted on either side must survive"
        );
        assert!(!legacy.exists());
        clean(&root);
    }
}

#[test]
fn overwrite_newer_mtime_wins() {
    // New is newer: legacy parks, new bytes stay.
    let root = tmp_root("ow-new");
    std::fs::create_dir_all(root.join("state")).unwrap();
    std::fs::write(root.join("notify-signals.json"), b"legacy").unwrap();
    let new_path = root.join("state").join("notify-signals.json");
    std::fs::write(&new_path, b"new").unwrap();
    let newer = std::time::SystemTime::now() + std::time::Duration::from_secs(90);
    set_mtime(&new_path, newer);
    let receipt = migrate(&root, true);
    assert_eq!(std::fs::read(&new_path).unwrap(), b"new");
    assert!(!root.join("notify-signals.json").exists());
    let found = receipt
        .entries
        .iter()
        .find(|e| e.legacy == "notify-signals.json")
        .unwrap();
    assert!(matches!(found.status, Status::Parked));
    clean(&root);
    // Legacy is newer: its bytes land on the new path.
    let root = tmp_root("ow-legacy");
    std::fs::create_dir_all(root.join("state")).unwrap();
    std::fs::write(root.join("notify-signals.json"), b"legacy").unwrap();
    let new_path = root.join("state").join("notify-signals.json");
    std::fs::write(&new_path, b"new").unwrap();
    let newer = std::time::SystemTime::now() + std::time::Duration::from_secs(90);
    set_mtime(root.join("notify-signals.json").as_path(), newer);
    let _ = migrate(&root, true);
    assert_eq!(std::fs::read(&new_path).unwrap(), b"legacy");
    clean(&root);
    // The sqlite kind rides the same move rules through the backup-API
    // protocol (state_layout_sqlite). Branch: committed rows still in
    // the -wal land in the published copy and the trio parks.
    let root = tmp_root("ow-sq-wal");
    let legacy = root.join("graph.db");
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
             CREATE TABLE layout_nodes (id TEXT PRIMARY KEY, title TEXT);
             INSERT INTO layout_nodes VALUES ('x-1','one');",
    )
    .unwrap();
    let row = parse_table("graph.db\tdb/graph.db\tsqlite\tdaemon\n")
        .unwrap()
        .remove(0);
    let status = crate::state_layout_sqlite::migrate_sqlite_row(&root, &row, true, "ow-wal");
    assert!(matches!(status, Status::Moved), "{status:?}");
    let new_db = root.join("db").join("graph.db");
    let c = rusqlite::Connection::open(&new_db).unwrap();
    let n: i64 = c
        .query_row("SELECT COUNT(*) FROM layout_nodes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "the committed row moved");
    assert!(!legacy.exists(), "the legacy file parked");
    assert!(root
        .join("backups")
        .join("state-root-migration")
        .join("ow-wal")
        .join("graph.db")
        .exists());
    drop(c);
    clean(&root);
    // Branch: a writer holding BEGIN IMMEDIATE past the busy timeout
    // parks the row, leaves the trio untouched, and clears the fence.
    let root = tmp_root("ow-sq-busy");
    let legacy = root.join("graph.db");
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.execute_batch("CREATE TABLE t (a); INSERT INTO t VALUES (1);")
        .unwrap();
    conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
    let status = crate::state_layout_sqlite::migrate_sqlite_row(&root, &row, true, "ow-busy");
    assert!(
        matches!(status, Status::Pending(_)),
        "expected pending, got {status:?}"
    );
    assert!(legacy.exists(), "the legacy trio is untouched");
    assert!(!crate::state_layout_sqlite::fence_path(&root).exists());
    conn.execute_batch("ROLLBACK;").unwrap();
    drop(conn);
    clean(&root);
    // Branch: rows on both sides refuse and keep both copies.
    let root = tmp_root("ow-sq-both");
    let legacy = root.join("graph.db");
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.execute_batch("CREATE TABLE t (a); INSERT INTO t VALUES (1);")
        .unwrap();
    drop(conn);
    std::fs::create_dir_all(root.join("db")).unwrap();
    let new_db = root.join("db").join("graph.db");
    let conn = rusqlite::Connection::open(&new_db).unwrap();
    conn.execute_batch("CREATE TABLE t (a); INSERT INTO t VALUES (2);")
        .unwrap();
    drop(conn);
    let status = crate::state_layout_sqlite::migrate_sqlite_row(&root, &row, true, "ow-both");
    assert!(matches!(status, Status::Refused(_)), "{status:?}");
    assert!(legacy.exists() && new_db.exists(), "both copies stay");
    clean(&root);
    // Branch: an empty new copy is a fresh-create race; it parks and the
    // legacy rows win.
    let root = tmp_root("ow-sq-empty");
    let legacy = root.join("graph.db");
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.execute_batch("CREATE TABLE t (a); INSERT INTO t VALUES (1);")
        .unwrap();
    drop(conn);
    std::fs::create_dir_all(root.join("db")).unwrap();
    let new_db = root.join("db").join("graph.db");
    rusqlite::Connection::open(&new_db)
        .unwrap()
        .execute_batch("CREATE TABLE z (a);")
        .unwrap();
    let status = crate::state_layout_sqlite::migrate_sqlite_row(&root, &row, true, "ow-empty");
    assert!(matches!(status, Status::Moved), "{status:?}");
    let c = rusqlite::Connection::open(&new_db).unwrap();
    let n: i64 = c
        .query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "the legacy rows won");
    drop(c);
    // Branch: the deferred verify compares a parked copy against its
    // park-time counts once the record ages past the delay. Same root:
    // the ow-empty stamp's record is still in place.
    let record = root
        .join("backups")
        .join("state-root-migration")
        .join("ow-empty")
        .join("verify.tsv");
    let f = std::fs::OpenOptions::new()
        .write(true)
        .open(&record)
        .unwrap();
    f.set_times(
        std::fs::FileTimes::new()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60)),
    )
    .unwrap();
    drop(f);
    let swept = crate::state_layout_sqlite::verify_sweep(&root, "ow-later", true);
    assert_eq!(swept.len(), 1, "{swept:?}");
    assert!(matches!(swept[0].1, Status::Moved), "{swept:?}");
    // Branch: a reappeared legacy event-family store imports by
    // event_id into the published store, then parks.
    let published = root.join("db").join("events.db");
    let mut c = rusqlite::Connection::open(&published).unwrap();
    crate::event_store::ensure_schema(&mut c, &published).unwrap();
    c.execute(
            "INSERT INTO events (seq, event_id, row_hash, ts_ms, type, source, line) VALUES (1, 'e-1', x'01', 0, 'x', 't', '{}'), (2, 'destination-only', x'03', 0, 'x', 't', '{}')",
            [],
        )
        .unwrap();
    drop(c);
    let straggler = root.join("events.db");
    let mut c = rusqlite::Connection::open(&straggler).unwrap();
    crate::event_store::ensure_schema(&mut c, &straggler).unwrap();
    c.execute_batch(
            "INSERT INTO events (seq, event_id, row_hash, ts_ms, type, source, line) VALUES (1, 'e-1', x'01', 0, 'x', 't', '{}'), (2, 'e-2', x'02', 0, 'x', 't', '{}');",
        )
        .unwrap();
    drop(c);
    let receipt = migrate(&root, true);
    let merged: Vec<_> = receipt
        .entries
        .iter()
        .filter(|e| e.legacy.contains("straggler"))
        .collect();
    assert_eq!(merged.len(), 1, "{merged:?}");
    assert!(matches!(merged[0].status, Status::Merged), "{merged:?}");
    let c = rusqlite::Connection::open(&published).unwrap();
    let n: i64 = c
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        n, 3,
        "distinct event identities survive sequence collisions"
    );
    let source_rows: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM events WHERE event_id = 'e-2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(source_rows, 1, "the colliding source event survives once");
    assert!(!straggler.exists(), "the straggler parked");
    let mut source = rusqlite::Connection::open(&straggler).unwrap();
    crate::event_store::ensure_schema(&mut source, &straggler).unwrap();
    source.execute_batch(
            "INSERT INTO events (seq, event_id, row_hash, ts_ms, type, source, line) VALUES (1, 'distinct-conflict', x'03', 0, 'x', 't', '{}');",
        ).unwrap();
    drop(source);
    let refused = migrate(&root, true);
    assert!(
        refused
            .entries
            .iter()
            .any(|e| e.legacy.contains("straggler") && matches!(e.status, Status::Refused(_))),
        "{refused:?}"
    );
    assert!(
        straggler.exists(),
        "a distinct event is retained on an integrity conflict"
    );
    clean(&root);
    // Branch: a zero-length straggler beside a published store parks
    // without a schema write and reads Parked.
    let root = tmp_root("ow-straggler-empty");
    std::fs::create_dir_all(root.join("db")).unwrap();
    let published = root.join("db").join("events.db");
    let mut c = rusqlite::Connection::open(&published).unwrap();
    crate::event_store::ensure_schema(&mut c, &published).unwrap();
    c.execute(
            "INSERT INTO events (seq, event_id, row_hash, ts_ms, type, source, line) VALUES (1, 'e-1', x'01', 0, 'x', 't', '{}')",
            [],
        )
        .unwrap();
    drop(c);
    std::fs::write(root.join("events.db"), b"").unwrap();
    let receipt = migrate(&root, true);
    let parked: Vec<_> = receipt
        .entries
        .iter()
        .filter(|e| e.legacy.contains("straggler"))
        .collect();
    assert_eq!(parked.len(), 1, "{parked:?}");
    assert!(matches!(parked[0].status, Status::Parked), "{parked:?}");
    assert!(
        !root.join("events.db").exists(),
        "the empty straggler left the root"
    );
    let parked_copy = std::fs::read_dir(root.join("backups").join("state-root-migration"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path().join("events.db"))
        .find(|p| p.exists())
        .expect("the empty straggler parked in a stamp folder");
    assert_eq!(
        std::fs::metadata(&parked_copy).unwrap().len(),
        0,
        "the parked copy is still zero length"
    );
    clean(&root);
    // Branch: a zero-length straggler with a live -wal is not parked
    // blind. The guard routes it down the import path, so the entry
    // reads Merged (the import's park), never the blind Parked. Whether
    // the WAL's frames replay is the import's contract, pinned by the
    // ow-straggler-order branch; the verdict here is the routing.
    let root = tmp_root("ow-straggler-wal");
    std::fs::create_dir_all(root.join("db")).unwrap();
    let published = root.join("db").join("events.db");
    let mut c = rusqlite::Connection::open(&published).unwrap();
    crate::event_store::ensure_schema(&mut c, &published).unwrap();
    drop(c);
    let full = root.join("events-full.db");
    let mut conn = rusqlite::Connection::open(&full).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
             PRAGMA wal_autocheckpoint=0;",
    )
    .unwrap();
    crate::event_store::ensure_schema(&mut conn, &full).unwrap();
    conn.execute(
            "INSERT INTO events (seq, event_id, row_hash, ts_ms, type, source, line) VALUES (1, 'e-9', x'09', 0, 'x', 't', '{}')",
            [],
        )
        .unwrap();
    std::fs::copy(root.join("events-full.db-wal"), root.join("events.db-wal")).unwrap();
    drop(conn);
    std::fs::write(root.join("events.db"), b"").unwrap();
    let receipt = migrate(&root, true);
    let wal_row = receipt
        .entries
        .iter()
        .find(|e| e.legacy.contains("straggler"))
        .expect("the straggler row reads");
    assert!(
        matches!(wal_row.status, Status::Merged),
        "a -wal-bearing straggler routes through the import, not the blind park: {wal_row:?}"
    );
    assert!(
        !root.join("events.db").exists(),
        "the import path left the root clean"
    );
    clean(&root);
    // Branch: a published store whose columns came out of ALTER in
    // another order still imports: the compare is set-wise now.
    let root = tmp_root("ow-straggler-order");
    std::fs::create_dir_all(root.join("db")).unwrap();
    let published = root.join("db").join("events.db");
    let c = rusqlite::Connection::open(&published).unwrap();
    c.execute_batch(
        "CREATE TABLE events (\
                 seq INTEGER PRIMARY KEY, \
                 event_id TEXT UNIQUE NOT NULL, \
                 row_hash BLOB UNIQUE NOT NULL, \
                 ts_ms INTEGER NOT NULL, \
                 type TEXT NOT NULL, \
                 source TEXT NOT NULL, \
                 scope TEXT, \
                 retention_class TEXT NOT NULL DEFAULT 'durable', \
                 session_id TEXT, \
                 node_id TEXT, \
                 pr_number INTEGER, \
                 head_sha TEXT, \
                 repo TEXT, \
                 reject_reason TEXT, \
                 line TEXT NOT NULL, \
                 caused_by TEXT);",
    )
    .unwrap();
    c.execute(
            "INSERT INTO events (seq, event_id, row_hash, ts_ms, type, source, line) VALUES (1, 'dst-1', x'01', 0, 'x', 't', '{}')",
            [],
        )
        .unwrap();
    drop(c);
    let straggler = root.join("events.db");
    let mut c = rusqlite::Connection::open(&straggler).unwrap();
    crate::event_store::ensure_schema(&mut c, &straggler).unwrap();
    c.execute(
            "INSERT INTO events (seq, event_id, row_hash, ts_ms, type, source, line) VALUES (1, 'src-1', x'02', 0, 'x', 't', '{}')",
            [],
        )
        .unwrap();
    drop(c);
    let receipt = migrate(&root, true);
    let merged: Vec<_> = receipt
        .entries
        .iter()
        .filter(|e| e.legacy.contains("straggler"))
        .collect();
    assert_eq!(merged.len(), 1, "{merged:?}");
    assert!(matches!(merged[0].status, Status::Merged), "{merged:?}");
    let c = rusqlite::Connection::open(&published).unwrap();
    let n: i64 = c
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 2, "the straggler row landed beside the published one");
    drop(c);
    assert!(!straggler.exists(), "the imported straggler parked");
    clean(&root);
    // Branch: a zero-length legacy beside a populated published graph
    // parks as .empty-legacy and reads Parked, not refused.
    let root = tmp_root("ow-empty-legacy");
    std::fs::create_dir_all(root.join("db")).unwrap();
    let new_db = root.join("db").join("graph.db");
    let c = rusqlite::Connection::open(&new_db).unwrap();
    c.execute_batch("CREATE TABLE t (a); INSERT INTO t VALUES (1);")
        .unwrap();
    drop(c);
    let legacy = root.join("graph.db");
    std::fs::write(&legacy, b"").unwrap();
    std::fs::write(root.join("graph.db-shm"), b"").unwrap();
    let row = parse_table("graph.db\tdb/graph.db\tsqlite\tdaemon\n")
        .unwrap()
        .remove(0);
    let status =
        crate::state_layout_sqlite::migrate_sqlite_row(&root, &row, true, "ow-empty-legacy");
    assert!(matches!(status, Status::Parked), "{status:?}");
    let c = rusqlite::Connection::open(&new_db).unwrap();
    let n: i64 = c
        .query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "the published rows are untouched");
    drop(c);
    assert!(!legacy.exists(), "the empty legacy left the root");
    assert!(
        root.join("backups")
            .join("state-root-migration")
            .join("ow-empty-legacy")
            .join("graph.db.empty-legacy")
            .exists(),
        "the empty legacy parked under its suffix"
    );
    assert!(
        root.join("backups")
            .join("state-root-migration")
            .join("ow-empty-legacy")
            .join("graph.db.empty-legacy-shm")
            .exists(),
        "the zero-length sidecar parked beside the main file"
    );
    clean(&root);
}

fn set_mtime(p: &Path, t: std::time::SystemTime) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}

#[test]
fn refused_when_rename_fails() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let root = tmp_root("refuse");
    std::fs::write(root.join("installed-rev"), b"abc\n").unwrap();
    let restore = std::fs::metadata(&root).unwrap().permissions();
    let mut locked = restore.clone();
    use std::os::unix::fs::PermissionsExt;
    locked.set_mode(0o500);
    std::fs::set_permissions(&root, locked).unwrap();
    let receipt = migrate(&root, true);
    std::fs::set_permissions(&root, restore).unwrap();
    let found = receipt
        .entries
        .iter()
        .find(|e| e.legacy == "installed-rev")
        .unwrap();
    assert!(
        matches!(found.status, Status::Refused(ref d) if d.contains("refused:")),
        "{:?}",
        found.status
    );
    assert!(root.join("installed-rev").exists(), "legacy untouched");
    clean(&root);
}
fn lines(p: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_to_string(p)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    v.sort();
    v
}

#[test]
fn reverse_carries_a_folded_folder_home_and_refuses_an_unknown_name() {
    let root = tmp_root("reverse");
    std::fs::create_dir_all(root.join("db/mail/bus")).unwrap();
    std::fs::write(root.join("db/mail/bus/messages.jsonl"), "a\n").unwrap();
    let out = migrate_reverse(&root, &["bus".to_string()], true).unwrap();
    assert!(!out.entries[0].status.is_pending());
    assert_eq!(lines(&root.join("bus/messages.jsonl")), ["a"]);
    assert!(!root.join("db/mail").exists());
    assert!(migrate_reverse(&root, &["nope".to_string()], true).is_err());
    // Outside the message folders a reverse never overwrites.
    std::fs::create_dir_all(root.join("flight")).unwrap();
    std::fs::create_dir_all(root.join("state/flight")).unwrap();
    std::fs::write(root.join("flight/a"), "legacy").unwrap();
    std::fs::write(root.join("state/flight/a"), "new").unwrap();
    let out = migrate_reverse(&root, &["flight".to_string()], true).unwrap();
    assert!(matches!(
        out.entries.first().map(|e| &e.status),
        Some(Status::Refused(_))
    ));
    assert_eq!(std::fs::read(root.join("state/flight/a")).unwrap(), b"new");
    clean(&root);
}

#[test]
fn vendored_table_matches_the_repo_copy() {
    let repo = include_str!("../../../../docs/state-root-layout.tsv");
    assert_eq!(
            LAYOUT_TSV, repo,
            "the vendored layout table drifted from docs/state-root-layout.tsv;              edit the repo copy and copy it into both crates"
        );
}

fn age_tree_for_class(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        for child in std::fs::read_dir(path).unwrap().flatten() {
            age_tree_for_class(&child.path());
        }
    }
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 3600);
    std::fs::File::open(path)
        .unwrap()
        .set_modified(old)
        .unwrap();
}

fn put(path: &Path, bytes: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// One machine in a temp dir: a HOME and both class homes, all pinned.
struct Machine {
    base: PathBuf,
    root: PathBuf,
    cache: PathBuf,
    state: PathBuf,
    _env: Vec<crate::claims::EnvVarGuard>,
}

impl Machine {
    /// Call with the env lock held.
    fn new(tag: &str) -> Self {
        use crate::claims::EnvVarGuard;
        let base = tmp_root(tag).canonicalize().unwrap();
        let root = base.join("home/.fno");
        let cache = base.join("cache-home");
        let state = base.join("state-home");
        let config = base.join("config.toml");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&config, "").unwrap();
        let set = |key, value: &Path| EnvVarGuard::set(key, value.to_str().unwrap());
        let env = vec![
            set("HOME", &base.join("home")),
            set("FNO_STATE_DIR", &root),
            set("FNO_AGENT_HOME", &root.join("agents")),
            set("FNO_CONFIG", &config),
            set("FNO_CACHE_HOME", &cache),
            set("FNO_STATE_HOME", &state),
            EnvVarGuard::unset("FNO_PR_STATUS_CACHE_DIR"),
            EnvVarGuard::unset("FNO_GH_FACTS_DIR"),
            EnvVarGuard::unset("FNO_PLANS_DIRS_CACHE_DIR"),
        ];
        Self {
            base,
            root,
            cache,
            state,
            _env: env,
        }
    }

    fn stamps(&self) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(self.root.join("backups/state-root-migration"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
        names.sort();
        names
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        clean(&self.base);
    }
}

/// Every path below `root` with its mode, mtime and bytes.
fn snapshot(root: &Path) -> Vec<(PathBuf, u32, std::time::SystemTime, Vec<u8>)> {
    use std::os::unix::fs::PermissionsExt;
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(path) = todo.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let mut bytes = Vec::new();
        if meta.is_dir() {
            todo.extend(
                std::fs::read_dir(&path)
                    .unwrap()
                    .flatten()
                    .map(|e| e.path()),
            );
        } else if meta.is_file() {
            bytes = std::fs::read(&path).unwrap();
        }
        let modified = meta.modified().unwrap();
        out.push((path, meta.permissions().mode(), modified, bytes));
    }
    out.sort();
    out
}

#[test]
fn cache_class_moves_once_and_every_writer_lands_in_the_cache_home() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let m = Machine::new("class-cache");
    let legacy = m.root.join("cache");
    let row = r#"{"row":1}"#;
    put(&legacy.join("gh-facts/merged/o--r-pr1.json"), row);
    put(&legacy.join("pr-status/a.json"), "{}");
    put(&legacy.join("corrections/cursors.json"), "{}");
    put(&legacy.join("lead-drain.json"), "{}");
    age_tree_for_class(&legacy);

    // Until the move, a writer's home read falls back to the legacy row.
    let facts = crate::gh_cache::rows_root(&m.base).unwrap();
    assert_eq!(facts, m.cache.join("gh-facts"));
    assert_eq!(
        crate::gh_cache::read_row(&facts, "merged", "o/r", Some(1), None, 0.0),
        serde_json::json!({"row": {"row": 1}})
    );

    migrate(&m.root, true);
    assert!(!legacy.exists(), "the cache folder drained");
    for child in [
        "gh-facts/merged/o--r-pr1.json",
        "pr-status/a.json",
        "corrections/cursors.json",
        "lead-drain.json",
    ] {
        assert!(m.cache.join(child).is_file(), "{child} lives in the home");
    }

    let cwd = &m.base;
    let writers = [
        crate::gh_cache::rows_root(cwd).unwrap().join("row.json"),
        crate::agents_config::pr_status_cache_dir(cwd)
            .unwrap()
            .join("b.json"),
        crate::pr_admission::pr_origin_cache_dir(cwd)
            .unwrap()
            .join("o.json"),
        crate::pr_steward::state_dir(cwd).unwrap().join("s.json"),
        crate::lead_ops::drain_cache_file(cwd).unwrap(),
        crate::plans_dirs::cache_path(cwd).unwrap(),
        crate::accounts::benchmarks::snapshot_path(cwd).unwrap(),
        crate::correction_fold::write_path(&m.root),
        place_new(&m.root, "graph.html"),
        place_dir(&m.root, "context-cache").unwrap().join("c.json"),
        place_dir(&m.root, "cargo-build").unwrap().join("c.json"),
        place_dir(&m.root, "fleet").unwrap().join("activity.json"),
    ];
    for path in &writers {
        assert!(
            path.starts_with(&m.cache),
            "{} left the home",
            path.display()
        );
        put(path, "{}");
    }
    assert_eq!(
        place_new(&m.root, "health-alerts.log"),
        m.state.join("logs/health-alerts.log")
    );
    assert_eq!(
        page_home(&m.root, &m.root.join("cache/pages/graph.html")),
        Some(m.cache.join("pages/graph.html")),
        "the legacy default spelling renders at the home"
    );

    let before = (m.stamps(), snapshot(&m.cache));
    migrate(&m.root, true);
    assert_eq!(
        (m.stamps(), snapshot(&m.cache)),
        before,
        "a second pass moves and parks nothing"
    );

    // An old binary's fresh copy waits: it never parks under its writer.
    put(&legacy.join("lead-drain.json"), "old binary");
    let receipt = migrate(&m.root, true);
    assert!(
        receipt
            .entries
            .iter()
            .any(|e| e.legacy.contains("lead-drain.json") && e.status.is_pending()),
        "{receipt:?}"
    );
    assert_eq!(m.stamps(), before.0);
    assert!(legacy.join("lead-drain.json").exists());
}

#[test]
fn a_failed_cross_volume_copy_leaves_the_source_whole_and_parks_nothing() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid takes no argument and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let m = Machine::new("class-copy");
    let source = m.root.join("cache/tree");
    put(&source.join("a"), "A");
    put(&source.join("nested/b"), "B");
    std::os::unix::fs::symlink("a", source.join("link")).unwrap();
    age_tree_for_class(&m.root.join("cache"));
    let chmod = |name: &str, mode: u32| {
        std::fs::set_permissions(source.join(name), std::fs::Permissions::from_mode(mode)).unwrap()
    };
    chmod("a", 0o640);
    chmod("nested/b", 0o000);
    let _copy = crate::state_layout_move::ForceCopy::new();

    for pass in 1..=2 {
        let receipt = migrate(&m.root, true);
        assert!(
            receipt
                .entries
                .iter()
                .any(|e| e.legacy.starts_with("tree") && matches!(e.status, Status::Refused(_))),
            "pass {pass}: {receipt:?}"
        );
        assert_eq!(std::fs::read(source.join("a")).unwrap(), b"A");
        assert!(
            source.join("nested/b").exists(),
            "pass {pass}: source whole"
        );
        assert!(
            std::fs::read_dir(&m.cache).map_or(true, |mut d| d.next().is_none()),
            "pass {pass}: no partial destination and no temp"
        );
        assert!(m.stamps().is_empty(), "pass {pass}: nothing parked");
    }

    chmod("nested/b", 0o600);
    migrate(&m.root, true);
    assert!(!source.exists(), "the whole copy removed its source");
    let moved = m.cache.join("tree");
    assert_eq!(std::fs::read(moved.join("nested/b")).unwrap(), b"B");
    assert_eq!(
        std::fs::read_link(moved.join("link")).unwrap(),
        Path::new("a")
    );
    let mode = std::fs::metadata(moved.join("a"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o640, "the copy keeps the mode");
}

#[test]
fn class_passes_move_the_default_root_and_leave_another_root_alone() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let m = Machine::new("class-roots");
    // A second root that shares HOME keeps cache and logs inside itself.
    let other = m.base.join("home/.fno-second");
    put(&other.join("logs/health-alerts.log"), "mine\n");
    put(&other.join("cache/corrections/cursors.json"), "{}");
    age_tree_for_class(&other);
    migrate(&other, true);
    assert!(
        !m.cache.exists() && !m.state.exists(),
        "no shared home changed"
    );
    assert_eq!(
        std::fs::read_to_string(place(&other, "health-alerts.log")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        place_in(&other, "corrections", "cursors.json"),
        other.join("cache/corrections/cursors.json")
    );
    assert!(other.join("cache/corrections/cursors.json").is_file());

    // A writer's launchd.out already in the root logs dir moves with the
    // class below; the legacy spelling stays a link after the pass.
    put(&m.root.join("logs/launchd.out"), "rows\n");

    // The default root's logs move, and the legacy spelling stays a link.
    // A new plist can write the home before this pass runs.
    put(&m.state.join("logs/new.out"), "new\n");
    let receipt = migrate(&m.root, true);
    let entry = receipt
        .entries
        .iter()
        .find(|e| e.legacy == "logs (logs-class)")
        .expect("logs entry in the receipt");
    assert!(matches!(entry.status, Status::Moved), "{:?}", entry.status);
    let meta = std::fs::symlink_metadata(m.root.join("logs")).unwrap();
    assert!(meta.file_type().is_symlink(), "legacy spelling is a link");
    for name in ["launchd.out", "new.out"] {
        // A writer spelling the legacy path keeps resolving through the link.
        assert!(m.root.join("logs").join(name).is_file(), "{name}");
    }
    let again = migrate(&m.root, true);
    assert!(again
        .entries
        .iter()
        .all(|e| e.legacy != "logs (logs-class)"));
}

#[test]
fn a_stamp_reverse_holds_and_every_dry_run_changes_no_byte() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let m = Machine::new("class-reverse");
    let old = [
        m.root.join("flight/a.json"),
        m.root.join("notify-signals.json"),
        m.root.join("ledger.md"),
        m.root.join("cache/benchmarks.json"),
        m.root.join("logs/launchd.out"),
    ];
    for path in &old {
        put(path, "kept\n");
    }
    age_tree_for_class(&m.root.join("cache"));
    // An aged verify record: the apply pass may clear it, a dry run may not.
    let parked = m.root.join("backups/state-root-migration/old");
    std::fs::create_dir_all(&parked).unwrap();
    rusqlite::Connection::open(parked.join("events.db"))
        .unwrap()
        .execute_batch("CREATE TABLE t (a); INSERT INTO t VALUES (1);")
        .unwrap();
    put(&parked.join("verify.tsv"), "t\t1\t-\n");
    age_tree_for_class(&parked.join("verify.tsv"));

    let untouched = snapshot(&m.base);
    migrate(&m.root, false);
    assert_eq!(snapshot(&m.base), untouched, "a forward dry run wrote");

    migrate(&m.root, true);
    for path in &old[..4] {
        assert!(!path.exists(), "{} moved", path.display());
    }
    let stamp = m.stamps().into_iter().find(|s| s != "old").unwrap();

    let applied = snapshot(&m.base);
    migrate_reverse(&m.root, &[stamp.clone()], false).unwrap();
    assert_eq!(snapshot(&m.base), applied, "a reverse dry run wrote");

    migrate_reverse(&m.root, &[stamp], true).unwrap();
    let logs = std::fs::symlink_metadata(m.root.join("logs")).unwrap();
    assert!(logs.is_dir(), "the link left and the folder is back");
    let receipt = migrate(&m.root, true);
    for path in &old {
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "kept\n",
            "{} survives the forward pass",
            path.display()
        );
    }
    for name in ["flight", "notify-signals.json", "ledger.md"] {
        let entry = receipt.entries.iter().find(|e| e.legacy == name).unwrap();
        assert_eq!(entry.status.word(), "held", "{entry:?}");
    }
    let held = snapshot(&m.base);
    migrate(&m.root, false);
    assert_eq!(snapshot(&m.base), held, "a dry run over a hold wrote");

    crate::state_layout_undo::release(&m.root, &["flight".to_string()]).unwrap();
    migrate(&m.root, true);
    assert!(!old[0].exists(), "a cleared hold lets the fold run");
}
