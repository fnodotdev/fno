use super::*;
use serde_json::json;

fn seed(id: &str, parent: Option<&str>) -> Value {
    let mut n = json!({"id": id, "title": id, "status": "in_progress", "priority": "p2"});
    if let Some(p) = parent {
        n.as_object_mut().unwrap().insert("parent".into(), json!(p));
    }
    n
}

#[test]
fn release_twins_free_only_their_own_children() {
    let mut rows = vec![
        json!({"id": "ab-11111111", "status": "in_progress"}),
        json!({"id": "ab-22222222", "contained_in": "ab-11111111",
                   "parent": "ab-11111111", "pr_number": 7,
                   "pr_url": "https://github.com/acme/widget/pull/7"}),
        json!({"id": "ab-33333333", "parent": "ab-11111111"}),
        json!({"id": "ab-44444444", "parent": "ab-11111111",
                   "status": "done", "completed_at": "2026-01-01T00:00:00+00:00"}),
    ];
    let owner = json!({"id": "ab-11111111", "pr_number": 7,
                           "pr_url": "https://github.com/acme/widget/pull/7"});
    let mut with_owner = vec![owner];
    with_owner.extend(rows.clone());
    let freed = release_contained_children(&mut with_owner, "ab-11111111");
    assert_eq!(freed, vec!["ab-22222222".to_string()]);
    let row = with_owner
        .iter()
        .find(|e| text_at(e, "id") == Some("ab-22222222"))
        .unwrap();
    assert!(row.get("contained_in").is_none());
    assert_eq!(
        row.get("released_from").and_then(Value::as_str),
        Some("ab-11111111")
    );
    // The inherited ref (7 in the owner's name) dropped.
    assert!(row.get("pr_number").and_then(Value::as_i64).is_none());

    let parent_freed = release_parented_children(&mut rows, "ab-11111111");
    assert_eq!(
        parent_freed,
        vec!["ab-22222222".to_string(), "ab-33333333".to_string()],
        "every non-done parented child frees; done keeps parent as history"
    );
}

#[test]
fn contain_release_lifts_a_child_and_refuses_an_uncontained_one() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let rows = vec![
        json!({"id": "ab-11111111", "title": "owner", "status": "in_progress"}),
        json!({"id": "ab-22222222", "title": "kid", "status": "ready",
                   "contained_in": "ab-11111111", "parent": "ab-11111111",
                   "containment_surfaces": ["a.rs"]}),
        json!({"id": "ab-33333333", "title": "free", "status": "ready"}),
    ];
    graph_store::seed_rows(&graph, &rows).unwrap();
    assert_eq!(
        release_write(&graph, &["ab-33333333".into()]),
        2,
        "a node that is not contained refuses"
    );
    assert_eq!(release_write(&graph, &["ab-22222222".into()]), 0);
    let rows = graph_store::read_rows(&graph).unwrap();
    let kid = rows
        .iter()
        .find(|e| text_at(e, "id") == Some("ab-22222222"))
        .unwrap();
    assert!(kid.get("contained_in").is_none());
    assert!(kid.get("containment_surfaces").is_none());
    assert!(text_at(kid, "parent").is_none());
    assert_eq!(text_at(kid, "released_from"), Some("ab-11111111"));
}

#[test]
fn reopen_demotes_the_completed_pr() {
    let mut row = json!({
        "id": "ab-11111111",
        "status": "done",
        "completed_at": "2026-10-22T14:06:46+00:00",
        "pr_number": 3728,
        "pr_url": "https://github.com/o/r/pull/3728",
        "merge_status": "MERGED",
    });
    clear_completion_fields(&mut row, "work remains", "idea", None);
    assert_eq!(row.get("pr_number").and_then(Value::as_i64), None);
    assert_eq!(row.get("pr_url").and_then(Value::as_str), None);
    assert_eq!(row.get("merge_status").and_then(Value::as_str), None);
    assert_eq!(row.get("status").and_then(Value::as_str), Some("idea"));
    let extras = row.get("additional_prs").and_then(Value::as_array).unwrap();
    assert_eq!(extras.len(), 1);
    assert_eq!(extras[0].get("number").and_then(Value::as_i64), Some(3728));
    assert_eq!(
        extras[0].get("merge_status").and_then(Value::as_str),
        Some("MERGED"),
        "the recorded outcome travels with the history row"
    );
    assert_eq!(
        extras[0].get("history").and_then(Value::as_bool),
        Some(true),
        "the row is marked history, not a promised ship"
    );

    // A second reopen of the same node must not duplicate the row: the
    // primary is set again (a new ship stamped it) and the history row
    // already carries that number.
    let history = extras[0].clone();
    row.as_object_mut()
        .unwrap()
        .insert("pr_number".into(), json!(3728));
    row.as_object_mut()
        .unwrap()
        .insert("additional_prs".into(), json!([history]));
    clear_completion_fields(&mut row, "work remains", "idea", None);
    let extras = row.get("additional_prs").and_then(Value::as_array).unwrap();
    assert_eq!(extras.len(), 1);
}

