use super::*;
use crate::loopcheck::Freshness;
use crate::loopcheck::{classify_coverage, classify_coverage_tiled, mark_owed_verdicts};

/// Copy of the loopcheck test fixture: this module answers its own
/// question with its own fixtures, and the helper is three fields of JSON.
fn attestation_line_on_branch(reviewer: &str, head: &str, verdict: &str, branch: &str) -> String {
    serde_json::json!({
        "type": "review_attestation",
        "data": {"reviewer": reviewer, "head_sha": head, "verdict": verdict,
                 "attester_session_id": "sess-author", "branch": branch}
    })
    .to_string()
}

#[test]
fn the_origin_key_is_never_absent_from_a_serialized_local_verdict() {
    // A read whose process resolved no authoring session (a
    // carried_base_sync row re-read from a cwd whose target manifest is
    // elsewhere) classifies the local verdict Unmeasured: a concrete
    // attester id is on the row, only the comparison failed - and that is
    // the shape of the author's own re-read. An attester-absent env_only
    // row reads unknown instead. The key is
    // always present either way; Unknown used to be SKIPPED on serialize,
    // and a consumer reading absent as "not self_attested" cleared a PR
    // whose only review was the author's own.
    let events = attestation_line_on_branch("code-review", "h", "pass", "feature/x");
    let unmeasured = classify_coverage(
        &[],
        &[],
        &events,
        &[],
        true,
        None,
        &|_| Freshness::Fresh,
        "feature/x",
        "h",
    );
    let row = serde_json::to_value(&unmeasured.verdicts).unwrap();
    let v = row
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["producer"] == "local_attestation")
        .unwrap();
    assert_eq!(v["attestation_origin"], serde_json::json!("unmeasured"));

    let measured = classify_coverage(
        &[],
        &[],
        &events,
        &[],
        true,
        Some("sess-author"),
        &|_| Freshness::Fresh,
        "feature/x",
        "h",
    );
    let row = serde_json::to_value(&measured.verdicts).unwrap();
    let v = row
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["producer"] == "local_attestation")
        .unwrap();
    assert_eq!(v["attestation_origin"], serde_json::json!("self_attested"));

    // Origin never gates, so the unmeasured-authorship row stays
    // covered: the recorded origin is a fact on the row, not a gate.
    assert_eq!(unmeasured.coverage, Coverage::Covered(1));
}

#[test]
fn an_owed_absent_reviewer_still_wins() {
    let events = attestation_line_on_branch("code-review", "oldhead", "pass", "feature/x");
    let mut rep = classify_coverage_tiled(
        &[],
        &[],
        &events,
        &["gemini-code-assist".to_string()],
        true,
        Some("sess-author"),
        &|_| Freshness::Stale,
        "feature/x",
        "currenthead",
        None,
        None,
        false,
    );
    mark_owed_verdicts(&mut rep, &["gemini-code-assist".to_string()]);
    let line = coverage_receipt_line(&rep, None, None);
    assert!(line.contains("waiting on gemini-code-assist"), "{line}");
    assert!(!line.contains("reviewed an older commit"), "{line}");
}
