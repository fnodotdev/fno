use super::*;
use serde_json::json;

#[test]
fn only_cascade_closes_the_owner_pr_never_names_are_listed() {
    let note =
        "auto-closed: shipped inside x-owner (PR #9); cost and session are recorded on x-owner";
    let entries = vec![
        json!({"id": "x-owner", "pr_number": "9"}),
        json!({"id": "x-surface", "contained_in": "x-owner",
                   "completed_at": "2026-10-01T00:00:00Z", "completion_note": note}),
        json!({"id": "x-named", "contained_in": "x-owner",
                   "completed_at": "2026-10-01T00:00:00Z", "completion_note": note}),
        json!({"id": "x-hand", "contained_in": "x-owner",
                   "completed_at": "2026-10-01T00:00:00Z", "completion_note": "done by hand"}),
        json!({"id": "x-open", "contained_in": "x-owner"}),
    ];
    let names: BTreeMap<String, Vec<String>> =
        [("x-owner".to_string(), vec!["x-named".to_string()])].into();
    assert_eq!(
        unnamed_contained_closes(&entries, &names),
        vec![("x-surface".to_string(), "x-owner".to_string(), 9)]
    );
    assert!(unnamed_contained_closes(&entries, &BTreeMap::new()).is_empty());
}
