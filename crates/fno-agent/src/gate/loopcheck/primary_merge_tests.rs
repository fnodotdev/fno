use super::*;

fn attest(ts: &str, reviewer: &str, head: &str) -> String {
    serde_json::json!({
        "type": "review_attestation",
        "ts": ts,
        "data": {"reviewer": reviewer, "head_sha": head, "verdict": "pass"},
    })
    .to_string()
}

#[test]
fn a_primary_row_absent_locally_lands_and_a_local_copy_dedups() {
    // No primary source is the pre-carrier merge: the project text alone.
    let project = format!("{}\n", attest("2026-10-13T09:00:00Z", "peer", "aaa"));
    let merged = merge_attestation_text(&project, "", None, "github.com/o/r");
    assert_eq!(merged.lines().count(), 1);
    let primary = format!(
        "{}\n{}\n",
        attest("2026-10-13T09:00:00Z", "peer", "aaa"),
        attest("2026-10-13T09:00:01Z", "code-review", "bbb")
    );
    let merged = merge_attestation_text(&project, "", Some(primary), "github.com/o/r");
    // The merge joins sources with blank separators; every consumer
    // skips them, so the assertion counts envelope lines only.
    let rows: Vec<&str> = merged.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(rows.len(), 2, "the local copy dedups, the peer row lands");
    assert!(
        rows[1].contains("\"bbb\""),
        "the primary-only row is second"
    );
}

#[test]
fn a_journal_cut_to_one_pr_scans_the_same_as_the_whole() {
    let slug = "github.com/o/r";
    let row = |kind: &str, ts: &str, head: &str, branch: &str| {
        serde_json::json!({"type": kind, "ts": ts, "data": {
            "reviewer": "code-review", "head_sha": head, "branch": branch,
            "verdict": "fail", "repo": slug, "invocation_id": ts, "flags": ["--verify-fixes"],
            "findings": [{"finding_key": ts, "severity": "high", "disposition": "open"}]}})
        .to_string()
    };
    let attest = |ts, head, branch| row("review_attestation", ts, head, branch);
    let project = [
        attest("2026-10-13T01:00:00Z", "aaa1", "feature/x"),
        // The global row below is a copy of this one under another branch, so
        // the whole merge drops it; the cut has to see this row to agree.
        attest("2026-10-13T02:00:00Z", "ccc3", "feature/renamed"),
        attest("2026-10-13T03:00:00Z", "ddd4", "feature/other"),
        row(
            "review_invocation",
            "2026-10-13T04:00:00Z",
            "eee5",
            "feature/other",
        ),
    ]
    .join("\n");
    let global = attest("2026-10-13T05:00:00Z", "ccc3", "feature/x");
    let primary = [
        attest("2026-10-13T01:00:00Z", "aaa1", "feature/x"),
        attest("2026-10-13T06:00:00Z", "bbb2", "feature/x"),
        attest("2026-10-13T07:00:00Z", "fff6", "feature/other"),
    ]
    .join("\n");
    let whole = merge_attestation_text(&project, &global, Some(primary.clone()), slug);
    let (cut_project, cut_global, cut_primary) =
        cut_to_pr(&project, &global, Some(primary), "feature/x", "bbb2");
    let cut = merge_attestation_text(&cut_project, &cut_global, cut_primary, slug);
    assert!(cut.lines().count() < whole.lines().count());
    use crate::loopcheck::local_attestation::{in_scope_chain, verify_invocation_ids};
    let chain = in_scope_chain(&whole, "feature/x", "bbb2");
    assert_eq!(chain.len(), 2);
    assert_eq!(in_scope_chain(&cut, "feature/x", "bbb2"), chain);
    assert_eq!(verify_invocation_ids(&cut), verify_invocation_ids(&whole));
}
