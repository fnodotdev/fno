use super::*;
use serde_json::json;

#[test]
fn own_session_continuation_never_supersedes() {
    let events = vec![json!({
        "ts": "2026-10-25T10:00:00Z",
        "type": "delegated",
        "node_id": "x-1",
        "data": {"from_session": "s1", "node_id": "x-1", "generation": 1},
    })];
    assert_eq!(
        superseded_by_later_event(&events, "x-1", "2026-10-24T00:00:00Z", Some("s1")),
        None
    );
    assert_eq!(
        superseded_by_later_event(&events, "x-1", "2026-10-24T00:00:00Z", Some("s2")),
        Some("superseded_by_later_event:delegated".to_string())
    );
}

#[test]
fn duplicate_generation_refuses_a_foreign_mint() {
    let events = vec![json!({
        "ts": "2026-10-24T10:00:00Z",
        "type": "delegated",
        "data": {"node_id": "x-1", "harness": "claude", "generation": 2, "from_session": "other"},
    })];
    assert!(detect_duplicate_generation(
        &events,
        "x-1",
        Some("claude"),
        2,
        "mine"
    ));
    // Own-session delegated events do not trip it.
    let own = vec![json!({
        "ts": "2026-10-24T10:00:00Z",
        "type": "delegated",
        "data": {"node_id": "x-1", "harness": "claude", "generation": 2, "from_session": "mine"},
    })];
    assert!(!detect_duplicate_generation(
        &own,
        "x-1",
        Some("claude"),
        2,
        "mine"
    ));
}

#[test]
fn the_gate_fails_closed_on_every_axis() {
    let receipt = super::super::model::build_receipt(
        "x-1",
        "s1",
        "do",
        1,
        "r",
        "/definitely/not/a/worktree",
        "b",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "cmd",
        None,
        "2026-10-24T00:00:00Z",
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    let events: Vec<Value> = Vec::new();
    // dead worktree
    let res = revalidate(&receipt, "", "", false, None, None, &events, None);
    assert_eq!(res.reason, "dead_worktree");
    // foreign claim (worktree exists=false still outranks; test the arm
    // directly with an existing path)
    let res = revalidate(
        &receipt,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "b",
        true,
        Some("someone-else"),
        None,
        &events,
        None,
    );
    assert_eq!(res.reason, "foreign_claim");
    // stale head
    let res = revalidate(
        &receipt,
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "b",
        true,
        None,
        None,
        &events,
        None,
    );
    assert_eq!(res.reason, "stale_head");
    // stale branch
    let res = revalidate(
        &receipt,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "other",
        true,
        None,
        None,
        &events,
        None,
    );
    assert_eq!(res.reason, "stale_branch");
    // ok
    let res = revalidate(
        &receipt,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "b",
        true,
        None,
        None,
        &events,
        None,
    );
    assert!(res.ok);
}
