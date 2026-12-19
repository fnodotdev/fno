use super::*;
use serde_json::json;

fn claude_lines(rows: &[Value]) -> String {
    rows.iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn one_message_id_over_three_rows_counts_once() {
    // AC1-HP: 3 rows share one message.id, each carrying 10 in / 5 out.
    let msg = json!({"role": "assistant", "id": "msg_1",
                         "usage": {"input_tokens": 10, "output_tokens": 5}});
    let raw = claude_lines(&[
        json!({"type": "assistant", "timestamp": "2026-09-16T12:00:00.000Z", "message": msg}),
        json!({"type": "assistant", "timestamp": "2026-09-16T12:00:01.000Z", "message": msg}),
        json!({"type": "assistant", "timestamp": "2026-09-16T12:00:02.000Z", "message": msg}),
    ]);
    let act = claude_activity(&raw);
    assert_eq!(act.tokens.input, 10);
    assert_eq!(act.tokens.output, 5);
}

#[test]
fn a_zai_routed_row_never_votes_a_claude_label() {
    // The route fabricates `msg_` + 8-digit ids; a claude label on one
    // is unverified (measured 2026-11-01) and must not label the
    // session. A glm label on the same id is route-consistent and
    // votes; a real `msg_01` id votes whatever it carries.
    let row = |id: &str, model: &str| {
        json!({"type": "assistant",
                   "message": {"role": "assistant", "id": id, "model": model}})
    };
    let raw = claude_lines(&[row("msg_011ABCDEF", "claude-opus-5-5")]);
    assert_eq!(
        claude_activity(&raw).model.as_deref(),
        Some("claude-opus-5-5")
    );
    let raw = claude_lines(&[row("msg_20261101120000", "claude-opus-5-5")]);
    assert_eq!(claude_activity(&raw).model, None);
    let raw = claude_lines(&[row("msg_20261101120000", "glm-5.3-flash")]);
    assert_eq!(
        claude_activity(&raw).model.as_deref(),
        Some("glm-5.3-flash")
    );
    // Fewer than 8 digits is not the signature yet.
    let raw = claude_lines(&[row("msg_2026", "claude-opus-5-5")]);
    assert_eq!(
        claude_activity(&raw).model.as_deref(),
        Some("claude-opus-5-5")
    );
    assert!(zai_route_id("msg_20261101120000"));
    assert!(!zai_route_id("msg_2026110"));
    assert!(!zai_route_id("msg_011ABCDEF"));
    // A request-stamped row is ambiguous evidence, not a contradiction:
    // the vote survives rather than dropping a real id's label.
    let stamped = json!({"type": "assistant", "requestId": "req_1",
                            "message": {"role": "assistant", "id": "msg_20261101120000",
                                        "model": "claude-opus-5-5"}});
    let raw = claude_lines(&[stamped]);
    assert_eq!(
        claude_activity(&raw).model.as_deref(),
        Some("claude-opus-5-5")
    );
}

#[test]
fn the_codex_parsers_read_tokens_patch_and_errors() {
    // AC4-HP: two cumulative token events, a patch, an exec failure,
    // one aborted turn.
    let patch = "shell: cat <<'EOF'\n*** Begin Patch\n*** Update File: x.py\n@@\n+a\n+b\n-c\n*** End Patch\nEOF";
    let raw = claude_lines(&[
        json!({"type": "event_msg", "timestamp": "2026-09-16T13:00:00.000Z",
                   "payload": {"type": "token_count",
                               "info": {"total_token_usage": {"input_tokens": 100,
                                        "output_tokens": 50, "cached_input_tokens": 10}}}}),
        json!({"type": "event_msg", "timestamp": "2026-09-16T13:01:00.000Z",
                   "payload": {"type": "token_count",
                               "info": {"total_token_usage": {"input_tokens": 200,
                                        "output_tokens": 90, "cached_input_tokens": 20,
                                        "cache_write_input_tokens": 5}}}}),
        json!({"type": "response_item", "payload": {"type": "custom_tool_call",
                    "input": patch}}),
        json!({"type": "response_item", "payload": {"type": "function_call",
                    "arguments": "{\"command\":\"ls\"}"}}),
        json!({"type": "response_item", "payload": {"type": "custom_tool_call_output",
                    "output": "Script failed: exit 1"}}),
        json!({"type": "event_msg", "payload": {"type": "turn_aborted"}}),
        json!({"type": "response_item", "timestamp": "2026-09-16T13:02:00.000Z",
                   "payload": {"type": "message", "role": "assistant", "content": [{"type": "text", "text": "done"}]}}),
    ]);
    let act = codex_activity(&raw);
    assert_eq!(
        act.tokens,
        Tokens {
            input: 200,
            output: 90,
            cache_read: 20,
            cache_write: 5
        }
    );
    assert_eq!(act.lines_added, 2);
    assert_eq!(act.lines_removed, 1);
    assert_eq!(act.extensions.get("py"), Some(&1));
    assert_eq!(act.tool_errors.get("command_failed"), Some(&1));
    assert_eq!(act.aborted_turns, 1);
    assert_eq!(act.assistant_ts.len(), 1);
}
