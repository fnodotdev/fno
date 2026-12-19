use super::merge;
use serde_json::json;

/// One refusal refuses the call and carries every refusal reason, while
/// a notice from another guard rides along; with no refusal the notices
/// join and the rewrite passes through; nothing at all is `{}`.
#[test]
fn merge_refuses_on_any_deny_and_otherwise_joins_advice() {
    let deny = json!({"decision": "block", "reason": "no",
            "hookSpecificOutput": {"hookEventName": "PreToolUse",
                "permissionDecision": "deny", "permissionDecisionReason": "no"}});
    let warn = json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
            "permissionDecision": "allow", "permissionDecisionReason": "heads up",
            "additionalContext": "heads up"}, "systemMessage": "heads up"});
    let rewrite = json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
            "permissionDecision": "allow", "permissionDecisionReason": "named",
            "updatedInput": {"command": "x --name y"}, "additionalContext": "named"}});

    let refused = merge(&["{}".into(), deny.to_string(), warn.to_string()]);
    assert_eq!(refused["decision"], "block");
    assert_eq!(refused["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(refused["reason"], "no");
    assert_eq!(
        refused["hookSpecificOutput"]["additionalContext"],
        "heads up"
    );
    assert!(refused["hookSpecificOutput"]["updatedInput"].is_null());

    let advised = merge(&[warn.to_string(), rewrite.to_string()]);
    assert!(advised["decision"].is_null());
    let hso = &advised["hookSpecificOutput"];
    assert_eq!(hso["permissionDecision"], "allow");
    assert_eq!(hso["additionalContext"], "heads up\n\nnamed");
    assert_eq!(hso["updatedInput"]["command"], "x --name y");
    assert_eq!(advised["systemMessage"], "heads up");

    assert_eq!(merge(&["{}".into(), String::new()]), json!({}));
}

/// A write gate that cannot answer still refuses a protected state file,
/// and lets every other payload through.
#[test]
fn a_failed_write_gate_refuses_only_protected_state_paths() {
    let graph = r#"{"tool_name":"Edit","tool_input":{"file_path":"/h/.fno/db/graph.db"}}"#;
    let refused = super::write_gate_fail_closed(graph).expect("a refusal");
    assert_eq!(merge(&[refused])["decision"], "block");
    let notes = r#"{"tool_name":"Edit","tool_input":{"file_path":"/h/notes.md"}}"#;
    assert!(super::write_gate_fail_closed(notes).is_none());
}
