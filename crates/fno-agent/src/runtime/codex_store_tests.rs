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
