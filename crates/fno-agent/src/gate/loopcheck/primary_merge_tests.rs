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
