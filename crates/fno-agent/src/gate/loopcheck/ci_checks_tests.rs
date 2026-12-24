use super::*;
use serde_json::json;

#[test]
fn outside_hold_only_reads_failed_holds_and_ignores_cancels() {
    // Two failed holds plus a cancelled own run: still outside-hold-only.
    let payload = json!([
        {"name": "channel (fno-sh-fresh)", "bucket": "fail"},
        {"name": "channel (fno-sh-fresh)", "bucket": "fail"},
        {"name": "rust-ci", "bucket": "cancel"}
    ]);
    assert!(outside_hold_only(&payload));
    // The ci-required aggregate is red because the hold is.
    let summed = json!([
        {"name": "channel (fno-sh-fresh)", "bucket": "fail"},
        {"name": "ci-required", "bucket": "fail"}
    ]);
    assert!(outside_hold_only(&summed));
    // One real failing check flips it: the red is work.
    let mixed = json!([
        {"name": "channel (fno-sh-fresh)", "bucket": "fail"},
        {"name": "rust-ci", "bucket": "fail"}
    ]);
    assert!(!outside_hold_only(&mixed));
    // A cancelled hold alone is no failure at all.
    let only_cancel = json!([{"name": "channel (fno-sh-fresh)", "bucket": "cancel"}]);
    assert!(!outside_hold_only(&only_cancel));
    let only_aggregate = json!([{"name": "ci-required", "bucket": "fail"}]);
    assert!(!outside_hold_only(&only_aggregate));
}
