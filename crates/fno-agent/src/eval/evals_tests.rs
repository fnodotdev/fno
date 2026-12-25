#[test]
fn the_verdict_mapping_keeps_the_refusal_texts_and_refuses_only_a_picked_cohort() {
    use super::CohortVerdict;
    let void = super::cohort_verdict(
        &serde_json::json!({"ok": true, "bank_unchanged": false}),
        Some(0),
    );
    let invalid = super::cohort_verdict(
        &serde_json::json!({"error": "unknown cohort id: nope"}),
        Some(0),
    );
    assert!(!super::gate_refuses(&void, false));
    assert!(!super::gate_refuses(&invalid, false));
    assert!(super::gate_refuses(&void, true));
    assert!(super::gate_refuses(&invalid, true));
    assert!(!super::gate_refuses(
        &CohortVerdict::Fresh("validated".into()),
        true
    ));
    let CohortVerdict::Void(text) = void else {
        panic!("expected Void")
    };
    assert!(text.contains("the bank has changed since"));
    let fresh = |unchanged: serde_json::Value| {
        super::cohort_verdict(
            &serde_json::json!({"ok": true, "bank_unchanged": unchanged}),
            Some(0),
        )
    };
    assert!(matches!(
        fresh(serde_json::json!(true)),
        CohortVerdict::Fresh(_)
    ));
    assert!(matches!(
        fresh(serde_json::json!(null)),
        CohortVerdict::Fresh(_)
    ));
    let CohortVerdict::Invalid(text) = invalid else {
        panic!("expected Invalid")
    };
    assert!(text.contains("cohort split refused: unknown cohort id"));
    let door_down = super::cohort_verdict(&serde_json::json!({}), Some(3));
    let CohortVerdict::Invalid(text) = door_down else {
        panic!("expected Invalid")
    };
    assert!(text.contains("native cohort door failed (3)"));
}

#[test]
fn daemon_repo_root_ignores_a_cwd_outside_every_repo() {
    use std::path::PathBuf;
    const CHILD: &str = "FNO_DAEMON_ROOT_OUTSIDE_REPO_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let expected = PathBuf::from(std::env::var_os("FNO_REPO_ROOT").unwrap());
        assert_eq!(super::daemon_repo_root(), Ok(expected));
        return;
    }
    let outside = tempfile::tempdir().unwrap();
    assert!(!outside.path().join(".git").exists());
    let pinned = PathBuf::from("/pinned");
    let workspace = outside.path().to_path_buf();
    let configured = tempfile::tempdir().unwrap();
    assert_ne!(outside.path(), configured.path());
    assert_eq!(
        super::daemon_repo_root_from(Some(pinned.clone()), Some(workspace.clone())),
        Ok(pinned)
    );
    assert_eq!(
        super::daemon_repo_root_from(None, Some(workspace.clone())),
        Ok(workspace.clone())
    );
    assert_eq!(
        super::daemon_repo_root_from(None, None),
        Err("no registered workspace contains evals/bank")
    );
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "eval::evals::tests::daemon_repo_root_ignores_a_cwd_outside_every_repo",
    ])
    .current_dir(outside.path())
    .env(CHILD, "1")
    .env("FNO_REPO_ROOT", configured.path());
    let output = crate::bounded_cmd::output_with_timeout_result(cmd, 60).unwrap();
    assert!(
        output.status.success(),
        "outside-repo child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "outside-repo child did not run the test: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn a_run_starts_its_longest_task_first_and_an_unmeasured_one_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let bank = dir.path().join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    for id in ["a-short", "b-long", "c-middle", "d-new"] {
        let task = format!(
            "id: {id}\ntier: capability\nprompt: p\ngrade:\n  - kind: file-exists\n    path: x\n"
        );
        std::fs::write(bank.join(format!("{id}.yaml")), task).unwrap();
    }
    // Oldest first. Only the newest `repeat` attempts count, and an attempt
    // the machine refused took no time worth counting.
    let history = dir.path().join("history.jsonl");
    let rows: String = [
        ("c-middle", 900.0, "graded"),
        ("a-short", 10.0, "graded"),
        ("a-short", 20.0, "graded"),
        ("b-long", 300.0, "graded"),
        ("b-long", 200.0, "graded"),
        ("c-middle", 50.0, "graded"),
        ("c-middle", 60.0, "graded"),
        ("a-short", 999.0, "unavailable"),
    ]
    .iter()
    .map(|(task, wall, status)| {
        let row = serde_json::json!({"task_id": task, "duration_s": wall, "status": status});
        format!("{row}\n")
    })
    .collect();
    std::fs::write(&history, rows).unwrap();

    let tasks = crate::evals::bank::discover_bank(&bank).unwrap();
    let mut selected = super::select_tasks(&tasks, None, None, None);
    super::longest_first(&mut selected, &history, 2);
    let order: Vec<&str> = selected.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(order, ["d-new", "b-long", "c-middle", "a-short"]);
}
