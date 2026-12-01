use super::*;

const EXAMPLE: &str = "---\nrunbook: promote-local-to-prod\ncwd: /tmp\npreflight:\n  - id: local-db\n    run: \"true\"\nsteps:\n  - id: facdetail-dry\n    run: \"true\"\n    check: the dry-run line reports a count\n  - id: facdetail\n    run: \"true\"\n    irreversible: true\nstop_when:\n  - any check fails\nrollback: none - every upsert is COALESCE or ON CONFLICT DO NOTHING\n---\n# prose\n";

#[test]
fn the_example_parses_into_the_typed_contract() {
    let book = parse(EXAMPLE).expect("parses");
    assert_eq!(book.preflight.len(), 1);
    assert_eq!(book.steps.len(), 2);
    assert_eq!(book.steps.iter().filter(|s| s.irreversible).count(), 1);
    assert_eq!(
        book.rollback.none_reason(),
        Some("every upsert is COALESCE or ON CONFLICT DO NOTHING")
    );
}

#[test]
fn a_bad_runbook_refuses_naming_the_field() {
    let dup = EXAMPLE.replace("id: facdetail\n", "id: facdetail-dry\n");
    assert_eq!(
        parse(&dup).unwrap_err(),
        RunbookError::DuplicateId("facdetail-dry".into())
    );
    let unknown = EXAMPLE.replace("stop_when:", "stopwhen:");
    let err = parse(&unknown).unwrap_err().to_string();
    assert!(err.contains("stopwhen"), "{err}");
    let text = EXAMPLE.replace("rollback: none - ", "rollback: nothing - ");
    assert!(matches!(
        parse(&text).unwrap_err(),
        RunbookError::RollbackText(_)
    ));
}

fn fixture(dir: &Path, steps: &str, rehearse: bool) -> PathBuf {
    let book_path = dir.join("book.md");
    let text = format!(
            "---\nrunbook: fixture\ncwd: {}\nsteps:\n{steps}rollback:\n  - id: undo\n    run: \"true\"\n---\n",
            dir.display()
        );
    std::fs::write(&book_path, &text).unwrap();
    let book = parse(&text).unwrap();
    create_run(
        &dir.join("runs"),
        &book_path,
        &sha256_hex(&text),
        &book,
        rehearse,
        "",
        dir,
    )
    .unwrap()
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

#[test]
fn a_failed_step_stops_the_run_and_the_rollback_runs() {
    let dir = tempfile::tempdir().unwrap();
    let run = fixture(
            dir.path(),
            "  - id: a\n    run: \"true\"\n  - id: b\n    run: \"false\"\n  - id: c\n    run: \"true\"\n",
            false,
        );
    let f = run.display().to_string();
    assert_eq!(cli_run(&s(&["step", &f, "b"])), 2, "out of order refuses");
    assert_eq!(cli_run(&s(&["step", &f, "a"])), 0);
    assert_eq!(cli_run(&s(&["step", &f, "b"])), 0);
    assert_eq!(
        cli_run(&s(&["step", &f, "c"])),
        2,
        "a step after a fail refuses"
    );
    assert_eq!(
        cli_run(&s(&["close", &f])),
        2,
        "close waits for the rollback"
    );
    assert_eq!(cli_run(&s(&["rollback", &f])), 0);
    assert_eq!(cli_run(&s(&["close", &f])), 0);
    let st = load_run(&run).unwrap();
    assert_eq!(st.order, vec!["a".to_string(), "b".to_string()]);
    assert_eq!(st.failed_at.as_deref(), Some("b"));
    assert!(st.rolled_back && st.closed);
}

#[test]
fn an_irreversible_step_pauses_without_a_user_yes() {
    let dir = tempfile::tempdir().unwrap();
    let steps = "  - id: push\n    run: \"true\"\n    irreversible: true\n";
    let live = fixture(dir.path(), steps, false);
    let (st, book) = open(&live).unwrap();
    let err = gate_step(&st, &book, "push", None, &String::new)
        .unwrap_err()
        .to_string();
    assert!(err.contains("fno inbox outstanding ask"), "{err}");
    assert_eq!(
        cli_run(&s(&["step", &live.display().to_string(), "push"])),
        2
    );
    assert!(
        load_run(&live).unwrap().order.is_empty(),
        "no receipt written"
    );
    let rehearse = fixture(dir.path(), steps, true);
    assert_eq!(
        cli_run(&s(&["step", &rehearse.display().to_string(), "push"])),
        0
    );
    assert_eq!(
        load_run(&rehearse).unwrap().receipts,
        BTreeMap::from([("push".to_string(), "skipped".to_string())])
    );
}

#[test]
fn a_yes_holds_only_for_the_users_own_answer_naming_the_step() {
    let ask = r#"{"type":"operator_question","data":{"question_id":"D1","question":"run rb-1 step push: yes?"}}"#;
    let user = r#"{"type":"attention_answer","data":{"item_id":"D1","delegate":false}}"#;
    let closed = r#"{"type":"operator_question_closed","data":{"question_id":"D1","answer":"Yes, run it.","closed_by":"s"}}"#;
    let all = format!("{ask}\n{user}\n{closed}\n");
    assert!(yes_verdict(&all, "D1", "rb-1", "push").is_ok());
    assert!(
        yes_verdict(&format!("{ask}\n{closed}\n"), "D1", "rb-1", "push").is_err(),
        "no user answer"
    );
    assert!(
        yes_verdict(&all, "D1", "rb-2", "push").is_err(),
        "another run"
    );
    assert!(
        yes_verdict(&all, "D1", "rb-1", "pus").is_err(),
        "a step id inside a longer id"
    );
    let delegated = all.replace("\"delegate\":false", "\"delegate\":true");
    assert!(
        yes_verdict(&delegated, "D1", "rb-1", "push").is_err(),
        "a delegate's answer"
    );
    let no = all.replace("Yes, run it.", "No.");
    assert!(yes_verdict(&no, "D1", "rb-1", "push").is_err(), "a no");
}

#[test]
fn the_spawn_line_swaps_runbook_for_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let book = dir.path().join("b.md");
    std::fs::write(&book, EXAMPLE).unwrap();
    let p = book.display().to_string();
    assert!(absolutize(&s(&["r1", "--runbook", "missing.md"])).is_err());
    assert_eq!(
        absolutize(&s(&["r1", "--runbook", &p])).unwrap().get(2),
        Some(&p)
    );
    let refused = resolve_runbook(s(&["spawn", "r1", "a prompt", "--runbook", &p]));
    assert!(refused.unwrap_err().0.contains("--runbook is the prompt"));
    assert!(resolve_runbook(s(&["spawn", "--rehearse", "r1"])).is_err());
}
