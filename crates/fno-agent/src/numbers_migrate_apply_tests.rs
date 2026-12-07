use super::*;

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn the_rewrite_takes_mapped_keys_and_copies_and_leaves_glued_and_unmapped_text() {
    let m = map(&[("d-aff1a9b5", "D3478"), ("q-0000beef", "Q87")]);
    assert_eq!(
        rewrite(
            &m,
            "law-d-aff1a9b5 answers q-0000beef@mac2, see (d-aff1a9b5)."
        ),
        "law-D3478 answers Q87, see (D3478)."
    );
    // A sha tail, a longer hex run and an unmapped key are not retired keys.
    for text in ["abd-aff1a9b5", "d-aff1a9b5c", "d-00000001 stays"] {
        assert_eq!(rewrite(&m, text), text);
    }
    assert!(matches!(rewrite(&m, "no key here"), Cow::Borrowed(_)));
}

#[test]
fn an_event_row_takes_its_new_line_and_hash_a_repeat_goes_and_rollback_restores_both() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("questions.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
            "CREATE TABLE events (seq INTEGER PRIMARY KEY, row_hash BLOB UNIQUE NOT NULL, line TEXT NOT NULL)",
        )
        .unwrap();
    let lines = [
        r#"{"question_id":"q-0000beef"}"#,
        r#"{"question_id":"q-0000beef@mac2"}"#,
        r#"{"other":"x"}"#,
    ];
    for line in lines {
        conn.execute(
            "INSERT INTO events (row_hash, line) VALUES (?1, ?2)",
            params![sha(line.as_bytes()), line],
        )
        .unwrap();
    }
    let m = map(&[("q-0000beef", "D12")]);
    let mut run = Apply {
        map: &m,
        log: Log::open(&dir.path().join("backup")).unwrap(),
        tally: Tally::default(),
    };
    run.events(&db).unwrap();
    let read = |c: &Connection| -> Vec<String> {
        let mut s = c.prepare("SELECT line FROM events ORDER BY seq").unwrap();
        let rows = s.query_map([], |r| r.get(0)).unwrap();
        rows.flatten().collect()
    };
    assert_eq!(
        read(&conn),
        [r#"{"question_id":"D12"}"#, r#"{"other":"x"}"#]
    );
    let hash: Vec<u8> = conn
        .query_row("SELECT row_hash FROM events WHERE seq = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(hash, sha(br#"{"question_id":"D12"}"#));
    assert_eq!((run.tally.event_rows, run.tally.duplicates), (1, 1));
    assert!(undo_all(run.log.entries).is_empty());
    assert_eq!(read(&conn), lines);
}

#[test]
fn numbers_rekey_to_their_labels_drop_a_second_number_and_roll_back() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("graph.db");
    let conn = super::super::super::open_write_at(&db).unwrap();
    mint_local(&conn, "q-0000b001", "r2d2", "h").unwrap(); // D1
    mint_local(&conn, "d-0000c001", "r2d2", "h").unwrap(); // D2, an answer of D1
    mint_local(&conn, "q-0000b001", "100.75.150.88", "h").unwrap();
    let m = map(&[("q-0000b001", "D1"), ("d-0000c001", "D1")]);
    let mut run = Apply {
        map: &m,
        log: Log::open(&dir.path().join("backup")).unwrap(),
        tally: Tally::default(),
    };
    run.numbers(&db, "r2d2").unwrap();
    let keys = |c: &Connection| -> Vec<String> {
        let mut s = c
            .prepare("SELECT store || ':' || key FROM fno_numbers ORDER BY store, num")
            .unwrap();
        let rows = s.query_map([], |r| r.get(0)).unwrap();
        rows.flatten().collect()
    };
    assert_eq!(keys(&conn), ["r2d2:D1"]);
    // A retired hex that comes back reads as its number and mints nothing.
    assert_eq!(
        super::super::super::resolve_in(Some(&conn), 'd', "d-0000c001", "r2d2").as_deref(),
        Some("D1")
    );
    assert!(super::super::super::unnumbered(&conn, vec!["q-0000b001".into()], "r2d2").is_empty());
    assert!(undo_all(run.log.entries).is_empty());
    assert_eq!(
        keys(&conn),
        [
            "100.75.150.88:q-0000b001",
            "r2d2:q-0000b001",
            "r2d2:d-0000c001"
        ]
    );

    // A moved decision that changed after apply stays under its number.
    let graph = dir.path().join("board").join("graph.json");
    std::fs::create_dir_all(dir.path().join("board")).unwrap();
    let board = crate::backlog::open(&graph).unwrap();
    let event = json!({"ts": "2026-11-21T00:00:00Z", "type": "operator_decision",
            "source": "test", "data": {"decision_id": "D7", "decision": "edited after apply"}});
    crate::backlog::decisions::insert_event(&board, &event).unwrap();
    let left = undo_all(vec![Undo::Moved {
        graph,
        from: "d-0000c007".into(),
        to: "D7".into(),
        before: "{}".into(),
        after: "what apply wrote".into(),
    }]);
    assert_eq!(left.len(), 1, "{left:?}");
    let kept: i64 = board
        .query_row(
            "SELECT count(*) FROM decisions WHERE event_id = 'D7'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, 1, "rollback deleted a decision it could not restore");
}

#[test]
fn a_file_rewrite_renames_a_keyed_page_and_rollback_puts_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("q-0000beef.md");
    std::fs::write(&page, "question_id: q-0000beef\n").unwrap();
    let m = map(&[("q-0000beef", "D12")]);
    let mut run = Apply {
        map: &m,
        log: Log::open(&dir.path().join("backup")).unwrap(),
        tally: Tally::default(),
    };
    run.file(&page, true).unwrap();
    let moved = dir.path().join("D12.md");
    assert_eq!(
        std::fs::read_to_string(&moved).unwrap(),
        "question_id: D12\n"
    );
    assert!(!page.exists());
    assert!(undo_all(run.log.entries).is_empty());
    assert_eq!(
        std::fs::read_to_string(&page).unwrap(),
        "question_id: q-0000beef\n"
    );
    assert!(!moved.exists());

    // A page written at the old name after apply is never overwritten.
    std::fs::write(&moved, "apply wrote this").unwrap();
    std::fs::write(&page, "written after apply").unwrap();
    let backup = dir.path().join("before.md");
    std::fs::write(&backup, "before apply").unwrap();
    let left = undo_all(vec![Undo::File {
        from: page.clone(),
        to: moved.clone(),
        backup,
        after: sha_hex(b"apply wrote this"),
    }]);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(
        std::fs::read_to_string(&page).unwrap(),
        "written after apply"
    );
    assert!(moved.exists());
}