#[test]
fn cycle_guard_walks_the_parent_chain() {
    let rows = vec![
        seed("ab-11111111", None),
        seed("ab-22222222", Some("ab-11111111")),
        seed("ab-33333333", Some("ab-22222222")),
    ];
    assert!(would_create_cycle(&rows, "ab-11111111", "ab-33333333"));
    assert!(!would_create_cycle(&rows, "ab-33333333", "ab-11111111"));
    assert!(would_create_cycle(&rows, "ab-22222222", "ab-22222222"));
}

#[test]
fn cascade_closes_an_ancestor_whose_children_all_closed() {
    let mut rows = vec![
        seed("ab-ffffffff", None),
        seed("ab-aaaaaaaa", Some("ab-ffffffff")),
        seed("ab-bbbbbbbb", Some("ab-ffffffff")),
    ];
    let idx = rows
        .iter()
        .position(|e| text_at(e, "id") == Some("ab-aaaaaaaa"))
        .unwrap();
    apply_completion_fields(&mut rows[idx], false);
    let idx = rows
        .iter()
        .position(|e| text_at(e, "id") == Some("ab-bbbbbbbb"))
        .unwrap();
    apply_completion_fields(&mut rows[idx], false);
    // The closer stamp: the row names who closed it, whatever the
    // ambient identity resolved to (null session reads user).
    let closer = &rows[idx]["closed_by"];
    assert!(closer["session"].is_null() || closer["session"].is_string());
    assert!(closer["actor_kind"].is_string());
    let closed = cascade_close_parents(&mut rows, "ab-bbbbbbbb", &Default::default());
    assert!(closed.contains(&"ab-ffffffff".to_string()), "{closed:?}");
    let epic = rows
        .iter()
        .find(|e| text_at(e, "id") == Some("ab-ffffffff"))
        .unwrap();
    assert_eq!(
        text_at(epic, "completion_note"),
        Some("auto-closed: all children complete")
    );
}

#[test]
fn contain_refuses_an_epic_owner_and_names_the_parent_route() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let rows = vec![
        json!({"id": "ab-11111111", "title": "epic", "type": "epic", "status": "in_progress"}),
        json!({"id": "ab-22222222", "title": "feat", "type": "feature", "status": "in_progress"}),
        json!({"id": "ab-33333333", "title": "bug", "type": "bug", "status": "ready"}),
    ];
    graph_store::seed_rows(&graph, &rows).unwrap();
    let ids = ["ab-33333333".to_string()];
    assert_eq!(contain_write(&graph, "ab-11111111", &ids, &[]), 2);
    let rows = graph_store::read_rows(&graph).unwrap();
    let bug = rows
        .iter()
        .find(|e| text_at(e, "id") == Some("ab-33333333"))
        .unwrap();
    assert!(
        bug.get("contained_in").is_none(),
        "a refusal writes nothing"
    );
    let epic = rows
        .iter()
        .find(|e| text_at(e, "id") == Some("ab-11111111"))
        .unwrap();
    assert!(refuse_epic_owner(epic, "ab-11111111")
        .unwrap()
        .contains("parent=ab-11111111"));
    assert_eq!(contain_write(&graph, "ab-22222222", &ids, &[]), 0);
}

#[test]
fn a_superseded_child_never_blocks_its_epic_from_done() {
    let superseded = json!({
        "id": "x-kid", "parent": "x-epic", "status": "superseded",
        "superseded_by": "x-next",
        "supersession": {"successor": "x-next", "verified_at": null},
    });
    let rows = vec![json!({"id": "x-epic"}), superseded.clone()];
    // Positive control: the unverified record still reads live to the sweeps.
    assert_eq!(live_child_ids(&rows, "x-epic"), vec!["x-kid".to_string()]);
    assert!(blocking_child_ids(&rows, "x-epic").is_empty());
    let rows = vec![
        json!({"id": "x-epic"}),
        superseded,
        seed("x-open", Some("x-epic")),
    ];
    assert_eq!(
        blocking_child_ids(&rows, "x-epic"),
        vec!["x-open".to_string()]
    );
}
