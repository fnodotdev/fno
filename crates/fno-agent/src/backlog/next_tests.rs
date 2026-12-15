use super::*;

#[test]
fn a_guard_reason_names_itself_and_only_the_stale_quarantine_reads_quarantined() {
    assert_eq!(guard_receipt_label("user-only"), "user-only");
    assert_eq!(guard_receipt_label("scope-ask"), "scope-ask");
    assert_eq!(guard_receipt_label("held:q7"), "held:q7");
    assert_eq!(guard_receipt_label("stale-quarantine"), "quarantined");
    assert_eq!(guard_receipt_label("contained:x-1"), "contained");
    assert_eq!(guard_receipt_label("design-stage"), "design");
    assert_eq!(guard_receipt_label("idea-stage"), "idea");
}

#[test]
fn a_user_only_node_with_a_plan_prints_user_only_in_the_starvation_receipts() {
    let entries = vec![json!({
        "id": "x-1", "status": "ready", "plan_path": "p.md", "tags": ["user-only"],
    })];
    let receipts = starvation_receipts(
        &entries,
        None,
        true,
        None,
        &BTreeSet::new(),
        0,
        30,
        &BTreeMap::new(),
        None,
        None,
    );
    assert_eq!(receipts, vec![("x-1".to_string(), "user-only".to_string())]);
}
