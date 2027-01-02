use super::*;

#[test]
fn the_demo_seed_mints_the_same_tail_on_every_call_and_differs_across_seeds() {
    let _lock = crate::claims::test_env_lock();
    let _guard = crate::claims::EnvVarGuard::set("FNO_DEMO_ID_SEED", "demo-seed-a");
    let a1 = mint_node_id_with_prefix(&Default::default(), &[], "ab", 8).unwrap();
    let a2 = mint_node_id_with_prefix(&Default::default(), &[], "ab", 8).unwrap();
    assert_eq!(a1, a2, "one seed, one tail: the frames compare reads it");
    assert!(a1.starts_with("ab-"));
    let _guard_b = crate::claims::EnvVarGuard::set("FNO_DEMO_ID_SEED", "demo-seed-b");
    let b = mint_node_id_with_prefix(&Default::default(), &[], "ab", 8).unwrap();
    assert_ne!(a1, b, "a distinct seed mints a distinct tail");
    // Unset: the mint returns to OS entropy, so two calls differ (a 64-bit
    // collision is not a thing a test waits on).
    let _unset = crate::claims::EnvVarGuard::unset("FNO_DEMO_ID_SEED");
    let r1 = mint_node_id_with_prefix(&Default::default(), &[], "ab", 8).unwrap();
    let r2 = mint_node_id_with_prefix(&Default::default(), &[], "ab", 8).unwrap();
    assert_ne!(r1, r2, "no seed, real entropy");
}

#[test]
fn unreadable_config_refuses_the_mint() {
    let _lock = crate::claims::test_env_lock();
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("broken.toml");
    std::fs::write(&cfg, "backlog.id_prefix = [ not toml").unwrap();
    let _guard = crate::claims::EnvVarGuard::set("FNO_CONFIG", cfg.to_str().unwrap());
    let err = mint_node_id(&Default::default()).unwrap_err();
    assert!(err.contains("node id mint refused"), "{err}");
    assert!(err.contains("broken.toml"), "{err}");
}

#[test]
fn a_docs_type_project_reads_its_work_map_type() {
    let _lock = crate::claims::test_env_lock();
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("cfg.toml");
    std::fs::write(
        &cfg,
        "[[work.workspaces.main.projects]]\nname = \"testdocs\"\npath = \"/tmp/testdocs\"\ntype = \"docs\"\n\n[[work.workspaces.main.projects]]\nname = \"testcode\"\npath = \"/tmp/testcode\"\ntype = \"backend\"\n",
    )
    .unwrap();
    let _guard = crate::claims::EnvVarGuard::set("FNO_CONFIG", cfg.to_str().unwrap());
    assert_eq!(project_type("testdocs").as_deref(), Some("docs"));
    assert_eq!(project_type("testcode").as_deref(), Some("backend"));
    assert_eq!(project_type("no-such-project-here"), None);
}

#[test]
fn the_receipt_carries_the_number_only_when_minted() {
    let hash_only = Born {
        id: "x-aaaa".into(),
        reused: None,
        number: None,
    };
    assert!(receipt_json(&hash_only, "t").get("number").is_none());
    let minted = Born {
        id: "x-aaaa".into(),
        reused: None,
        number: Some("x-5555".into()),
    };
    assert_eq!(receipt_json(&minted, "t")["number"], "x-5555");
}

