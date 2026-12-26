use super::*;

#[test]
fn codex_rollout_path_finds_only_matching_session() {
    let root = std::env::temp_dir().join(format!(
        "fno-codex-rollout-path-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let wanted = root.join("rollout-2026-09-24-session-123.jsonl");
    std::fs::write(&wanted, "{}").unwrap();
    std::fs::write(root.join("other-session.jsonl"), "{}").unwrap();
    assert_eq!(codex_rollout_path(Some(&root), "session-123"), Some(wanted));
    assert_eq!(codex_rollout_path(Some(&root), "absent"), None);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_store_that_cannot_be_walked_is_not_an_empty_one() {
    let temp = tempfile::tempdir().unwrap();
    let find = |root: &std::path::Path| find_codex_rollout(Some(root), "session-123");
    assert_eq!(find(temp.path()), Ok(None));
    assert_eq!(find(&temp.path().join("not-made-yet")), Ok(None));
    let file = temp.path().join("not-a-folder");
    std::fs::write(&file, "").unwrap();
    assert_eq!(find(&file), Err(()));
}

#[test]
fn rollout_source_requires_matching_session_metadata() {
    let root = std::env::temp_dir().join(format!(
        "fno-codex-rollout-source-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("rollout-date-session-123.jsonl");
    std::fs::write(
        &path,
        r#"{"type":"session_meta","payload":{"id":"session-123","source":"vscode"}}"#,
    )
    .unwrap();
    assert_eq!(
        codex_rollout_source(Some(&root), "session-123"),
        Some("vscode".into())
    );
    assert_eq!(codex_rollout_source(Some(&root), "other-session"), None);
    std::fs::write(
        &path,
        r#"{"type":"session_meta","payload":{"id":"other-session","source":"vscode"}}"#,
    )
    .unwrap();
    assert_eq!(codex_rollout_source(Some(&root), "session-123"), None);
    std::fs::remove_dir_all(root).unwrap();
}
