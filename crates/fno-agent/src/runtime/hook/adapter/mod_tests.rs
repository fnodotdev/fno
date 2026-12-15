use super::*;
use serde_json::json;

/// AC12: a claude and a codex payload normalize to the same HookEvent
/// shape - every field present, the adapter decides nothing about state.
#[test]
fn claude_and_codex_yield_the_same_event_shape() {
    let claude = normalize(
        "claude",
        "UserPromptSubmit",
        &json!({"session_id": "sid-1", "prompt": "go"}),
    );
    let codex = normalize(
        "codex",
        "UserPromptSubmit",
        &json!({"session_id": "sid-1", "prompt": "go"}),
    );
    assert_eq!(claude.harness, "claude");
    assert_eq!(codex.harness, "codex");
    for ev in [&claude, &codex] {
        assert_eq!(ev.event, "UserPromptSubmit");
        assert_eq!(ev.session_id, "sid-1");
        assert_eq!(ev.tool, "");
        assert_eq!(ev.message, "");
        assert_eq!(ev.model, "");
        assert_eq!(ev.effort, "");
        assert_eq!(ev.posture, None);
    }
}

/// A claude or codex PermissionRequest carries no message, so the
/// adapter names the tool the session waits on; a payload message still
/// wins.
#[test]
fn permission_request_names_the_waiting_tool() {
    for harness in ["claude", "codex"] {
        let bare = normalize(
            harness,
            "PermissionRequest",
            &json!({"session_id": "s-1", "tool_name": "Bash"}),
        );
        assert_eq!(bare.message, "waiting on approval to run Bash", "{harness}");
        let said = normalize(
            harness,
            "PermissionRequest",
            &json!({"session_id": "s-1", "tool_name": "Bash", "message": "rm -rf x"}),
        );
        assert_eq!(said.message, "rm -rf x", "{harness}");
    }
}

/// The plugin-hosted harnesses carry the served `provider/model`, the
/// permission text and the tool name through the one shared reader.
#[test]
fn plugin_payloads_carry_model_message_and_tool() {
    for harness in ["opencode", "pi"] {
        let ev = normalize(
            harness,
            "PreToolUse",
            &json!({"session_id": "s-1", "tool_name": "Bash", "model": "zai/glm-5.3",
                        "message": "Run: ls", "effort": "high"}),
        );
        assert_eq!(ev.harness, harness);
        assert_eq!(ev.session_id, "s-1");
        assert_eq!(ev.tool, "Bash");
        assert_eq!(ev.model, "zai/glm-5.3");
        assert_eq!(ev.message, "Run: ls");
        assert_eq!(ev.effort, "high");
        assert_eq!(ev.posture, None);
    }
}

/// cursor files the conversation under `conversation_id`, falling back to the
/// sessionStart spelling `session_id`.
#[test]
fn cursor_agent_reads_conversation_id_then_session_id() {
    let stop = normalize("cursor-agent", "stop", &json!({"conversation_id": "c-1"}));
    let start = normalize(
        "cursor-agent",
        "sessionStart",
        &json!({"session_id": "c-1"}),
    );
    assert_eq!(stop.session_id, "c-1");
    assert_eq!(stop.event, "stop");
    assert_eq!(start.session_id, "c-1");
    assert_eq!(start.harness, "cursor-agent");
}

/// The payload muse 1.4.28 piped to a Stop hook, captured from a live echo
/// turn: the session id sits under `session_id`, beside a `turn_id`.
#[test]
fn muse_reads_session_id_from_the_measured_stop_payload() {
    let stop = normalize(
        "muse",
        "stop",
        &json!({"hook_event_name": "Stop", "session_id": "m-1", "turn_id": "t-1"}),
    );
    assert_eq!(stop.session_id, "m-1");
    assert_eq!(stop.harness, "muse");
}
