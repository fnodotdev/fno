use super::*;

#[test]
fn pane_answers_match_the_python_vocabulary() {
    assert_eq!(
        permission_pane_tokens("claude", "bypassPermissions").unwrap(),
        vec!["--permission-mode", "bypassPermissions"]
    );
    assert_eq!(
        permission_pane_tokens("codex", "full-auto").unwrap(),
        vec!["--full-auto"]
    );
    // fno's own builtin rides the same bypass flag -Y rides, so a pane
    // demote cannot silently weaken the configured posture.
    assert_eq!(
        permission_pane_tokens("codex", "bypassPermissions").unwrap(),
        vec!["--dangerously-bypass-approvals-and-sandbox"]
    );
    // The thread lane translates the builtin to the same posture now, so
    // `permission_mappable` answers yes for the word on both lanes.
    assert!(permission_mappable("codex", "bypassPermissions", "thread").unwrap());
    assert_eq!(
        permission_pane_tokens("codex", "workspace-write:on-request").unwrap(),
        vec![
            "--sandbox",
            "workspace-write",
            "--ask-for-approval",
            "on-request",
            "-c",
            BOUNDED_NETWORK_OVERRIDE
        ]
    );
    assert_eq!(
        permission_pane_tokens("gemini", "yolo").unwrap(),
        vec!["--yolo"]
    );
    assert_eq!(
        permission_pane_tokens("agy", "skip").unwrap(),
        vec!["--dangerously-skip-permissions"]
    );
    assert_eq!(
        permission_pane_tokens("cursor-agent", "force").unwrap(),
        vec!["--force"]
    );
    assert!(permission_pane_tokens("pi", "yolo").is_err());
    assert!(permission_pane_tokens("codex", "banana").is_err());
    assert!(permission_pane_tokens("nonexistent", "yolo").is_err());
}

/// AC4-HP: the codex thread lane carries the axis, per the capability
/// table, and a mapped pair form resolves natively there. An undeclared
/// lane answers false; a DECLARED lane with an unmappable mode refuses
/// with the harness's own vocabulary (AC4-ERR).
#[test]
fn the_capability_table_declares_the_codex_thread_lane() {
    assert!(permission_mappable("codex", "workspace-write:on-request", "thread").unwrap());
    assert!(!permission_mappable("opencode", "auto", "thread").unwrap());
    assert!(!permission_mappable("pi", "yolo", "thread").unwrap());
    let err = permission_mappable("codex", "banana", "thread")
        .expect_err("a declared lane refuses an unmappable mode by name");
    assert!(err.contains("banana"), "got: {err}");
    assert!(permission_mappable("claude", "bypassPermissions", "bg").unwrap());
    assert!(!permission_mappable("codex", "yolo", "headless").unwrap_or(false));
}
