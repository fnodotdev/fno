use super::*;
use serde_json::json;

#[test]
fn a_turn_is_text_a_person_or_sender_wrote() {
    let typed = json!({"type": "user", "message": {"content": "fix the drawer"}});
    let blocks = json!({"type": "user", "message": {"content": [{"type": "text", "text": "Stop hook feedback:\nretry"}]}});
    let tool =
        json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "ok"}]}});
    let meta = json!({"type": "user", "isMeta": true, "message": {"content": "preamble"}});
    let frame =
        json!({"type": "user", "message": {"content": "<command-name>/fno:target</command-name>"}});
    let codex = json!({"type": "response_item", "payload": {"role": "user", "content": [{"text": "ship it"}]}});
    let env = json!({"type": "response_item", "payload": {"role": "user", "content": [{"text": "<environment_context>"}]}});
    assert_eq!(turn_text(&typed).as_deref(), Some("fix the drawer"));
    assert_eq!(
        turn_text(&blocks).as_deref(),
        Some("Stop hook feedback:\nretry")
    );
    assert_eq!(turn_text(&codex).as_deref(), Some("ship it"));
    for none in [tool, meta, frame, env] {
        assert_eq!(turn_text(&none), None);
    }
    let reply = json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done."}, {"type": "text", "text": "Next: ship."}]}});
    let tools = json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Bash"}]}});
    let codex_reply = json!({"type": "response_item", "payload": {"role": "assistant", "content": [{"text": "merged"}]}});
    assert_eq!(reply_text(&reply).as_deref(), Some("Done.\n\nNext: ship."));
    assert_eq!(reply_text(&tools), None);
    assert_eq!(reply_text(&codex_reply).as_deref(), Some("merged"));
}

#[test]
fn the_cursor_resumes_and_skips_a_line_still_being_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let user = |t: &str| format!("{}\n", json!({"type": "user", "message": {"content": t}}));
    std::fs::write(
        &path,
        format!("{}{}{{\"type\":\"user\"", user("one"), user("two")),
    )
    .unwrap();
    let mut cursor = Cursor {
        path: path.clone(),
        ..Cursor::default()
    };
    advance(&mut cursor).unwrap();
    assert_eq!(
        cursor.turns,
        Turns {
            count: 2,
            last: Some("two".into()),
            reply: None
        }
    );
    std::fs::write(
        &path,
        format!("{}{}{}", user("one"), user("two"), user("three")),
    )
    .unwrap();
    advance(&mut cursor).unwrap();
    assert_eq!(
        cursor.turns,
        Turns {
            count: 3,
            last: Some("three".into()),
            reply: None
        }
    );
}
