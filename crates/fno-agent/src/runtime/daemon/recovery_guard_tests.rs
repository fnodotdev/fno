use super::*;

#[test]
fn lead_recovery_guard_names_the_unfinished_binding_and_releases_on_done() {
    let mut rows = vec![
        json!({"id": "recovery-node", "slug": "codex-turn-that-ends-error-is", "status": "in_progress"}),
    ];
    assert_eq!(codex_lead_recovery_blocker(&rows), Some("recovery-node"));
    rows[0]["status"] = json!("done");
    assert_eq!(codex_lead_recovery_blocker(&rows), None);
    rows[0]["status"] = json!("in_progress");
    rows[0]["deferred_kind"] = json!("operator_request");
    assert_eq!(codex_lead_recovery_blocker(&rows), Some("recovery-node"));
    rows[0]["status"] = json!("deferred");
    assert_eq!(codex_lead_recovery_blocker(&rows), Some("recovery-node"));
    rows[0]["merge_status"] = json!("merged");
    assert_eq!(codex_lead_recovery_blocker(&rows), None);
    assert_eq!(codex_lead_recovery_blocker(&[]), None);
}
