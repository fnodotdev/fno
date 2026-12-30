use super::*;
use std::time::Duration;
// Config-root parsing and the gh-quota classifier stayed with the session
// side in loopcheck; these tests cover them through the same facade.
use crate::loopcheck::{coverage_adapter, is_graphql_read};

fn fm(body: &str) -> String {
    format!("---\ntitle: t\n{body}\n---\n\n# doc\n")
}

/// The body form: the keys sit in the `## Gate records` fence.
fn body(records: &str) -> String {
    format!("---\ntitle: t\n---\n\n# doc\n\n## Gate records\n\n```yaml\n{records}\n```\n")
}

fn probes_of(doc: &str) -> Vec<String> {
    match parse_done_probes(doc) {
        ProbeDecl::Probes(p) => p,
        other => panic!("expected probes, got {other:?}"),
    }
}

#[test]
fn parses_block_list() {
    let doc = fm("done_probes:\n  - \"fno mail list --since 24h | grep -q groom\"\n  - 'echo ok'\nstatus: ready");
    assert_eq!(
        probes_of(&doc),
        vec![
            "fno mail list --since 24h | grep -q groom".to_string(),
            "echo ok".to_string()
        ]
    );
    // AC2-HP: the body form yields the same two probes.
    let doc =
        body("done_probes:\n  - \"fno mail list --since 24h | grep -q groom\"\n  - 'echo ok'");
    assert_eq!(probes_of(&doc).len(), 2);
    assert_eq!(probes_of(&doc).last().map(String::as_str), Some("echo ok"));
}

#[test]
fn a_block_scalar_list_item_yields_its_body_not_the_indicator() {
    let doc = fm("done_probes:\n  - |\n    echo a\n    echo b\n  - >-\n    echo c\n    d\n  - 'echo ok'\nstatus: ready");
    assert_eq!(
        probes_of(&doc),
        vec![
            "echo a\necho b".to_string(),
            "echo c d".to_string(),
            "echo ok".to_string()
        ]
    );
}

#[test]
fn parses_inline_list_keeping_commas_inside_commands() {
    let doc = fm(r#"done_probes: ["gh api x --jq '.a,.b'", "echo ok"]"#);
    assert_eq!(
        probes_of(&doc),
        vec!["gh api x --jq '.a,.b'".to_string(), "echo ok".to_string()],
        "a comma inside a quoted command must not split it into two probes"
    );
}

#[test]
fn absent_field_and_explicit_empty_list_are_both_no_gate() {
    assert_eq!(parse_done_probes(&fm("done_probes: []")), ProbeDecl::None);
    assert_eq!(parse_done_probes(&fm("status: ready")), ProbeDecl::None);
    assert_eq!(parse_done_probes("no frontmatter here"), ProbeDecl::None);
}

#[test]
fn a_declaration_this_parser_cannot_read_is_never_no_gate() {
    // The vacuous-pass shape: the field is there, so the plan MEANT to gate.
    // Reporting None here would silently drop the gate entirely.
    let multiline_inline = fm("done_probes: [\n  \"echo a\",\n  \"echo b\"\n]");
    assert_eq!(parse_done_probes(&multiline_inline), ProbeDecl::Unparseable);
    assert_eq!(
        parse_done_probes(&fm("done_probes:\nstatus: ready")),
        ProbeDecl::Unparseable,
        "a declared-but-empty block must refuse, not pass"
    );
    // AC2-ERR: the body form keeps the same refusals, and a list held in
    // both places or a broken fence is never no gate.
    assert_eq!(
        parse_done_probes(&body("done_probes: [\n  \"echo a\",\n  \"echo b\"\n]")),
        ProbeDecl::Unparseable
    );
    let twice = fm("done_probes: [\"echo a\"]").replace(
        "# doc\n",
        "# doc\n\n## Gate records\n\n```yaml\ndone_probes: [\"echo a\"]\n```\n",
    );
    assert_eq!(parse_done_probes(&twice), ProbeDecl::Unparseable);
    assert_eq!(
        parse_done_probes(&body("waves: [1]")),
        ProbeDecl::Unparseable
    );
    assert_eq!(parse_done_probes(&body("done_probes: []")), ProbeDecl::None);
}

#[test]
fn probe_run_pipefail_closes_the_tail_trap() {
    // `failing | tail -5` reads exit 0 through the tail's status; the
    // pipefail preamble must surface the real failure.
    let tmp = tempfile::tempdir().unwrap();
    let outcome = run_probe(
        "echo buried | grep -q nothing && echo found; exit 3 | tail -1",
        tmp.path(),
        Duration::from_secs(10),
    );
    assert_eq!(
        outcome.verdict(),
        "FAIL",
        "the trap must read FAIL, not PASS"
    );
}

#[test]
fn probe_runs_with_the_bare_id_when_given_the_display_form() {
    let tmp = tempfile::tempdir().unwrap();
    for display in ["x-5757 (x-e294)", "x-5757@studio (x-e294)"] {
        let outcome = run_probe(
            &format!("test \"$(echo {display})\" = x-e294 && echo ok"),
            tmp.path(),
            Duration::from_secs(10),
        );
        assert_eq!(outcome.verdict(), "PASS", "{display}");
    }
}

/// `probe-run` exit contract: 0 passes, 1 fails a probe, 2 is undeterminable
/// (unparseable / unreadable). stdout is always JSON.
#[test]
fn probe_run_exit_contract() {
    let tmp = tempfile::tempdir().unwrap();
    let passing = tmp.path().join("pass.md");
    std::fs::write(&passing, fm("close_probes:\n  - \"echo probe-passed\"")).unwrap();
    let failing = tmp.path().join("fail.md");
    std::fs::write(&failing, fm("close_probes:\n  - \"exit 7\"")).unwrap();
    let bad = tmp.path().join("bad.md");
    std::fs::write(&bad, fm("close_probes: [unterminated")).unwrap();

    let (code, json) = decide_probe_run(&[
        "--plan".into(),
        passing.to_string_lossy().into(),
        "--key".into(),
        "close_probes".into(),
        "--cwd".into(),
        tmp.path().to_string_lossy().into(),
        "--json".into(),
    ]);
    assert_eq!(code, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap()["passed"],
        true
    );

    let (code, json) = decide_probe_run(&[
        "--plan".into(),
        failing.to_string_lossy().into(),
        "--key".into(),
        "close_probes".into(),
        "--cwd".into(),
        tmp.path().to_string_lossy().into(),
    ]);
    assert_eq!(code, 1);
    let body = serde_json::from_str::<Value>(&json).unwrap();
    assert_eq!(body["passed"], false);
    assert!(body["reason"].as_str().unwrap().contains("exited 7"));

    // Unparseable declaration: undeterminable, fail closed.
    let (code, _) = decide_probe_run(&[
        "--plan".into(),
        bad.to_string_lossy().into(),
        "--key".into(),
        "close_probes".into(),
    ]);
    assert_eq!(code, 2);

    // Unreadable plan: undeterminable, fail closed.
    let (code, _) = decide_probe_run(&[
        "--plan".into(),
        tmp.path().join("nope.md").to_string_lossy().into(),
        "--key".into(),
        "close_probes".into(),
    ]);
    assert_eq!(code, 2);
}

#[test]
fn hanging_probe_is_killed_within_the_timeout_budget() {
    let tmp = tempfile::tempdir().unwrap();
    let start = std::time::Instant::now();
    let outcome = run_probe("sleep 30", tmp.path(), Duration::from_millis(200));
    assert_eq!(outcome.render(), "timeout");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "run_probe must return on its own timeout, not wait out the child"
    );
}

