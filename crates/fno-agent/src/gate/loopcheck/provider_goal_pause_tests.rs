use super::should_pause_codex_goal;

#[test]
fn unreadable_drain_never_enters_the_codex_quiet_park() {
    assert!(should_pause_codex_goal(Some("codex"), true));
    assert!(!should_pause_codex_goal(Some("codex"), false));
    assert!(!should_pause_codex_goal(Some("claude"), true));
}
