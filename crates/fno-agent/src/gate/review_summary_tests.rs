use super::*;

fn attestation(
    branch: &str,
    head: &str,
    verdict: &str,
    round: Option<u64>,
    findings: u64,
) -> String {
    let round_part = match round {
        Some(r) => format!(r#", "review_round": {r}"#),
        None => String::new(),
    };
    let (blocking, nonblocking) = if findings > 0 { (findings, 0) } else { (0, 0) };
    format!(
        r#"{{"type": "review_attestation", "data": {{"reviewer": "code-review", "branch": "{branch}", "head_sha": "{head}", "verdict": "{verdict}", "findings_blocking": {blocking}, "findings_nonblocking": {nonblocking}{round_part}}}}}"#
    )
}

#[test]
fn a_clean_latest_pass_pinned_to_the_asked_head_or_nothing() {
    // One contract, three arms: a fail verdict, a pass on another head,
    // and another branch's pass all print nothing. The display claim can
    // only ride the branch's latest pass at the asked head.
    let fail = format!(
        "{}\n{}\n",
        attestation("feature/x", "aaa1111", "pass", Some(1), 0),
        attestation("feature/x", "bbb2222", "fail", Some(2), 1),
    );
    assert_eq!(summary_line(&fail, "feature/x", "bbb2222"), None);
    let other_head = format!(
        "{}\n",
        attestation("feature/x", "aaa1111", "pass", Some(1), 0),
    );
    assert_eq!(summary_line(&other_head, "feature/x", "bbb2222"), None);
    let other_branch = format!(
        "{}\n{}\n",
        attestation("feature/other", "aaa1111", "pass", Some(1), 5),
        attestation("feature/x", "bbb2222", "pass", Some(1), 0),
    );
    assert_eq!(
        summary_line(&other_branch, "feature/x", "bbb2222"),
        Some("Reviewed at bbb2222: 1 rounds, 0 findings disposed.".to_string())
    );
}

#[test]
fn evidence_splits_clean_from_missing() {
    let events = format!(
        "{}\n{}\n",
        attestation("feature/x-1111", "aaa1111", "pass", Some(1), 2),
        attestation("feature/x-2222", "bbb2222", "pass", Some(1), 0),
    );
    let items: Vec<Value> = serde_json::from_str(
            r#"[{"node":"x-1111","pr_number":1},{"node":"x-2222","pr_number":2},{"node":"x-3333","pr_number":3},{"node":null,"pr_number":null},{"node":"x-4444","pr_number":null}]"#,
        )
        .expect("items parse");
    let out = evidence(&events, &items);
    let states: Vec<&str> = out["items"]
        .as_array()
        .expect("items is an array")
        .iter()
        .map(|i| i["state"].as_str().expect("state is a string"))
        .collect();
    assert_eq!(
        states,
        ["scored", "clean", "no_attestation", "no_node", "no_pr"]
    );
    assert_eq!(
        out["evidence_line"],
        "evidence: scored=1 clean=1 missing=3 (no_node=1 no_pr=1 no_attestation=1)"
    );
    assert_eq!(out["items"][0]["finding_precision"], "pass");
    assert_eq!(out["items"][1]["finding_precision"], Value::Null);
}

#[test]
fn typed_read_prints_what_the_full_read_prints_in_every_mode() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal = dir.path().join("events.jsonl");
    let posted = r#"{"type": "review_posted", "data": {"branch": "feature/x-1111", "head_sha": "bbb2222", "review_url": "https://example.test/r/1"}}"#;
    let noise = r#"{"type": "agent_heartbeat", "data": {"branch": "feature/x-1111", "head_sha": "bbb2222"}}"#;
    let rows = [
        noise.to_string(),
        attestation("feature/x-1111", "aaa1111", "fail", Some(1), 2),
        noise.to_string(),
        attestation("feature/x-1111", "bbb2222", "pass", Some(2), 0),
        posted.to_string(),
        attestation("feature/x-2222", "ccc3333", "pass", Some(1), 0),
        noise.to_string(),
    ];
    std::fs::write(&journal, rows.join("\n") + "\n").expect("write journal");

    let full = crate::loopcheck::event_lines(&journal)
        .expect("full read")
        .join("\n");
    let typed = |types: &[&str]| {
        crate::loopcheck::event_lines_of(&journal, types)
            .expect("typed read")
            .join("\n")
    };
    assert!(typed(ATTESTATION_TYPES)
        .lines()
        .all(|l| l.contains("review_attestation")));

    let line_full = summary_line(&full, "feature/x-1111", "bbb2222");
    assert_eq!(
        line_full,
        summary_line(&typed(SUMMARY_TYPES), "feature/x-1111", "bbb2222")
    );
    assert!(line_full
        .expect("line")
        .contains("(review https://example.test/r/1)"));

    let attest = typed(ATTESTATION_TYPES);
    assert_eq!(ledger(&full, LEDGER_ROWS), ledger(&attest, LEDGER_ROWS));
    let items: Vec<Value> = serde_json::from_str(
        r#"[{"node":"x-1111","pr_number":1},{"node":"x-2222","pr_number":2},{"node":"x-9","pr_number":3}]"#,
    )
    .expect("items");
    assert_eq!(evidence(&full, &items), evidence(&attest, &items));
    let flags = r#"["--verify-fixes"]"#;
    assert_eq!(
        declared_round(flags, &full, "feature/x-1111", "bbb2222"),
        declared_round(flags, &attest, "feature/x-1111", "bbb2222"),
    );
}