/// The intake stamp's both arms: a caller whose canonical repo
/// root matches a work-map entry's repo stamps the CONFIGURED checkout;
/// no match keeps the caller root.
#[test]
fn the_default_arm_stamps_the_configured_checkout_on_a_repo_match() {
    let pairs = vec![
        ("footnote".to_string(), "/repo/footnote".to_string()),
        ("web".to_string(), "/other/web".to_string()),
    ];
    let repo_of = |p: &Path| {
        if p.starts_with("/repo") {
            Some(PathBuf::from("/repo"))
        } else {
            p.starts_with("/other").then(|| PathBuf::from("/other"))
        }
    };
    // The filer stood in a retired clone of the same repo.
    let got = configured_checkout_for_in(Some(PathBuf::from("/repo")), &pairs, &repo_of);
    assert_eq!(
        got,
        Some(("footnote".to_string(), "/repo/footnote".to_string())),
        "a repo match stamps the configured checkout"
    );
    // A caller inside the configured checkout itself: unchanged.
    let got = configured_checkout_for_in(Some(PathBuf::from("/repo")), &pairs, &repo_of);
    assert_eq!(
        got,
        Some(("footnote".to_string(), "/repo/footnote".to_string()))
    );
    // No repo identity at all (missing checkout, bare dir): the caller
    // root stays.
    let got = configured_checkout_for_in(None, &pairs, &repo_of);
    assert_eq!(got, None);
}

#[test]
fn a_per_create_prefix_parses_and_the_mint_gate_refuses_a_bad_word() {
    let tail: Vec<String> = ["fix the gate", "--prefix", "Go"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let parsed = match parse(&tail) {
        ParsedAdd::Args(args) => args,
        ParsedAdd::Refusal { message, .. } => panic!("parse refused: {message}"),
        ParsedAdd::Help => panic!("help"),
    };
    assert_eq!(parsed.prefix.as_deref(), Some("go"));
    assert!(
        !node_ref::valid_prefix_word("Bad-Prefix"),
        "the word gate holds the id shape"
    );
    assert!(node_ref::valid_prefix_word("abcdefg"), "7 chars pass");
    assert!(!node_ref::valid_prefix_word("abcdefgh"), "8 chars refuse");
    assert!(
        node_ref::is_wellformed_node_id("abcdefgh-1a2b"),
        "an 8-char legacy id still resolves"
    );
    let long = mint_node_id_prefixed(&Default::default(), "abcdefgh").unwrap_err();
    assert!(long.contains("up to 7"), "{long}");
    let mint = mint_node_id_prefixed(&Default::default(), "Bad-Prefix").unwrap_err();
    assert!(mint.contains("invalid prefix"), "{mint}");
}

#[test]
fn sequential_mode_names_every_other_project_on_its_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("graph.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TABLE nodes (id TEXT, project TEXT);
                 INSERT INTO nodes VALUES ('t-aaaa','mine'),('t-bbbb','etl'),
                 ('t-cccc','web'),('tx-dddd','other'),('t-eeee',NULL);",
        )
        .unwrap();
    assert_eq!(sequential_prefix_owners(&db, "t-", "mine"), ["etl", "web"]);
    assert!(sequential_prefix_owners(&db, "tx", "other").is_empty());
}

#[test]
fn an_unreadable_pool_is_set_aside_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    record_id_tombstone_in(dir.path(), "x-1111");
    let pool = dir.path().join("db/id-tombstones.json");
    std::fs::write(&pool, b"[\"x-1111\",\"x-22").unwrap();
    record_id_tombstone_in(dir.path(), "x-3333");
    let kept = std::fs::read(dir.path().join("db/id-tombstones.json.corrupt")).unwrap();
    assert_eq!(
        kept, b"[\"x-1111\",\"x-22",
        "the damaged bytes stay for repair"
    );
    assert!(load_id_tombstones_in(dir.path()).contains("x-3333"));
}

