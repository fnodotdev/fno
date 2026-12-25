use super::*;
use serde_json::json;

fn claude_lines(rows: &[Value]) -> String {
    rows.iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn each_local_day_and_model_has_its_own_cell_and_a_repeated_message_counts_once() {
    use chrono::TimeZone;
    // Local wall-clock times, so the day is the same in every zone.
    let at = |day: u32, hour: u32, minute: u32| {
        let local = chrono::Local.with_ymd_and_hms(2026, 12, day, hour, minute, 0);
        local.earliest().unwrap().to_utc().to_rfc3339()
    };
    let spent = |act: &Activity| {
        act.cells
            .iter()
            .map(|((day, model), tokens)| {
                let day = day.expect("every row has a stamp").to_string();
                (day, model.clone().expect("and a model"), tokens.sum())
            })
            .collect::<Vec<_>>()
    };
    let row = |id: &str, model: &str, stamp: String, input: u64| {
        json!({"type": "assistant", "timestamp": stamp, "message": {
            "id": id, "role": "assistant", "model": model,
            "usage": {"input_tokens": input, "output_tokens": 1,
                "cache_read_input_tokens": 10}}})
    };
    let act = claude_activity(&claude_lines(&[
        row("m1", "opus", at(1, 23, 58), 100),
        row("m1", "opus", at(1, 23, 59), 100),
        row("m2", "opus", at(2, 0, 1), 200),
        row("m3", "haiku", at(2, 0, 2), 300),
    ]));
    assert_eq!((act.tokens.input, act.tokens.output), (600, 3));
    assert_eq!(
        spent(&act),
        [
            ("2026-12-01".into(), "opus".into(), 111),
            ("2026-12-02".into(), "haiku".into(), 311),
            ("2026-12-02".into(), "opus".into(), 211),
        ]
    );

    let model = |name: &str| json!({"type": "turn_context", "payload": {"model": name}});
    let total = |stamp: String, input: u64, cached: u64, output: u64| {
        json!({"type": "event_msg", "timestamp": stamp, "payload": {"type": "token_count",
            "info": {"total_token_usage": {"input_tokens": input,
                "cached_input_tokens": cached, "output_tokens": output}}}})
    };
    let act = codex_activity(&claude_lines(&[
        model("sol"),
        // 90 of the 100 input tokens came from the cache.
        total(at(1, 23, 59), 100, 90, 5),
        total(at(2, 0, 1), 150, 130, 10),
        model("luna"),
        // The running total fell: this count began again.
        total(at(2, 0, 2), 40, 0, 2),
    ]));
    assert_eq!(
        spent(&act),
        [
            ("2026-12-01".into(), "sol".into(), 105),
            ("2026-12-02".into(), "luna".into(), 42),
            ("2026-12-02".into(), "sol".into(), 55),
        ]
    );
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
