use super::*;
use serde_json::json;

#[test]
fn the_column_ladder_routes_like_render() {
    let by_id = BTreeMap::new();
    let empty = BTreeSet::new();
    let effective = BTreeMap::new();
    let col = |e: &Value| kanban_column(e, &empty, &effective, &by_id, &empty).unwrap_or_default();
    assert_eq!(col(&json!({"type": "roadmap", "priority": "p1"})), "");
    assert_eq!(col(&json!({"completed_at": "2026-01-01"})), "Done");
    assert_eq!(col(&json!({"status": "done"})), "Done");
    assert_eq!(col(&json!({"status": "deferred"})), "");
    assert_eq!(col(&json!({"status": "superseded"})), "");
    assert_eq!(col(&json!({"status": "in_progress"})), "In Progress");
    assert_eq!(col(&json!({"queued_at": "2026-01-01"})), "Triage");
    assert_eq!(col(&json!({"priority": "p0"})), "Now");
    assert_eq!(col(&json!({})), "Next");
    assert_eq!(col(&json!({"priority": "p3"})), "Later");
}

#[test]
fn find_node_index_ambiguity_names_the_candidates() {
    let entries = vec![json!({"id": "ab-1234000"}), json!({"id": "ab-1234abcd"})];
    let (hit, line) = crate::backlog_ready::find_node_index(&entries, "ab-1234");
    assert!(hit.is_none());
    assert_eq!(
        line,
        Some("[graph] ambiguous prefix 'ab-1234' matches: ab-1234000, ab-1234abcd".to_string())
    );
    let (hit, line) = crate::backlog_ready::find_node_index(&entries, "ab-1234000");
    assert_eq!(hit, Some(0));
    assert!(line.is_none());
}