#[test]
fn tombstone_round_trip_and_mint_exclusion() {
    let dir = tempfile::tempdir().unwrap();
    record_id_tombstone_in(dir.path(), "x-6666");
    record_id_tombstone_in(dir.path(), "x-6666");
    record_id_tombstone_in(dir.path(), "x-7777");
    let loaded = load_id_tombstones_in(dir.path());
    assert_eq!(
        loaded,
        std::collections::BTreeSet::from(["x-6666".to_string(), "x-7777".to_string()])
    );
    // The pool lives under db/ now: the legacy top-level spelling stays
    // untouched and the db/ copy holds the pool.
    assert!(dir.path().join("db/id-tombstones.json").exists());
    assert!(!dir.path().join("id-tombstones.json").exists());
    // A legacy file a not-yet-migrated root still holds reads as a
    // fallback, and a record writes only the db/ copy.
    std::fs::write(dir.path().join("id-tombstones.json"), b"[\"x-8888\"]").unwrap();
    let loaded = load_id_tombstones_in(dir.path());
    assert_eq!(
        loaded,
        std::collections::BTreeSet::from([
            "x-6666".to_string(),
            "x-7777".to_string(),
            "x-8888".to_string()
        ])
    );
    record_id_tombstone_in(dir.path(), "x-9999");
    let db_copy = std::fs::read_to_string(dir.path().join("db/id-tombstones.json")).unwrap();
    for id in ["x-6666", "x-7777", "x-8888", "x-9999"] {
        assert!(db_copy.contains(id), "the db/ copy holds {id}");
    }
    let legacy_bytes = std::fs::read(dir.path().join("id-tombstones.json")).unwrap();
    assert_eq!(
        legacy_bytes, b"[\"x-8888\"]",
        "the legacy bytes are unchanged"
    );
    // The exclusion gate is deterministic only at saturation: with every
    // id of the width excluded, the mint must refuse rather than emit a
    // colliding id.
    let all: std::collections::BTreeSet<String> =
        (0..=0xffff).map(|i| format!("x-{i:04x}")).collect();
    let err =
        mint_node_id_with_prefix(&std::collections::BTreeSet::new(), &[&all], "x", 4).unwrap_err();
    assert!(err.contains("exhaustion"), "mint refused: {err}");
}

#[test]
fn mint_refuses_when_the_legacy_archive_db_holds_every_id() {
    // The exclusion gate is deterministic only at saturation: with every
    // id of the width held only in the archive db, the mint must refuse
    // rather than emit an id a dead node already carries.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("db")).unwrap();
    let conn = rusqlite::Connection::open(dir.path().join("db/graph-archive.db")).unwrap();
    let mut batch = String::from(
        "CREATE TABLE entries (\
                 id TEXT PRIMARY KEY, ordinal INTEGER NOT NULL, row TEXT NOT NULL);\nBEGIN;\n",
    );
    for i in 0..=0xffff {
        batch.push_str(&format!(
            "INSERT INTO entries VALUES ('x-{i:04x}', {i}, '{{}}');\n"
        ));
    }
    batch.push_str("COMMIT;");
    conn.execute_batch(&batch).unwrap();
    drop(conn);
    let pool = archived_id_pool_in(dir.path());
    assert_eq!(pool.len(), 0x1_0000);
    let err =
        mint_node_id_with_prefix(&std::collections::BTreeSet::new(), &[&pool], "x", 4).unwrap_err();
    assert!(err.contains("exhaustion"), "mint refused: {err}");
}

#[test]
fn a_minted_tail_never_reads_as_a_node_number() {
    // At width 4 about 15% of the space is all-digit tails, so 10,000
    // draws meet the guard many times; every returned id keeps a letter.
    for _ in 0..10_000 {
        let id = mint_node_id_with_prefix(&std::collections::BTreeSet::new(), &[], "x", 4).unwrap();
        assert!(
            id[2..].bytes().any(|b| matches!(b, b'a'..=b'f')),
            "minted an all-digit tail: {id}"
        );
    }
    // Every letter-bearing id excluded, only all-digit tails remain:
    // the mint must refuse rather than return one.
    let letter_bearing: std::collections::BTreeSet<String> = (0..=0xffff)
        .map(|i| format!("x-{i:04x}"))
        .filter(|id| id[2..].bytes().any(|b| matches!(b, b'a'..=b'f')))
        .collect();
    let err = mint_node_id_with_prefix(
        &std::collections::BTreeSet::new(),
        &[&letter_bearing],
        "x",
        4,
    )
    .unwrap_err();
    assert!(err.contains("exhaustion"), "mint refused: {err}");
}

