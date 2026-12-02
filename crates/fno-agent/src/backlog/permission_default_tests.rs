use super::*;

#[test]
fn claude_defaults_to_auto_and_other_harnesses_keep_the_builtin() {
    assert_eq!(spawn_permission_default("claude"), "auto");
    for harness in ["codex", "opencode", "gemini", "agy", "pi", "footnote", ""] {
        assert_eq!(
            spawn_permission_default(harness),
            SPAWN_PERMISSION_BUILTIN,
            "harness {harness:?} must keep the builtin answer"
        );
    }
}
