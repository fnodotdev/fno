use super::*;

#[test]
fn add_pr_status_requires_the_add_op_and_a_known_word() {
    // AC5: --add-pr-status rides additional_prs+=; alone, or with a word
    // outside merged|open|closed, the derive refuses before any write.
    let argv: Vec<String> = ["x-aaaa1111", "--add-pr-status", "merged"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let args = match UpdateArgs::parse(&argv) {
        ParsedUpdate::Args(args) => args,
        ParsedUpdate::Refusal { message, .. } => panic!("parse refused: {message}"),
    };
    let err = derive_pr_links(&args, None, Path::new(".")).unwrap_err();
    assert!(
        err.message.contains("require additional_prs+="),
        "{}",
        err.message
    );
    let argv: Vec<String> = [
        "x-aaaa1111",
        "additional_prs+=244",
        "--add-pr-status",
        "exploded",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let args = match UpdateArgs::parse(&argv) {
        ParsedUpdate::Args(args) => args,
        ParsedUpdate::Refusal { message, .. } => panic!("parse refused: {message}"),
    };
    let err = derive_pr_links(&args, None, Path::new(".")).unwrap_err();
    assert!(
        err.message
            .contains("--add-pr-status takes merged, open or closed"),
        "{}",
        err.message
    );
}

#[test]
fn an_unknown_flag_refuses_with_the_retired_message() {
    let retired: Vec<String> = ["x-aaaa1111", "--completed", "yes"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let message = match UpdateArgs::parse(&retired) {
        ParsedUpdate::Args(_) => panic!("retired flag must refuse"),
        ParsedUpdate::Refusal { message, exit } => {
            assert_eq!(exit, 2);
            message
        }
    };
    assert_eq!(
        message,
        "Error: no such option: --completed. \
             `fno backlog update` carries one door per call: --status, --leave, \
             and repeatable --set field=value (legacy one-flag-per-field \
             spellings are retired)."
    );
    let title: Vec<String> = ["x-aaaa1111", "--title", "T"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    match UpdateArgs::parse(&title) {
        ParsedUpdate::Args(_) => panic!("a retired flag must refuse"),
        ParsedUpdate::Refusal { message, exit } => {
            assert_eq!(exit, 2);
            assert_eq!(message, "Error: --title is retired. Use title=<value>.");
        }
    }
    // Every table row is a flag spelling and refuses with its own form,
    // value or not: the table check runs before the value is read.
    for (flag, form) in update_ops::RETIRED_FLAGS {
        assert!(flag.starts_with('-'), "{flag}");
        let tail: Vec<String> = ["x-aaaa1111", flag].iter().map(|s| s.to_string()).collect();
        match UpdateArgs::parse(&tail) {
            ParsedUpdate::Args(_) => panic!("{flag} must refuse"),
            ParsedUpdate::Refusal { message, exit } => {
                assert_eq!(exit, 2);
                assert_eq!(message, format!("Error: {flag} is retired. Use {form}."));
            }
        }
    }
}

#[test]
fn an_audience_token_reaches_the_audience_field() {
    let argv: Vec<String> = [
        "x-aaaa1111",
        "audience=internal",
        "why=the customer changed",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let args = match UpdateArgs::parse(&argv) {
        ParsedUpdate::Args(a) => a,
        ParsedUpdate::Refusal { message, .. } => panic!("audience= must parse: {message}"),
    };
    assert_eq!(args.audience.as_deref(), Some("internal"));
    // The apply path on a node with an empty audience stores the value.
    let mut rows = vec![serde_json::json!({
        "id": "x-aaaa1111", "slug": "aaaa1111", "title": "t",
        "project": "fno", "audience": ""
    })];
    let pr = DerivedPr {
        pr_number: None,
        pr_url: None,
        add_pr_url: None,
        clearing_number: false,
    };
    apply_mutators(&mut rows, 0, &args, None, false, None, None, &pr)
        .unwrap_or_else(|_| panic!("audience=internal must apply"));
    let stored = serde_json::Value::Array(rows);
    assert_eq!(
        stored.pointer("/0/audience"),
        Some(&serde_json::json!("internal"))
    );
    assert_eq!(
        stored.pointer("/0/audience_history/0/from"),
        Some(&serde_json::json!(""))
    );
    assert_eq!(
        stored.pointer("/0/audience_history/0/to"),
        Some(&serde_json::json!("internal"))
    );
}

#[test]
fn removing_a_blocker_a_held_hold_names_refuses() {
    // The held plan names the blocker in its reason; the removal refuses and
    // names the release command. An INVALID hold never
    // refuses, and a removal the hold does not name passes.
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("plan.md");
    std::fs::write(
            &plan,
            "---\nstatus: ready\ndispatch_hold:\n  reason: waiting on t-fcb4\n  release_when: t-fcb4 clears\n  review_on: 2099-08-20\n  set_by: lead\n---\n",
        )
        .unwrap();
    let held = serde_json::json!({
        "id": "t-bf51", "slug": "bf51", "title": "bf51",
        "blocked_by": ["t-fcb4"],
        "plan_path": plan.display().to_string(),
        "cwd": dir.path().display().to_string(),
    });
    let blocker = serde_json::json!({
        "id": "t-fcb4", "slug": "fcb4", "title": "fcb4",
        "cwd": dir.path().display().to_string(),
    });
    let rows = vec![held, blocker];

    let err = hold_names_blockers(&rows[0], "t-bf51", &["t-fcb4".to_string()], &rows)
        .expect_err("a held hold naming the blocker refuses");
    match err {
        Refusal { message, exit } => {
            assert_eq!(exit, 3);
            assert!(message.contains("t-fcb4"), "{message}");
            assert!(message.contains("fno do pr hold-release"), "{message}");
        }
    }

    // A removal the hold does not name passes.
    assert!(
        hold_names_blockers(&rows[0], "t-bf51", &["t-other".to_string()], &rows).is_ok(),
        "an unnamed removal passes"
    );

    // An INVALID hold (a malformed block, not an active one) never
    // refuses: there is nothing to strand.
    let broken = dir.path().join("broken.md");
    std::fs::write(
        &broken,
        "---\nstatus: ready\ndispatch_hold:\n  reason: waiting on t-fcb4\n---\n",
    )
    .unwrap();
    let broken_row = serde_json::json!({
        "id": "t-bf51", "slug": "bf51", "title": "bf51",
        "blocked_by": ["t-fcb4"],
        "plan_path": broken.display().to_string(),
        "cwd": dir.path().display().to_string(),
    });
    let broken_rows = vec![broken_row, rows[1].clone()];
    assert!(
        hold_names_blockers(
            &broken_rows[0],
            "t-bf51",
            &["t-fcb4".to_string()],
            &broken_rows,
        )
        .is_ok(),
        "an INVALID hold never refuses"
    );
}

#[test]
fn update_refuses_a_placeholder_why_and_still_clears_with_null() {
    let apply = |why: &str| {
        let argv: Vec<String> = ["x-aaaa1111", &format!("why={why}")]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let args = match UpdateArgs::parse(&argv) {
            ParsedUpdate::Args(a) => a,
            ParsedUpdate::Refusal { message, .. } => panic!("why= must parse: {message}"),
        };
        let mut rows = vec![serde_json::json!({
            "id": "x-aaaa1111", "slug": "aaaa1111", "title": "t",
            "project": "fno", "audience": "internal", "why": "the old goal"
        })];
        let pr = DerivedPr {
            pr_number: None,
            pr_url: None,
            add_pr_url: None,
            clearing_number: false,
        };
        let out = apply_mutators(&mut rows, 0, &args, None, false, None, None, &pr);
        (out.err().map(|e| e.message), rows)
    };
    let why_of = |rows: &[serde_json::Value]| rows.first().and_then(|r| r.get("why")).cloned();
    let (err, rows) = apply("s");
    assert!(err.expect("`s` must refuse").contains("too short"));
    assert_eq!(
        why_of(&rows),
        Some(serde_json::json!("the old goal")),
        "a refusal writes nothing"
    );
    let (err, rows) = apply("the new goal");
    assert_eq!(err, None);
    assert_eq!(why_of(&rows), Some(serde_json::json!("the new goal")));
    let (err, rows) = apply("null");
    assert_eq!(err, None);
    assert_eq!(why_of(&rows), Some(serde_json::Value::Null));
}

/// Plan and publish one call over the scoped rows, or over the whole graph.
fn publish_update(graph: &Path, argv: &[String], scoped: bool) {
    let args = match UpdateArgs::parse(argv) {
        ParsedUpdate::Args(args) => args,
        ParsedUpdate::Refusal { message, .. } => panic!("{argv:?}: {message}"),
    };
    let pr = DerivedPr {
        pr_number: None,
        pr_url: None,
        add_pr_url: None,
        clearing_number: false,
    };
    let tokens = referred_tokens(&args);
    let (base_version, snapshot) = if scoped {
        write_scope::read_scoped(graph, &scope_ask(&args, &tokens))
            .unwrap()
            .unwrap_or_else(|| panic!("{argv:?}: the index names every row"))
    } else {
        graph_store::read_snapshot(graph).unwrap()
    };
    let within = snapshot.scope.as_ref().map(|scope| &scope.derive);
    let rows = snapshot.rows.clone();
    let planned = plan_mutation(rows, within, &args, None, false, None, None, &pr)
        .unwrap_or_else(|refusal| panic!("{argv:?}: {}", refusal.message));
    let MutationPlan::Applied { working, rungs, .. } = planned;
    let input = MutateInput {
        entries: working,
        canonical_path: None,
        base_version,
        plan_rungs: Some(rungs),
    };
    let published = if scoped {
        graph_store::locked_mutate_snapshot(graph, input, snapshot, LOCK_TIMEOUT)
    } else {
        graph_store::locked_mutate(graph, input, LOCK_TIMEOUT)
    };
    published.unwrap_or_else(|error| panic!("{argv:?}: {error}"));
}

/// The scoped write reads a few rows and must answer as if it had read them
/// all: one case for each class of field an update can change.
#[test]
fn a_scoped_update_stores_the_same_rows_as_the_whole_graph_recompute() {
    use write_scope::tests::{stored, World};
    let world = World::new();
    let bind = format!("plan_path={}", world.plan("free", "ready"));
    let cases: Vec<Vec<&str>> = vec![
        vec!["x-000b", "title=renamed"],
        vec!["x-000b", "priority=p1", "size=S"],
        vec!["x-000b", "tags+=area:fleet"],
        vec!["x-000c", bind.as_str()],
        vec!["x-000a", "plan_path=null"],
        vec!["x-000a", "pr_number=7"],
        vec!["x-000a", "parent=x-0003"],
        vec!["x-000a", "parent=null"],
        vec!["x-0011", "parent=x-0002"],
        vec!["x-000c", "blocked_by=x-000b"],
        vec!["x-000b", "blocked_by-=x-000a"],
        vec!["x-000a", "related+=x-0010"],
        vec!["x-0010", "related-=x-000b"],
        vec!["x-0010", "type=epic"],
        vec!["x-000c", "caused_by=x-0012"],
    ];
    for (n, case) in cases.iter().enumerate() {
        let argv: Vec<String> = case.iter().map(|token| token.to_string()).collect();
        let whole = world.graph(&format!("whole-{n}"));
        let scoped = world.graph(&format!("scoped-{n}"));
        let before = stored(&scoped);
        assert_eq!(before, stored(&whole), "{case:?}: both stores start alike");
        publish_update(&whole, &argv, false);
        publish_update(&scoped, &argv, true);
        assert_ne!(stored(&scoped), before, "{case:?}: the write landed");
        assert_eq!(stored(&scoped), stored(&whole), "{case:?}");
    }
}

/// The write door itself, not a bypass: the resolver gate accepts a slug for
/// an archived superseded row, the mutator finds the row by the canonical id
/// the gate returned, and the write lands without waking the node or moving
/// its status. A token naming no node has nothing to touch: the gate refuses
/// before any write (pinned in node_ref_tests, the resolver's own file).
#[test]
fn update_superseded_archived_slug() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", dir.path().to_str().unwrap());
    // The door reads exactly this path, so the store seeds there. The
    // nodes table CHECKs archived_at as a timestamp, so the marker word
    // would route the row to nodes_raw and miss the index column; a real
    // timestamp at run time keeps the row in nodes and the date out of the
    // file.
    let now = crate::graph_store::now_isoformat();
    let graph = settings::graph_path();
    crate::graph_store::seed_rows(
        &graph,
        &[
            serde_json::json!({
                "id": "x-bbbb2222", "slug": "old-slug", "title": "Old Slug",
                "type": "feature", "priority": "p2", "project": "fno",
                "status": "superseded", "superseded_by": "x-cccc3333",
                "archived_at": now.as_str(), "tags": []
            }),
            serde_json::json!({
                "id": "x-cccc3333", "slug": "charlie-three", "title": "Charlie Three",
                "type": "feature", "priority": "p2", "status": "done"
            }),
        ],
    )
    .unwrap();
    let argv: Vec<String> = ["old-slug", "tags+=fleet"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let args = match UpdateArgs::parse(&argv) {
        ParsedUpdate::Args(args) => args,
        ParsedUpdate::Refusal { message, .. } => panic!("parse refused: {message}"),
    };
    run_native(&args).unwrap_or_else(|e| panic!("archived slug must apply: {}", e.message));
    let rows = graph_store::read_snapshot(&graph).unwrap().rows;
    let row = rows
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some("x-bbbb2222"))
        .expect("the seeded row");
    assert_eq!(
        row.get("status").and_then(Value::as_str),
        Some("superseded"),
        "a write never moves the status"
    );
    assert_eq!(
        row.get("archived_at").and_then(Value::as_str),
        Some(now.as_str()),
        "a write never wakes the node"
    );
    let tags = row
        .get("tags")
        .and_then(Value::as_array)
        .expect("tags stayed an array");
    assert!(
        tags.iter().any(|t| t.as_str() == Some("fleet")),
        "the write landed: tags now hold fleet"
    );
}
