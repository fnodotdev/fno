use super::*;

fn golden_task(dir: &Path, id: &str, failure_type: &str) -> TaskSpec {
    let body = format!(
            "id: {id}\ntier: capability\ngrade:\n  - kind: grep\n    path: a\n    pattern: ok\ngolden:\n  source: {{kind: c, ref: r}}\n  expected: e\n  rule: r\n  failure_type: {failure_type}\n  outcome: failed\n"
        );
    let path = dir.join(format!("{id}.yaml"));
    std::fs::write(&path, body).unwrap();
    super::super::bank::load_task(&path).unwrap()
}

#[test]
fn a_grader_that_passes_a_bad_case_reads_not_proved_and_names_the_case() {
    let root = tempfile::tempdir().unwrap();
    let bank = root.path().join("evals/bank");
    let metrics = root.path().join("evals/fixtures/metrics");
    std::fs::create_dir_all(&bank).unwrap();
    std::fs::create_dir_all(&metrics).unwrap();
    let task = golden_task(&bank, "g", "t");
    let catalog = Catalog {
        cost_order: vec!["rework".into()],
        types: vec![FailureType {
            id: "t".into(),
            cost: "rework".into(),
            description: "d".into(),
        }],
    };
    let case = |id: &str, label: &str, body: &str| {
        format!("  - {{id: {id}, label: {label}, files: {{a: \"{body}\"}}}}\n")
    };
    let good: String = (0..3)
        .map(|i| case(&format!("g{i}"), "good", "ok"))
        .collect();
    let mut fixture = format!("cases:\n{good}");
    fixture.push_str(&case("b0", "bad", "no"));
    fixture.push_str(&case("b1", "bad", "no"));
    fixture.push_str(&case("slips-through", "bad", "ok"));
    std::fs::write(metrics.join("g.yaml"), &fixture).unwrap();

    let proofs = prove(&catalog, std::slice::from_ref(&task), &bank);
    assert!(!proofs["t"].proved);
    assert_eq!(
        proofs["t"].failures,
        ["g: grader passed bad case 'slips-through'"]
    );

    let fixed = fixture.replace(
        "slips-through, label: bad, files: {a: \"ok\"}",
        "b2, label: bad, files: {a: \"no\"}",
    );
    std::fs::write(metrics.join("g.yaml"), &fixed).unwrap();
    assert!(prove(&catalog, std::slice::from_ref(&task), &bank)["t"].proved);

    let short = fixed.replace("  - {id: b2, label: bad, files: {a: \"no\"}}\n", "");
    std::fs::write(metrics.join("g.yaml"), short).unwrap();
    assert_eq!(
        prove(&catalog, std::slice::from_ref(&task), &bank)["t"].failures,
        ["g: 2 bad cases, needs 3"]
    );
}

#[test]
fn two_killed_passes_keep_their_proofs_and_the_third_finishes_the_grade() {
    let root = tempfile::tempdir().unwrap();
    let bank = root.path().join("evals/bank");
    let metrics = root.path().join("evals/fixtures/metrics");
    std::fs::create_dir_all(&bank).unwrap();
    std::fs::create_dir_all(&metrics).unwrap();
    std::fs::write(
        bank.join(FILENAME),
        "cost_order: [rework]\ntypes:\n  - {id: t, cost: rework, description: d}\n  - {id: u, cost: rework, description: d}\n",
    )
    .unwrap();
    // `last_bad` "ok" is a bad case the grader passes: a golden not proved.
    let fixture = |id: &str, last_bad: &str| {
        let mut text = String::from("cases:\n");
        for (n, label, body) in [
            (0, "good", "ok"),
            (1, "good", "ok"),
            (2, "good", "ok"),
            (3, "bad", "no"),
            (4, "bad", "no"),
            (5, "bad", last_bad),
        ] {
            text.push_str(&format!(
                "  - {{id: c{n}, label: {label}, files: {{a: \"{body}\"}}}}\n"
            ));
        }
        std::fs::write(metrics.join(format!("{id}.yaml")), text).unwrap();
    };
    for (id, failure_type, last_bad) in [
        ("g1", "t", "no"),
        ("g2", "t", "no"),
        ("g3", "t", "ok"),
        ("other", "u", "ok"),
    ] {
        golden_task(&bank, id, failure_type);
        fixture(id, last_bad);
    }

    let file = root.path().join("evals-gate/proofs.json");
    let listed = BTreeSet::from(["g1".to_string()]);
    let ran = std::cell::RefCell::new(Vec::<String>::new());
    let pass = |dies_at: &str| {
        let mut kept = KeptProofs::open(file.clone());
        let prove_golden = |g: &TaskSpec, bank_dir: &Path| {
            assert_ne!(g.id, dies_at, "killed here");
            ran.borrow_mut().push(g.id.clone());
            golden_failures(g, bank_dir)
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            unproved_with(&bank, Some(&listed), &mut |g| {
                kept.failures(g, &bank, &prove_golden)
            })
        }))
    };

    assert!(pass("g2").is_err());
    assert!(pass("g3").is_err());
    let graded = pass("").unwrap().unwrap();
    assert_eq!(ran.take(), ["g1", "g2", "g3"]);
    // One bad golden unproves its whole type, the first pass's golden too.
    let whole_type = BTreeSet::from(["g1", "g2", "g3"].map(String::from));
    assert_eq!(graded, whole_type);

    // The next grade proves only the golden that failed, or one that changed.
    KeptProofs::open(file.clone()).grade_done();
    pass("").unwrap().unwrap();
    assert_eq!(ran.take(), ["g3"]);
    fixture("g1", "nope");
    pass("").unwrap().unwrap();
    assert_eq!(ran.take(), ["g1"]);
}
