use super::*;
use serde_json::json;

const NOW: i64 = 1_800_000_000;

fn changed(ts: i64) -> Value {
    json!({"verdict": "changed", "evidence": "changed since x: a.rs (#885)", "latest_ts": ts})
}

fn created(days_ago: i64) -> String {
    chrono::DateTime::from_timestamp(NOW - days_ago * 86_400, 0)
        .unwrap()
        .to_rfc3339()
}

fn bug(age_days: i64, encounters: Value) -> Value {
    json!({"type": "bug", "created_at": created(age_days), "encounters": encounters})
}

/// An old bug node with a named PR and no recurrence closes; each arm that
/// must keep the worker (young node, recurrence, no PR, other type, other
/// verdict) returns None.
#[test]
fn closes_only_an_old_bug_a_named_pr_changed_with_no_recurrence() {
    let old = bug(8, json!([]));
    let ts = NOW - 86_400;
    let said = evidence(&old, &changed(ts), NOW).unwrap();
    assert!(said.contains("(#885)") && said.ends_with("no recurrence since"));

    assert!(evidence(&bug(6, json!([])), &changed(ts), NOW).is_none());
    let again = bug(8, json!([{"created_at": created(0)}]));
    assert!(evidence(&again, &changed(ts), NOW).is_none());
    let before = bug(8, json!([{"created_at": created(3)}]));
    assert!(evidence(&before, &changed(ts), NOW).is_some());
    let unnamed = json!({"verdict": "changed", "evidence": "a.rs", "latest_ts": ts});
    assert!(evidence(&old, &unnamed, NOW).is_none());
    assert!(evidence(&old, &json!({"verdict": "holds"}), NOW).is_none());
    let feature = json!({"type": "feature", "created_at": created(8)});
    assert!(evidence(&feature, &changed(ts), NOW).is_none());
}