#[test]
fn a_user_action_node_without_a_runbook_path_refuses() {
    let tmp = tempfile::tempdir().unwrap();
    let runbook = tmp.path().join("docs/runbook.md");
    std::fs::create_dir_all(runbook.parent().unwrap()).unwrap();
    std::fs::write(&runbook, "steps").unwrap();
    let _guard = crate::claims::EnvVarGuard::set("FNO_REPO_ROOT", tmp.path().to_str().unwrap());
    // A #jc node citing no path: refused.
    let none: &[String] = &[];
    assert!(
        refuse_unrunbooked_user_node("record the demo #jc", Some("do the thing"), none).is_err()
    );
    // Assigned to the user by tag, no #jc and no path: refused.
    let user_only = ["user-only".to_string()];
    assert!(refuse_unrunbooked_user_node("record the demo", Some("do it"), &user_only).is_err());
    // A #jc node citing the existing runbook: passes.
    assert!(refuse_unrunbooked_user_node(
        "record the demo #jc",
        Some("steps live in docs/runbook.md"),
        none,
    )
    .is_ok());
    // A #jc node citing a path that does not exist: refused.
    assert!(refuse_unrunbooked_user_node(
        "record the demo #jc",
        Some("steps live in docs/missing.md"),
        none,
    )
    .is_err());
    // A plain node without the marker: never gated.
    assert!(refuse_unrunbooked_user_node("internal refactor", Some("no marker"), none).is_ok());
}

#[test]
fn a_tombstoned_id_is_never_minted() {
    // Width 1 leaves six candidates (a-f; an all-digit tail is never minted).
    // Tombstone a-e: every id the mint returns must be the one free candidate.
    // A refusal is also correct, so the test asserts only what a success means.
    let tombstoned: std::collections::BTreeSet<String> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|c| format!("x-{c}"))
        .collect();
    let minted: Vec<String> = (0..200)
        .filter_map(|_| {
            mint_node_id_with_prefix(&std::collections::BTreeSet::new(), &[&tombstoned], "x", 1)
                .ok()
        })
        .collect();
    assert!(
        !minted.is_empty(),
        "the free candidate mints in some attempt"
    );
    assert!(
        minted.iter().all(|id| id == "x-f"),
        "a tombstoned id was minted: {minted:?}"
    );
}

