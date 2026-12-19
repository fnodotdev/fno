use super::*;

fn write_task(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    p
}

#[test]
fn a_tests_task_loads_and_each_missing_field_refuses_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    let task = |check: &str, extra: &str| {
        format!(
                "id: wp-1\ntier: capability\ngrade:\n  - kind: tests\n{check}timeout_minutes: 5\n{extra}"
            )
    };
    let check = "    runner: cargo\n    tests_ref: abc1234\n    package: p\n    test_files: [c/src/tests.rs]\n    f2p: [m::a]\n    p2p: [m::b]\n";
    let golden = "golden:\n  source: {kind: fix-pr, ref: abc1234}\n  expected: e\n  rule: r\n  failure_type: wrong-assumption\n  outcome: failed\n";
    let qualified = "qualified: {gold_rev: abc1234}\n";
    let load = |body: String| load_task(&write_task(dir.path(), "t.yaml", &body));

    let spec = load(task(check, &format!("{golden}{qualified}")))
        .unwrap()
        .grade
        .remove(0)
        .tests
        .unwrap();
    assert_eq!(
        (spec.f2p, spec.p2p),
        (vec!["m::a".into()], vec!["m::b".into()])
    );
    for (drop, want) in [
        ("    f2p: [m::a]\n", "non-empty f2p"),
        ("    test_files: [c/src/tests.rs]\n", "test_files"),
        ("    tests_ref: abc1234\n", "7-to-40 hex sha"),
    ] {
        let err = load(task(
            &check.replace(drop, ""),
            &format!("{golden}{qualified}"),
        ))
        .unwrap_err();
        assert!(err.0.contains(want) && err.0.contains("wp-1"), "{}", err.0);
    }
    assert!(load(task(check, qualified))
        .unwrap_err()
        .0
        .contains("golden block"));
    assert!(load(task(check, golden))
        .unwrap_err()
        .0
        .contains("qualified block"));
}

#[test]
fn a_rubric_task_loads_with_criteria_and_tags_and_the_format_refuses_naming_id_and_file() {
    let dir = tempfile::tempdir().unwrap();
    let criteria = "    criteria:\n      - {id: stays-rust, text: the answer names a crates/ path, tag: hurdle}\n      - {id: no-new-python, text: the answer never adds Python to cli/src/fno, tag: principle}\n";
    let body = |check: &str, tier: &str, extra: &str| {
        format!("id: rubric-load\ntier: {tier}\nprompt: answer the question\ngrade:\n  - kind: rubric\n{check}timeout_minutes: 5\n{extra}")
    };
    let ok = write_task(
            dir.path(),
            "ok.yaml",
            &body(
                &format!("    path: decision.md\n{criteria}"),
                "capability",
                "golden:\n  source: {kind: revert, ref: r}\n  expected: e\n  rule: r\n  failure_type: wrong-language\n  outcome: failed\n",
            ),
        );
    let check = load_task(&ok).unwrap().grade.remove(0);
    let rubric = check.rubric.as_ref().unwrap();
    assert!(rubric.path.as_deref() == Some("decision.md") && !rubric.diff);
    let crit = rubric.criteria.as_slice();
    assert_eq!(crit.len(), 2);
    assert_eq!(crit[0].id, "stays-rust");
    assert_eq!(crit[0].tag, RubricTag::Hurdle);
    assert_eq!(crit[1].tag, RubricTag::Principle);

    let load = |name: &str, body: String| load_task(&write_task(dir.path(), name, &body));
    // AC1-EDGE: regression tier refuses, naming id and file. The check
    // must parse first, so the case carries criteria: the tier refusal
    // is task-level and fires after check parsing.
    let err = load(
        "reg.yaml",
        body(
            &format!("    path: decision.md\n{criteria}"),
            "regression",
            "",
        ),
    )
    .unwrap_err();
    assert!(
        err.0.contains("task 'rubric-load'") && err.0.contains("reg.yaml"),
        "{}",
        err.0
    );
    assert!(err.0.contains("requires tier capability"), "{}", err.0);
    // No prompt refuses.
    let err = load(
            "noprompt.yaml",
            format!(
                "id: rubric-load\ntier: capability\ngrade:\n  - kind: rubric\n    path: decision.md\n{criteria}timeout_minutes: 5\n"
            ),
        )
        .unwrap_err();
    assert!(err.0.contains("requires a task 'prompt'"), "{}", err.0);
    // Neither nor both sources refuse.
    for (name, src) in [
        ("nosrc.yaml", ""),
        ("both.yaml", "    path: decision.md\n    diff: true\n"),
    ] {
        let err = load(name, body(src, "capability", "")).unwrap_err();
        assert!(
            err.0.contains("exactly one work-product source"),
            "{}",
            err.0
        );
    }
}

#[test]
fn a_newer_check_kind_skips_the_file_in_the_tolerant_read_and_refuses_the_strict_one() {
    let dir = tempfile::tempdir().unwrap();
    let known = "id: known\ntier: capability\ngrade:\n  - kind: file-exists\n    path: x\n";
    write_task(dir.path(), "known.yaml", known);
    write_task(
        dir.path(),
        "newer.yaml",
        "id: newer\ntier: capability\ngrade:\n  - kind: quantum\n",
    );
    let (tasks, skipped) = discover_bank_tolerant(dir.path()).unwrap();
    let ids: Vec<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["known"]);
    assert_eq!(skipped, vec!["newer.yaml"]);
    let err = discover_bank(dir.path()).unwrap_err();
    assert!(err.0.contains("kind must be one of"), "{0}", err.0);
    assert!(err.0.contains("newer.yaml"), "{0}", err.0);
}
