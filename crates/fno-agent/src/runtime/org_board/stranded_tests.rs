use super::*;

#[test]
fn porcelain_parses_linked_trees_and_skips_main_and_bare() {
    let text = "\
worktree /repo/main
HEAD abc111
branch refs/heads/main

worktree /base/repo/x-eeee
HEAD abc222
branch refs/heads/feature/x-eeee

worktree /repo/bare
bare

worktree /base/repo/x-detached
HEAD abc333
detached

";
    let trees = parse_worktree_porcelain(text);
    assert_eq!(trees.len(), 2, "{trees:?}");
    assert_eq!(trees[0].0, PathBuf::from("/base/repo/x-eeee"));
    assert_eq!(trees[0].1.as_deref(), Some("refs/heads/feature/x-eeee"));
    assert_eq!(trees[1].0, PathBuf::from("/base/repo/x-detached"));
    assert!(trees[1].1.is_none());
}

#[test]
fn candidates_take_lead_priority_live_nodes_only() {
    let entries = vec![
        json!({"id": "x-eeee", "priority": "p1", "status": "ready"}),
        json!({"id": "x-9999", "priority": "p2", "status": "in_progress"}),
        json!({"id": "x-dddd", "priority": "p1", "status": "done"}),
        json!({"id": "x-defer", "priority": "p1", "status": "deferred"}),
    ];
    let candidates = stranded_candidates(&entries);
    assert!(candidates.contains_key("x-eeee"));
    assert!(!candidates.contains_key("x-9999"));
    assert!(!candidates.contains_key("x-dddd"));
    assert!(!candidates.contains_key("x-defer"));
}