#[test]
fn concurrent_tombstone_records_keep_every_id() {
    // Eight writers, ten ids each, on one state dir. Each write reads the
    // pool, so an unlocked read-modify-write would drop ids on contention.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let writers: Vec<_> = (0..8)
        .map(|t| {
            let root = root.clone();
            std::thread::spawn(move || {
                for i in 0..10 {
                    record_id_tombstone_in(&root, &format!("x-{t:x}{i:03}"));
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    let loaded = load_id_tombstones_in(dir.path());
    assert_eq!(loaded.len(), 80, "every concurrent id survives: {loaded:?}");
}

#[test]
fn idea_prechecks_refuse_a_bad_audience_before_any_prior_work_read() {
    let parse = |extra: &[&str]| {
        let mut tail: Vec<String> = ["a title", "--why", "the goal behind it"]
            .map(String::from)
            .to_vec();
        tail.extend(extra.iter().map(|s| s.to_string()));
        match parse_idea(&tail) {
            ParsedIdea::Args(a) => a.add,
            _ => panic!("tail must parse to args"),
        }
    };
    let mut machine = vec!["machine finding".to_string()];
    machine.extend(machine_filing_args("repair the observed failure"));
    match parse_idea(&machine) {
        ParsedIdea::Args(args) => {
            assert!(check_filing_flags(&args.add).is_ok());
            assert!(!requires_epic_answer(&args.add, true));
            assert!(args.add.no_epic.is_none(), "machine orphans stay visible");
            let ordinary = AddArgs {
                machine_filing: false,
                ..args.add
            };
            assert!(requires_epic_answer(&ordinary, true));
            assert!(!requires_epic_answer(&ordinary, false));
        }
        _ => panic!("machine filing facts must parse"),
    }
    let bad = parse(&["--audience", "user"]);
    assert!(check_filing_flags(&bad).is_ok());
    let r = check_audience_word(&bad).unwrap_err();
    assert_eq!(r.exit, 1);
    assert!(r.message.contains("not an audience"), "{}", r.message);
    assert!(check_audience_word(&parse(&["--audience", "internal"])).is_ok());
    assert!(check_audience_word(&parse(&["--audience", "ask"])).is_ok());
    assert!(check_filing_flags(&parse(&["--priority", "p9"])).is_err());
    assert_eq!(flag_name("--scope"), Some("--audience"), "the alias parses");
    let answer = parse(&["--no-epic", "  independent maintenance  "]);
    assert_eq!(answer.no_epic.as_deref(), Some("independent maintenance"));
    assert!(check_filing_flags(&answer).is_ok());
    for extra in [
        vec!["--no-epic", "tiny"],
        vec!["--no-epic", "independent maintenance", "--parent", "x-epic"],
    ] {
        let refusal = check_filing_flags(&parse(&extra)).unwrap_err();
        assert_eq!(refusal.exit, 2);
        assert!(refusal.message.contains("--no-epic"));
    }
    // A folder with no scope table is a user's project: who and why are
    // filled, and the filing passes. This checkout carries the table, so
    // nothing is filled there.
    let bare = || {
        let mut args = parse(&["--priority", "p2"]);
        args.why = None;
        args
    };
    let outside = tempfile::tempdir().unwrap();
    let mut args = bare();
    assume_record_fields(&mut args, outside.path());
    assert_eq!(args.audience.as_deref(), Some("internal"));
    assert!(check_filing_flags(&args).is_ok());
    let mut args = bare();
    assume_record_fields(&mut args, Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(args.why.is_none() && args.audience.is_none());
    assert!(check_filing_flags(&args).is_err());
}

#[test]
fn a_placeholder_why_is_refused_and_a_phrase_is_admitted() {
    for stub in ["s", "w", "  s  ", "tbd", "todo", "n/a", "", "       "] {
        let m = why_text_refusal("--why", stub).unwrap_or_else(|| panic!("`{stub}` must refuse"));
        assert!(m.contains("too short"), "{m}");
        assert!(m.contains("minimum 8"), "{m}");
    }
    assert!(why_text_refusal("why=", "s")
        .unwrap()
        .starts_with("Error: why= `s`"));
    assert_eq!(why_text_refusal("--why", "the goal"), None);
    assert_eq!(why_text_refusal("--why", "  fix the CI  "), None);
}

#[test]
fn a_plan_claims_its_id_by_frontmatter_and_by_file_name() {
    let dir = std::env::temp_dir().join(format!("plan-ids-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("20260720-merged-wording-x-ccfa.md"),
        "no frontmatter\n",
    )
    .unwrap();
    std::fs::write(dir.join("plain.md"), "---\nclaims: x-beef\n---\n").unwrap();
    let ids = plan_frontmatter_ids_in(&dir);
    assert!(ids.contains("x-ccfa"), "{ids:?}");
    assert!(ids.contains("x-beef"), "{ids:?}");
    assert_eq!(id_from_plan_file_name(Path::new("notes.md")), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn printed_idea_command_keeps_flags_and_carries_stdin_details() {
    let typed: Vec<String> = [
        "A b",
        "--why",
        "it's the goal",
        "-p",
        "p1",
        "--details-file",
        "-",
        "--peer",
        "x-1",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(
        idea_command(
            &typed,
            WAVE_DROPS,
            Some("two\nlines"),
            &["--wave-of", "x-2"]
        ),
        "fno backlog idea 'A b' --why 'it'\\''s the goal' --details 'two\nlines' --wave-of x-2"
    );
}
