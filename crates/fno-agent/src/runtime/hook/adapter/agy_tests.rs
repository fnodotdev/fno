use super::*;
use serde_json::json;

/// The three payload shapes: PreInvocation (agy's turn start) and Stop
/// both file under the camelCase conversation id, the tolerant axes ride
/// only when a payload actually names them, and a PreToolUse tool name
/// rides verbatim (the mapping to claude tool names stays with the lead
/// guard's translation).
#[test]
fn agy_payloads_normalize_to_the_hook_event_shape() {
    let pre = normalize(
        "PreInvocation",
        &json!({
            "invocationNum": 3,
            "initialNumSteps": 10,
            "conversationId": "ec33ebf9-0cba-4100-8142-c61503f6c587",
            "workspacePaths": ["/workspace/project"]
        }),
    );
    assert_eq!(pre.session_id, "ec33ebf9-0cba-4100-8142-c61503f6c587");
    assert_eq!(pre.tool, "");
    assert_eq!(pre.model, "");
    assert_eq!(pre.effort, "");
    assert_eq!(pre.posture, None);

    let bare = normalize(
        "Stop",
        &json!({
            "executionNum": 1,
            "terminationReason": "model_stop",
            "fullyIdle": true,
            "conversationId": "conv-2"
        }),
    );
    assert_eq!(bare.session_id, "conv-2");
    assert_eq!(bare.model, "");
    assert_eq!(bare.effort, "");

    let axes = normalize(
        "Stop",
        &json!({"conversationId": "conv-2", "model": "glm-5.3", "effort": "high"}),
    );
    assert_eq!(axes.model, "glm-5.3");
    assert_eq!(axes.effort, "high");

    let tool = normalize(
        "PreToolUse",
        &json!({
            "conversationId": "conv-3",
            "toolCall": {"name": "run_command", "args": {"CommandLine": "ls"}}
        }),
    );
    assert_eq!(tool.tool, "run_command");
    assert_eq!(tool.session_id, "conv-3");
}
