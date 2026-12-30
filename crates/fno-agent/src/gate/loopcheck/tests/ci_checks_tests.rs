use super::*;

/// A `fail` bucket is a verdict, beside any number of cancels.
#[test]
fn ci_conclusion_fail_beside_cancels_is_failure() {
    let checks = serde_json::json!([
        {"name": "deploy", "state": "CANCELLED", "bucket": "cancel"},
        {"name": "smoke", "state": "FAILED", "bucket": "fail"}
    ]);
    assert_eq!(
        compute_ci_conclusion(&checks).unwrap(),
        CiConclusion::Failure(Some("smoke".to_string()))
    );
    // An old ci-required red waits for the rerun it sums up. A real failure
    // beside it, or nothing left to run, is a verdict.
    for (job, other, failed) in [
        ("pass", "pending", false),
        ("fail", "pending", true),
        ("pass", "pass", true),
    ] {
        let checks = serde_json::json!([
            {"name": "ci-required", "bucket": "fail"},
            {"name": "docs", "bucket": job},
            {"name": "sandbox-e2e", "bucket": other}
        ]);
        let (conclusion, _, _) = classify_checks_payload(&checks).unwrap();
        assert_eq!(
            matches!(conclusion, CiConclusion::Failure(_)),
            failed,
            "docs {job}, sandbox-e2e {other}"
        );
    }
}

/// An unknown or missing bucket fails closed as Pending, never green.
#[test]
fn ci_conclusion_unknown_bucket_fails_closed() {
    let unknown = serde_json::json!([
        {"name": "ci", "state": "SUCCESS", "bucket": "mystery"}
    ]);
    assert_eq!(
        compute_ci_conclusion(&unknown).unwrap(),
        CiConclusion::Pending
    );

    let missing = serde_json::json!([{"name": "ci", "state": "SUCCESS"}]);
    assert_eq!(
        compute_ci_conclusion(&missing).unwrap(),
        CiConclusion::Pending
    );
}
