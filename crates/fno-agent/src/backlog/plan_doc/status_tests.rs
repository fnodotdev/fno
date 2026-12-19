use super::*;

#[test]
fn aliases_resolve_on_read() {
    assert_eq!(canonical_status(Some("shipped")), "in_review");
    assert_eq!(canonical_status(Some("archived")), "superseded");
    assert_eq!(canonical_status(Some("stub")), "idea");
    assert_eq!(canonical_status(Some("draft")), "design");
    assert_eq!(canonical_status(Some("Ready")), "ready");
    assert_eq!(canonical_status(Some("'done'")), "done");
    assert_eq!(canonical_status(None), "");
    assert_eq!(canonical_status(Some("weird")), "weird");
}

#[test]
fn forward_only_projection() {
    assert_eq!(
        project_plan_status(Some("ready"), "in_review"),
        Some("in_review".into())
    );
    assert_eq!(
        project_plan_status(Some("shipped"), "done"),
        Some("done".into())
    );
    // Backward moves refused.
    assert_eq!(project_plan_status(Some("in_review"), "claimed"), None);
    assert_eq!(project_plan_status(Some("done"), "ready"), None);
    // Gated states write nothing.
    assert_eq!(project_plan_status(Some("ready"), "blocked"), None);
    assert_eq!(project_plan_status(Some("ready"), "deferred"), None);
    assert_eq!(project_plan_status(Some("ready"), "in_progress"), None);
    // Identity is a no-op.
    assert_eq!(project_plan_status(Some("ready"), "ready"), None);
    // Terminals never rewritten forward.
    assert_eq!(project_plan_status(Some("superseded"), "done"), None);
}
