use super::*;
use serde_json::json;

#[test]
fn a_falsified_row_reads_exited_only_when_resumable() {
    let mut p = json!({
        "handle": "w", "state": "stalled", "reason": null,
        "last_activity_age_s": 4000, "last_activity_basis": "last-entry",
        "observed_model": {"kind": "observed", "model": "m", "samples": 1},
        "session_id": "sid", "reachability": "unreachable", "basis": "process-gone",
    });
    assert_eq!(
        truth_line(&p),
        "truth w: exited on m (resumable, last activity   1h ago by last-entry) \
             [unreachable: process-gone]"
    );
    p["session_id"] = Value::Null;
    assert!(truth_line(&p).starts_with("truth w: dead on m (falsified,"));
}

#[test]
fn age_is_fixed_width_and_capped() {
    assert_eq!(humanize_age(None), "   ?");
    assert_eq!(humanize_age(Some(59)), " 59s");
    assert_eq!(humanize_age(Some(86400 * 5000)), "999d");
}
