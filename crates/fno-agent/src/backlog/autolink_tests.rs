use super::*;
use serde_json::json;

fn epic(id: &str, title: &str, domain: &str, status: &str) -> Value {
    json!({"id": id, "title": title, "type": "epic", "status": status, "domain": domain})
}

#[test]
fn linked_receipt_names_score_and_undo() {
    let epic_row = json!({"id": "x-e0aa0001", "title": "Deployment pipeline hardening",
        "type": "epic", "domain": "code", "status": "ready", "project": "filing-project"});
    let node = json!({"id": "ab-new", "title": "Deployment pipeline hardening phase two",
                          "type": "feature", "domain": "code", "project": "filing-project"});
    let foreign = json!({
        "id": "x-foreign", "title": "Deployment pipeline hardening phase two",
        "type": "epic", "domain": "code", "status": "ready", "project": "other-project"
    });
    let entries = vec![epic_row.clone(), foreign, node.clone()];
    let mut stored = node.clone();
    let applied = apply(&mut stored, &entries);
    assert_eq!(stored.pointer("/parent"), Some(&json!("x-e0aa0001")));
    assert!(applied.first().is_some_and(|line| line.contains("undo:")));
    let unscoped = json!({"id": "ab-unscoped", "title": "Deployment pipeline hardening phase two",
        "type": "feature", "domain": "code"});
    assert_eq!(
        resolve(&unscoped, std::slice::from_ref(&epic_row), None).kind,
        "linked"
    );
    let r = resolve(&node, &entries, None);
    assert_eq!(r.kind, "linked");
    let lines = receipt_lines(&r, "ab-new", &entries);
    assert_eq!(
            lines[0],
            "rollup: auto-linked ab-new -> x-e0aa0001 \"Deployment pipeline hardening\" (score 0.70); undo: fno backlog update ab-new parent=null"
        );
}

#[test]
fn exempt_when_parent_set_or_bulk_or_no_epics() {
    let parented = json!({"id": "ab-x", "title": "T", "type": "feature", "parent": "x-epic0001"});
    let r = resolve(&parented, &[epic("x-epic0001", "E", "code", "ready")], None);
    assert_eq!(r.kind, "exempt");
    assert_eq!(r.reason, "parent already set");

    let bulk = json!({"id": "ab-y", "title": "T", "type": "roadmap"});
    let r = resolve(&bulk, &[epic("x-epic0001", "E", "code", "ready")], None);
    assert_eq!(r.kind, "exempt");

    let opted_out = json!({"id":"ab-opt", "type":"feature", "orphan_ok":"independent task"});
    let borrowed = BTreeMap::new();
    let borrowed: BTreeMap<String, &Value> = borrowed;
    assert!(!is_orphan(&opted_out, &borrowed));
    let lone = json!({"id":"ab-lone", "type":"feature", "status":"idea"});
    assert!(is_orphan(&lone, &borrowed));
    let mission = epic("x-epic", "Mission", "code", "ready");
    let index = BTreeMap::from([("x-epic".to_string(), &mission)]);
    let child = json!({"id":"ab-child", "type":"feature", "parent":"x-epic"});
    assert!(!is_orphan(&child, &index));

    assert_eq!(resolve(&opted_out, &[], None).kind, "exempt");

    // No live epic in the graph: exempt with the named reason.
    let done = epic("x-old", "Old mission", "code", "done");
    let node = json!({"id": "ab-z", "title": "T", "type": "feature"});
    let r = resolve(&node, &[done], None);
    assert_eq!(r.kind, "exempt");
    assert_eq!(r.reason, "no epics in graph");
}
