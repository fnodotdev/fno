use super::*;

fn golden_task(dir: &Path, id: &str) -> TaskSpec {
    let body = format!(
            "id: {id}\ntier: capability\ngrade:\n  - kind: grep\n    path: a\n    pattern: ok\ngolden:\n  source: {{kind: c, ref: r}}\n  expected: e\n  rule: r\n  failure_type: t\n  outcome: failed\n"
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
    let task = golden_task(&bank, "g");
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