/// The child of the two-project test: the real command twice, each run
/// against the seeded store its env names, never a live one. The parent
/// hands over project-a's env and cwd; the second run moves to the
/// sibling project the way an operator would.
#[test]
#[ignore = "spawned with a seeded FNO_HOME by the two-project vault test"]
fn migrate_ids_two_project_apply_child() {
    let code = super::super::run(&["--apply".to_string()]);
    eprintln!("child: apply from project-a exited {code}");
    assert_eq!(code, 0);
    // The backup dir stamps at second resolution; keep the two applies
    // in distinct dirs.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let sibling = std::env::current_dir()
        .unwrap()
        .parent()
        .unwrap()
        .join("project-b");
    std::env::set_var("FNO_CONFIG", sibling.join(".fno/config.toml"));
    std::env::set_current_dir(&sibling).unwrap();
    let code = super::super::run(&["--apply".to_string()]);
    eprintln!("child: apply from project-b exited {code}");
    assert_eq!(code, 0);
}

#[test]
fn a_second_apply_from_another_project_rewrites_that_projects_vault() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("fno-home");
    let (proj_a, proj_b) = (root.path().join("project-a"), root.path().join("project-b"));
    let (vault_a, vault_b) = (root.path().join("vault-a"), root.path().join("vault-b"));
    for (proj, vault) in [(&proj_a, &vault_a), (&proj_b, &vault_b)] {
        std::fs::create_dir_all(proj.join(".fno")).unwrap();
        std::fs::create_dir_all(vault).unwrap();
        std::fs::write(
            proj.join(".fno/config.toml"),
            format!(
                "[obsidian]\nenabled = true\nvault = \"{}\"\n",
                vault.display()
            ),
        )
        .unwrap();
    }
    let conn = super::super::super::open_write_at(&home.join("db").join("graph.db")).unwrap();
    for key in ["d-0000feed", "q-0000beef"] {
        mint_local(&conn, key, "local", "h").unwrap();
    }
    drop(conn);
    // The backlog schema comes up with the store, so the decision index
    // the command reads finds its tables.
    drop(crate::backlog::open(&home.join("graph.json")).unwrap());
    let keyed_page = "ruled by q-0000beef@mac2, see d-0000feed\n";
    std::fs::write(vault_a.join("q-0000beef.md"), keyed_page).unwrap();
    std::fs::write(vault_a.join("ruling.md"), "d-0000feed holds it\n").unwrap();
    std::fs::write(vault_b.join("q-0000beef.md"), keyed_page).unwrap();
    std::fs::write(vault_b.join("notes.md"), "see d-0000feed for the ruling\n").unwrap();

    // The child carries its own FNO_HOME, HOME, FNO_CONFIG, spaces dir,
    // events journal and agents home, so no ambient or shared-sandbox
    // store is ever a candidate. FNO_AGENT_HOME is the load-bearing pin:
    // the attention projection the beat sweeps reads the question
    // journals beside the agents home's parent dir, and the CI job
    // exports FNO_AGENT_HOME into a per-runner sandbox whose journals
    // concurrent fixture tests append to. HOME pins the fallback the
    // same way. The filter names the full test path: --exact matches
    // nothing on a bare function name, and a child that ran nothing
    // still exits 0.
    let exe = std::env::current_exe().unwrap();
    let mut cmd = std::process::Command::new(&exe);
    cmd.args([
        "--exact",
        "numbers::migrate::apply::tests::migrate_ids_two_project_apply_child",
        "--ignored",
    ])
    .env("FNO_HOME", &home)
    .env("FNO_STATE_DIR", &home)
    .env("HOME", root.path())
    .env("FNO_AGENT_HOME", root.path().join("agent-home"))
    .env("FNO_CONFIG", proj_a.join(".fno/config.toml"))
    .env("FNO_SPACES_DIR", root.path().join("spaces"))
    .env("FNO_EVENTS_PATH", root.path().join("events.jsonl"))
    .env_remove("FNO_STATE_DIR")
    .current_dir(&proj_a);
    let out = crate::bounded_cmd::output_with_timeout_result(cmd, 600).unwrap();
    assert!(
        out.status.success(),
        "the two-project child failed:\n-- child stdout --\n{}\n-- child stderr --\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "the child matched no test:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );

    let db = home.join("db").join("graph.db");
    let stored = stored_map(&db).unwrap();
    assert_eq!(stored.len(), 2, "{stored:?}");
    let d_label = stored.get("d-0000feed").unwrap();
    let q_label = stored.get("q-0000beef").unwrap();
    for (vault, plain) in [(&vault_a, "ruling.md"), (&vault_b, "notes.md")] {
        let moved = vault.join(format!("{q_label}.md"));
        let page = std::fs::read_to_string(&moved).unwrap();
        assert!(page.contains(d_label) && page.contains(q_label), "{page:?}");
        assert!(!page.contains("d-0000feed") && !page.contains("q-0000beef"));
        assert!(!vault.join("q-0000beef.md").exists());
        let other = std::fs::read_to_string(vault.join(plain)).unwrap();
        assert!(other.contains(d_label), "{other:?}");
        assert!(!other.contains("d-0000feed"));
    }

    // The second run's undo log: one file entry per changed page.
    let backups = home.join("db").join("backups");
    let mut dirs: Vec<std::path::PathBuf> = std::fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    dirs.sort();
    assert_eq!(dirs.len(), 2, "one backup dir per apply: {dirs:?}");
    let undo = std::fs::read_to_string(dirs.last().unwrap().join("undo.jsonl")).unwrap();
    let entries: Vec<Value> = undo
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(entries.len(), 2, "two pages changed: {undo:?}");
    for entry in &entries {
        assert_eq!(entry["op"].as_str(), Some("file"), "{entry:?}");
        let to = PathBuf::from(entry["to"].as_str().unwrap());
        assert!(to.starts_with(&vault_b), "{to:?}");
        assert!(to.is_file(), "{to:?}");
    }
}