// Model: 1 probe shell, 1 setsid holder, 3 bytes.
#[test]
fn a_probe_whose_setsid_holder_keeps_the_pipe_reads_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    let probe = "perl -e 'use POSIX; setsid(); open(my $f, \">\", \"held.pid\"); print $f $$; close $f; sleep 30' & \
                 while [ ! -s held.pid ]; do sleep 0.05; done; echo ok";
    let start = std::time::Instant::now();
    let outcome = run_probe(probe, tmp.path(), Duration::from_secs(1));
    let elapsed = start.elapsed();
    if let Ok(pid) = std::fs::read_to_string(tmp.path().join("held.pid")) {
        if let Some(pid) = pid.trim().parse::<u32>().ok().and_then(Pid::new) {
            let _ = pid.signal(libc::SIGKILL);
        }
    }
    assert_eq!(outcome.render(), "blocked:held");
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
}

#[test]
fn a_code_plan_without_probes_holds_done_and_a_docs_plan_does_not() {
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("events.jsonl");
    let plan = tmp.path().join("plan.md");
    let eval = |p: &Path| {
        evaluate_done_probes(
            p.to_str(),
            None,
            tmp.path(),
            &events,
            "s1",
            Duration::from_secs(10),
        )
    };
    std::fs::write(&plan, fm("domain: code\nstatus: ready")).unwrap();
    match eval(&plan) {
        ProbeGate::Fail { reason, .. } => assert!(reason.contains("done_probes missing")),
        other => panic!("code plan without probes must hold done, got {other:?}"),
    }
    std::fs::write(&plan, fm("domain: docs\nstatus: ready")).unwrap();
    assert!(matches!(eval(&plan), ProbeGate::Absent));
}

// AC3-INV (a plan declaring `done_probes: []` cannot silence the project's
// gate) is covered end to end by
// done_probes_ac3_inv_a_plan_cannot_silence_the_project_gate in
// tests/loop_check.rs, which drives the real settings merge rather than a
// hand-built probe list. A unit-level twin would assert strictly less.

#[test]
fn quota_promised_done_check_uses_the_fixed_coverage_adapter() {
    assert_eq!(coverage_adapter("fno-gh-loopcheck"), "fno-gh-coverage");
    assert_eq!(
        coverage_adapter("/tmp/bin/fno-gh-loopcheck"),
        "/tmp/bin/fno-gh-coverage"
    );
    assert_eq!(coverage_adapter("/tmp/fake-gh"), "/tmp/fake-gh");
}

#[test]
fn quota_rest_failures_do_not_claim_graphql_exhaustion() {
    // pr_reviews and pr_commits ride REST transports now (the coverage
    // pages, the commits endpoint): their failures classify core.
    assert!(!is_graphql_read("pr_reviews"));
    assert!(!is_graphql_read("pr_reviews_parse"));
    assert!(!is_graphql_read("pr_commits"));
    assert!(!is_graphql_read("pr_commits_parse"));
    assert!(!is_graphql_read("pr_info_rest"));
    assert!(!is_graphql_read("pr_status_rest"));
    assert!(!is_graphql_read("pr_status_rest_parse"));
    // The shapes that can still spend the graphql bucket keep the entry.
    assert!(is_graphql_read("pr_view"));
    assert!(is_graphql_read("pr_checks"));
}
