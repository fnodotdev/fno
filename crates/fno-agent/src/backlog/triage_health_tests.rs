use super::*;

/// A forced close lives in the store, never in a raw journal file, and one
/// from before the journal moved still excuses its node.
#[test]
fn forced_closes_are_read_from_the_space_and_the_checkout_history() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let _spaces = crate::claims::EnvVarGuard::set(
        "FNO_SPACES_DIR",
        td.path().join("spaces").to_str().unwrap(),
    );
    let root = td.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    for (journal, node, pr) in [
        (crate::paths::checkout_journal(&root), "x-aaaa", 1),
        (crate::paths::project_journal(&root), "x-bbbb", 2),
    ] {
        let row = json!({
            "ts": "2026-12-20T00:00:00Z", "type": "backlog_done_forced", "source": "backlog",
            "data": {"node_id": node, "force_reason": "r", "pr_number": pr, "pr_state": "CLOSED"},
        });
        crate::event_store::append_envelope(&journal, &row.to_string(), None).unwrap();
    }
    let forced = forced_close_receipts(&[root]);
    assert!(
        forced.contains(&("x-aaaa".to_string(), Some(1))),
        "{forced:?}"
    );
    assert!(
        forced.contains(&("x-bbbb".to_string(), Some(2))),
        "{forced:?}"
    );
}
