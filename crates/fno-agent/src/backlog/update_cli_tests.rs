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