fn node_with_decision(graph: &Path, title: &str) -> Connection {
    let board = crate::backlog::open(graph).unwrap();
    board
        .execute(
            "INSERT INTO nodes (id, ordinal, slug, title, kind, status, priority) \
                 VALUES ('x-1', 1, 'x-1', ?1, 'task', 'idea', 'p2')",
            [title],
        )
        .unwrap();
    let event = json!({"ts": "2026-11-24T00:00:00Z", "type": "operator_decision",
            "source": "test", "data": {"decision_id": "d-0000c007", "decision": "kept", "subject": "x-1"}});
    crate::backlog::decisions::record(&board, &event).unwrap();
    board
}

/// The 2026-11-24 stop: a peer retitles a node between this machine's
/// sync and its apply. The primary refuses the stale batch and takes the
/// node's rows back; the next pass rewrites the peer's title and lands.
/// The rollback then puts the primary back on the hex key, nothing left.
#[test]
fn an_apply_a_peer_wrote_under_lands_on_the_primary_and_rolls_back_clean() {
    use crate::backlog_share::{flush, route_to_primary, seed, sync};
    let primary = crate::store_remote::test_primary::start();
    let on = |graph: &Path| {
        route_to_primary(Some((
            primary.remote.clone(),
            crate::backlog::database_path(graph),
        )))
    };
    let (a_dir, b_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (a, b) = (
        a_dir.path().join("graph.json"),
        b_dir.path().join("graph.json"),
    );
    drop(crate::backlog::open(&a).unwrap());
    drop(crate::backlog::open(&b).unwrap());
    on(&a);
    seed(&a).unwrap();
    drop(node_with_decision(&a, "cites d-0000c007"));
    flush(&a).unwrap();
    on(&b);
    sync(&b).unwrap();
    crate::backlog::open(&b)
        .unwrap()
        .execute(
            "UPDATE nodes SET title = 'b cites d-0000c007 too' WHERE id = 'x-1'",
            [],
        )
        .unwrap();
    flush(&b).unwrap();

    on(&a);
    let m = map(&[("d-0000c007", "D7")]);
    let dir = tempfile::tempdir().unwrap();
    let mut run = Apply {
        map: &m,
        log: Log::open(dir.path()).unwrap(),
        tally: Tally::default(),
    };
    run.backlog(&a).unwrap();
    let read = || -> (String, String, String) {
        primary
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT (SELECT title FROM nodes WHERE id = 'x-1'), \
                     (SELECT group_concat(event_id) FROM node_decisions WHERE node_id = 'x-1'), \
                     (SELECT group_concat(event_id) FROM decisions)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    };
    let landed = ("b cites D7 too".to_string(), "D7".into(), "D7".into());
    assert_eq!(read(), landed);

    let left = undo_all(run.log.entries);
    assert!(left.is_empty(), "{left:?}");
    let hex = "d-0000c007".to_string();
    assert_eq!(read(), ("b cites d-0000c007 too".into(), hex.clone(), hex));
    route_to_primary(None);
}

/// The leftover shape the stopped apply left on 25 decisions: the node
/// joined under both keys, and a cell the take-back already put back.
/// Rollback ends on the hex key alone and names nothing.
#[test]
fn a_rollback_over_a_node_joined_under_both_keys_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let board = node_with_decision(&graph, "cites d-0000c007");
    let before: String = board
        .query_row(
            "SELECT data FROM decisions WHERE event_id = 'd-0000c007'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let after = before.replace("kept", "kept, numbered");
    crate::backlog::decisions::copy_under_key(&board, "d-0000c007", "D7", &after).unwrap();
    board
        .execute(
            "INSERT INTO node_decisions (node_id, event_id, seq) VALUES ('x-1', 'd-0000c007', 9)",
            [],
        )
        .unwrap();
    let rowid: i64 = board
        .query_row("SELECT rowid FROM nodes WHERE id = 'x-1'", [], |r| r.get(0))
        .unwrap();
    let left = undo_all(vec![
        Undo::Moved {
            graph: graph.clone(),
            from: "d-0000c007".into(),
            to: "D7".into(),
            before,
            after,
        },
        Undo::Cell {
            db: crate::backlog::database_path(&graph),
            table: "nodes".into(),
            column: "title".into(),
            rowid,
            before: "cites d-0000c007".into(),
            after: "cites D7".into(),
        },
    ]);
    assert!(left.is_empty(), "{left:?}");
    let (joins, decisions): (String, String) = board
        .query_row(
            "SELECT (SELECT group_concat(event_id) FROM node_decisions), \
                 (SELECT group_concat(event_id) FROM decisions)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        (joins.as_str(), decisions.as_str()),
        ("d-0000c007", "d-0000c007")
    );
}
