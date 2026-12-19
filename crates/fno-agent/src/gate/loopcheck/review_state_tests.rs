use super::*;
use crate::loopcheck::{classify_coverage, Freshness};

fn human_github_approval(name: &str, author: bool) -> ReviewerVerdict {
    ReviewerVerdict {
        producer: CoverageProducer::GithubApp,
        name: name.to_string(),
        verdict: CoverageVerdict::Reviewed,
        human_approval: true,
        author_approval: author,
        attestation_origin: AttestationOrigin::Unknown,
        reviewed_sha: "h1".to_string(),
        freshness: Some(Freshness::Fresh),
        scope: None,
        refusal_reason: None,
        reviewer_context: None,
        attest_machine: None,
        required: true,
        passed: true,
    }
}

#[test]
fn a_non_author_approval_counts_once_the_flag_is_on() {
    // The github_approval_satisfies contract, carried over from the
    // retired Python derivation: bob approving alice's PR reads
    // reviewed, so the flag widens who can satisfy the review gate.
    let rep = CoverageReport {
        fail_at_head: false,
        github_approval_satisfies: true,
        coverage: Coverage::Covered(0),
        verdicts: vec![human_github_approval("bob", false)],
        min_reviewers_shortfall: None,
    };
    assert_eq!(rep.review_state(), Some(ReviewState::Reviewed));
}

#[test]
fn an_author_approval_is_never_counted_even_with_the_flag_on() {
    // alice approving her own PR stays recorded and never derives
    // reviewed, so a run that collected no approval at all cannot
    // pass on the strength of the author's own.
    let rep = CoverageReport {
        fail_at_head: false,
        github_approval_satisfies: true,
        coverage: Coverage::Covered(0),
        verdicts: vec![human_github_approval("alice", true)],
        min_reviewers_shortfall: None,
    };
    assert_eq!(rep.review_state(), Some(ReviewState::Unreviewed));
}

#[test]
fn local_attestation_refusal_is_always_owed() {
    // A local refusal records an attempt that RAN and declined - real
    // work with a real remedy - so it keeps naming itself. The wire form
    // carries NO `required` key: true is omitted on serialize, which is
    // byte-identical to what every pre-field row looked like.
    let events = r#"{"type":"review_invocation","data":{"stage":"refused","head_sha":"abc12345","verb":"code-review","reason":"empty_diff"}}"#;
    let rep = classify_coverage(
        &[],
        &[],
        events,
        &[],
        true,
        None,
        &|_| Freshness::Fresh,
        "",
        "abc12345",
    );
    let verdict = rep.verdicts.first().expect("the refused verdict");
    assert_eq!(verdict.verdict, CoverageVerdict::Refused);
    assert!(verdict.required);
    let wire = serde_json::to_value(verdict).unwrap();
    assert!(wire.get("required").is_none(), "{wire}");
    assert_eq!(rep.review_state(), Some(ReviewState::ReviewerRefused));
}

#[test]
fn every_golden_table_row_derives_its_expected_word() {
    let table: Value = serde_json::from_str(include_str!(
        "../../../../../tests/py/config/review_state_table.json"
    ))
    .unwrap();
    for row in table["rows"].as_array().unwrap() {
        let spent = row["rounds_exhausted"].as_bool().unwrap_or(false);
        let rep = CoverageReport {
            fail_at_head: row["fail_at_head"].as_bool().unwrap_or(false),
            github_approval_satisfies: false,
            coverage: Coverage::Covered(usize::from(spent)),
            verdicts: serde_json::from_value(row["verdicts"].clone()).unwrap(),
            min_reviewers_shortfall: None,
        };
        let word = rep.review_state_at(spent).map(ReviewState::word);
        assert_eq!(word, row["expected_state"].as_str(), "{}", row["name"]);
    }
}
