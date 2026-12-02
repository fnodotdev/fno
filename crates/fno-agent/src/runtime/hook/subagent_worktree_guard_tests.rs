use super::*;
use serde_json::json;

const SID: &str = "7a3f9c1e-5b2d-4e8f-9a0c-1d2e3f4a5b6c";
const TOP_TRANSCRIPT: &str = "/fixtures/proj/7a3f9c1e-5b2d-4e8f-9a0c-1d2e3f4a5b6c.jsonl";

#[test]
fn top_level_payload_allows() {
    let payload = json!({
        "session_id": SID,
        "transcript_path": TOP_TRANSCRIPT,
        "tool_name": "EnterWorktree",
        "tool_input": {"path": "/tmp/w"}
    });
    assert!(reason_for(&payload).is_none());
}

#[test]
fn agent_id_payload_blocks_and_names_the_path() {
    let payload = json!({
        "session_id": SID,
        "transcript_path": TOP_TRANSCRIPT,
        "agent_id": "abc",
        "tool_name": "EnterWorktree",
        "tool_input": {"path": "/tmp/w"}
    });
    let reason = reason_for(&payload).expect("blocks");
    assert!(reason.contains("/tmp/w"));
    assert!(reason.contains("git -C"));
    assert!(reason.contains("agent_id abc"));
}
