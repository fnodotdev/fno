use super::*;
use serde_json::json;

const NOW: i64 = 1_800_000_000;

fn changed(days_ago: i64) -> Verdict {
    let ts = NOW - days_ago * 86_400;
    serde_json::from_value(json!({
        "verdict": "changed",
        "evidence": "changed since x: a.rs (#885)",
        "latest_ts": ts,
    }))
    .unwrap()
}

fn node(kind: &str, age_days: i64) -> Row {
    let created = chrono::DateTime::from_timestamp(NOW - age_days * 86_400, 0).unwrap();
    serde_json::from_value(json!({"type": kind, "created_at": created.to_rfc3339()})).unwrap()
}

/// An old bug node with a named PR and a measured quiet window closes; each
/// arm that must keep the worker (young node, recurrence, unmeasured
/// recurrence, PR too fresh, no named PR, other verdict, other type) returns
/// None.
#[test]
fn closes_only_an_old_bug_a_named_pr_changed_with_measured_quiet() {
    let bug = node("bug", 8);
    let quiet = |_| Some(false);
    let said = evidence(&bug, &changed(3), NOW, quiet).unwrap();
    assert!(said.contains("(#885)") && said.ends_with("no recurrence since"));

    assert!(evidence(&node("bug", 6), &changed(3), NOW, quiet).is_none());
    assert!(evidence(&bug, &changed(3), NOW, |_| Some(true)).is_none());
    assert!(evidence(&bug, &changed(3), NOW, |_| None).is_none());
    assert!(evidence(&bug, &changed(1), NOW, quiet).is_none());
    let unnamed = Verdict {
        evidence: "a.rs".into(),
        ..changed(3)
    };
    assert!(evidence(&bug, &unnamed, NOW, quiet).is_none());
    let holds = Verdict {
        verdict: "holds".into(),
        ..changed(3)
    };
    assert!(evidence(&bug, &holds, NOW, quiet).is_none());
    assert!(evidence(&node("feature", 8), &changed(3), NOW, quiet).is_none());
}

/// A probe closes only a bug node, and only on exit 0. A blank probe, a
/// failing probe and a non-bug node keep the worker.
#[test]
fn a_probe_counts_only_on_a_bug_node_and_a_clean_exit() {
    let with = |kind: &str, probe: &str| Row {
        probe: Some(probe.into()),
        ..node(kind, 0)
    };
    let here = Path::new(".");
    let bug = with("bug", "true");
    assert_eq!(probe_of(&bug), Some("true"));
    assert!(probe_passes("true", here));
    assert!(!probe_passes("false", here));
    assert!(!probe_passes("exit 3", here));
    assert_eq!(probe_of(&with("bug", "  ")), None);
    assert_eq!(probe_of(&with("feature", "true")), None);
}

/// A plain bug node has no measured recurrence, so a quiet encounter list
/// never reads as a fixed bug.
#[test]
fn a_plain_bug_node_recurrence_is_unmeasured() {
    assert_eq!(recurred(&node("bug", 8), NOW), None);
}
