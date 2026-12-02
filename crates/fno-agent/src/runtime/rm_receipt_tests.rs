use serde_json::json;

use super::stop_receipt_suffix;

#[test]
fn stop_receipt_suffix_names_the_ended_pids_after_an_escalation() {
    let result = json!({"stopped": true, "stopped_by": "pid", "pids": [4242]});
    assert_eq!(
        stop_receipt_suffix(&result),
        " (ended pid 4242 after the stop ask)"
    );
}

#[test]
fn stop_receipt_suffix_is_claims_only_without_an_escalation() {
    // A shellout stop (the ask alone ended the worker) prints exactly
    // today's line; the escalation suffix never appears.
    assert_eq!(
        stop_receipt_suffix(&json!({"stopped_by": "shellout", "pids": [4242]})),
        ""
    );
    assert_eq!(stop_receipt_suffix(&json!({})), "");
}
