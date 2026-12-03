use super::*;

#[test]
fn render_names_the_outage_and_the_refusal() {
    let ev = MergeEvidence {
        outcome: Outcome::Outage,
        pr_url: None,
        open_pr_number: None,
        error: Some("gh down".into()),
        reason: None,
        failure_kind: None,
        remedy: Some("retry later".into()),
    };
    let text = render_merge_evidence_failure("ab-1234abcd", &ev, "open");
    assert!(
        text.starts_with("Error: gh cross-check failed for ab-1234abcd: gh down"),
        "{text}"
    );
    assert!(text.ends_with("Node stays open."), "{text}");
    let ev = MergeEvidence {
        outcome: Outcome::Refused,
        pr_url: None,
        open_pr_number: None,
        error: None,
        reason: Some("PR #7 state=CLOSED (not merged)".into()),
        failure_kind: Some("not_found".into()),
        remedy: None,
    };
    let text = render_merge_evidence_failure("ab-1234abcd", &ev, "open");
    assert_eq!(
        text,
        "Refused: ab-1234abcd cross-check failed: PR #7 state=CLOSED (not merged)"
    );
}

#[test]
fn empty_refs_refuse_without_a_read() {
    let ev = resolve_merge_evidence(&[], None);
    assert_eq!(ev.outcome, Outcome::Refused);
    assert_eq!(ev.reason.as_deref(), Some("no PR ref to evidence"));
}
