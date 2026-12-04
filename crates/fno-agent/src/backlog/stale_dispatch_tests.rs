use super::*;
use serde_json::json;

const NOW: i64 = 1_800_000_000;

fn changed(days_ago: i64) -> Value {
    let ts = NOW - days_ago * 86_400;
    json!({"verdict": "changed", "evidence": "changed since x: a.rs (#885)", "latest_ts": ts})
}

fn bug(age_days: i64) -> Value {
    let created = chrono::DateTime::from_timestamp(NOW - age_days * 86_400, 0).unwrap();
    json!({"type": "bug", "created_at": created.to_rfc3339()})
}

/// An old bug node with a named PR and a measured quiet window closes; each
/// arm that must keep the worker (young node, recurrence, unmeasured
/// recurrence, PR too fresh, no PR, other type, other verdict) returns None.
#[test]
fn closes_only_an_old_bug_a_named_pr_changed_with_measured_quiet() {
    let quiet = |_| Some(false);
    let said = evidence(&bug(8), &changed(3), NOW, quiet).unwrap();
    assert!(said.contains("(#885)") && said.ends_with("no recurrence since"));

    assert!(evidence(&bug(6), &changed(3), NOW, quiet).is_none());
    assert!(evidence(&bug(8), &changed(3), NOW, |_| Some(true)).is_none());
    assert!(evidence(&bug(8), &changed(3), NOW, |_| None).is_none());
    assert!(evidence(&bug(8), &changed(1), NOW, quiet).is_none());
    let unnamed = json!({"verdict": "changed", "evidence": "a.rs", "latest_ts": NOW - 3 * 86_400});
    assert!(evidence(&bug(8), &unnamed, NOW, quiet).is_none());
    assert!(evidence(&bug(8), &json!({"verdict": "holds"}), NOW, quiet).is_none());
    let feature = json!({"type": "feature", "created_at": bug(8)["created_at"]});
    assert!(evidence(&feature, &changed(3), NOW, quiet).is_none());
}

/// A plain bug node has no measured recurrence, so a quiet encounter list
/// never reads as a fixed bug.
#[test]
fn a_plain_bug_node_recurrence_is_unmeasured() {
    assert_eq!(recurred(&bug(8), NOW), None);
}
