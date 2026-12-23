#![allow(clippy::indexing_slicing)]
use super::*;
use std::io::Write;

const ID: &str = "11111111-1111-4111-8111-111111111111";

fn roots(path: &Path) -> ChatRoots {
    ChatRoots {
        transcripts: vec![path.to_path_buf()],
        opencode_stores: Vec::new(),
    }
}

fn key(harness: &str) -> SessionKey {
    SessionKey {
        harness: harness.into(),
        session_id: ID.into(),
        subagent: None,
    }
}

#[test]
fn agy_history_stream_is_scoped_and_replays_after_append() {
    let dir = tempfile::tempdir().unwrap();
    let history = dir.path().join("history.jsonl");
    let row = |id: &str, text: &str| {
        serde_json::json!({"conversationId": id, "display": text, "timestamp": 1785000000123_i64})
            .to_string()
    };
    std::fs::write(
        &history,
        format!("{}\n{}\n", row("other", "foreign"), row(ID, "hello")),
    )
    .unwrap();
    let roots = roots(dir.path());
    let mut reader = SessionReader::open(&key("agy"), &roots, 0).unwrap();
    let first = reader.poll().unwrap();
    assert_eq!(first.len(), 2);
    assert!(matches!(&first[0].body, ChatBody::Unknown { name, .. } if name == "agy_history_only"));
    assert!(matches!(&first[1].body, ChatBody::UserMessage { parts, .. }
        if parts == &[ContentPart::Text { text: "hello".into() }]));
    assert_eq!(first[1].at_ms, Some(1785000000123));
    assert!(reader.poll().unwrap().is_empty());
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&history)
        .unwrap();
    write!(file, "{}", row(ID, "next")).unwrap();
    assert!(reader.poll().unwrap().is_empty());
    writeln!(file).unwrap();
    let next = reader.poll().unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].seq, 2);
    assert_eq!(
        SessionReader::open(&key("agy"), &roots, 2)
            .unwrap()
            .poll()
            .unwrap(),
        next
    );
    let mut missing = key("agy");
    missing.session_id = "absent".into();
    assert!(matches!(
        SessionReader::open(&missing, &roots, 0),
        Err(ChatReadError::NotFound { .. })
    ));
    missing = key("agy");
    missing.subagent = Some("child".into());
    assert!(matches!(
        SessionReader::open(&missing, &roots, 0),
        Err(ChatReadError::NotFound { .. })
    ));
}

#[test]
fn footnote_record_stream_maps_content_once_and_reconnects() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let rows = [
        ("header", serde_json::json!({"session_id": ID})),
        (
            "usage",
            serde_json::json!({"input_tokens": 12, "output_tokens": 4}),
        ),
        (
            "heartbeat",
            serde_json::json!({"state": "working", "pid": 123}),
        ),
        (
            "user_input",
            serde_json::json!({"text": "hello", "origin": "operator"}),
        ),
        (
            "user_input",
            serde_json::json!({"text": "context", "origin": "hook"}),
        ),
        (
            "model_response",
            serde_json::json!({"content": [
                {"type": "thinking", "thinking": "hmm"},
                {"type": "text", "text": "answer"},
                {"type": "tool_use", "id": "provider-id", "name": "Read", "input": {}}
            ]}),
        ),
        (
            "tool_call",
            serde_json::json!({"tool_call_uid": "call", "provider_tool_call_id": "provider-id", "name": "Read", "input": {"path": "a"}}),
        ),
        (
            "tool_result",
            serde_json::json!({"tool_call_uid": "call", "is_error": true, "model_text": "denied"}),
        ),
        (
            "tool_call",
            serde_json::json!({"tool_call_uid": "ask", "name": "AskUserQuestion", "input": {"questions": []}}),
        ),
        (
            "tool_result",
            serde_json::json!({"tool_call_uid": "ask", "is_error": false, "model_text": "yes"}),
        ),
        (
            "child_session",
            serde_json::json!({"tool_call_uid": "task", "child_session_id": "22222222-2222-4222-8222-222222222222"}),
        ),
        ("compaction", serde_json::json!({"summary": "earlier"})),
        ("terminal", serde_json::json!({"state": "done"})),
        (
            "future_record",
            serde_json::json!({"detail": "keep visible"}),
        ),
    ];
    let raw: String = rows.into_iter().enumerate().map(|(seq, (kind, data))| {
        serde_json::json!({"v": 1, "seq": seq, "id": format!("r{seq}"), "ts": "2026-12-23T10:00:00.123Z", "session_id": ID, "type": kind, "data": data}).to_string() + "\n"
    }).collect();
    std::fs::write(project.join(format!("{ID}.jsonl")), raw).unwrap();
    let roots = roots(dir.path());
    let mut reader = SessionReader::open(&key("footnote"), &roots, 0).unwrap();
    let events = reader.poll().unwrap();
    assert!(events
        .iter()
        .take(events.len() - 1)
        .all(|event| !matches!(event.body, ChatBody::Unknown { .. })));
    assert!(matches!(
        &events[0].body,
        ChatBody::UserMessage {
            origin: crate::proto::chat_event::UserOrigin::Typed,
            ..
        }
    ));
    assert!(matches!(
        &events[1].body,
        ChatBody::UserMessage {
            origin: crate::proto::chat_event::UserOrigin::Meta,
            ..
        }
    ));
    assert!(events
        .iter()
        .any(|e| matches!(&e.body, ChatBody::TextDelta { text, .. } if text == "answer")));
    assert!(events
        .iter()
        .any(|e| matches!(&e.body, ChatBody::ThinkingDelta { text, .. } if text == "hmm")));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.body, ChatBody::ToolCalled { .. }))
            .count(),
        1
    );
    assert!(events.iter().any(|e| matches!(&e.body, ChatBody::ToolFinished { call_id, ok: false, output } if call_id == "call" && output == &[ContentPart::Text { text: "denied".into() }])));
    assert!(events.iter().any(
        |e| matches!(&e.body, ChatBody::Compacted { summary: Some(s), .. } if s == "earlier")
    ));
    assert!(events.iter().any(|e| matches!(
        &e.body,
        ChatBody::TurnEnded {
            outcome: crate::proto::chat_event::TurnOutcome::Done,
            ..
        }
    )));
    assert!(
        matches!(&events.last().unwrap().body, ChatBody::Unknown { name, .. } if name == "future_record")
    );
    assert!(reader.poll().unwrap().is_empty());
    assert_eq!(
        SessionReader::open(&key("footnote"), &roots, 3)
            .unwrap()
            .poll()
            .unwrap(),
        events[3..]
    );
    assert!(events
        .iter()
        .any(|e| matches!(&e.body, ChatBody::QuestionAsked { call_id, .. } if call_id == "ask")));
    assert!(events.iter().any(|e| matches!(&e.body, ChatBody::QuestionAnswered { call_id, answer } if call_id == "ask" && answer == "yes")));
    assert!(events.iter().any(|e| matches!(&e.body, ChatBody::SubagentStarted { child, .. } if child.harness == "footnote")));
    assert_eq!(
        SessionReader::open(&key("fnh"), &roots, 0)
            .unwrap()
            .poll()
            .unwrap(),
        events
    );
    let mut child = key("footnote");
    child.subagent = Some("../outside".into());
    assert!(matches!(
        SessionReader::open(&child, &roots, 0),
        Err(ChatReadError::NotFound { .. })
    ));
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(project.join(format!("{ID}.jsonl")))
        .unwrap();
    writeln!(file, "{}", serde_json::json!({"v": 1, "id": "bad", "type": "user_input", "data": {"origin": "operator"}})).unwrap();
    let malformed = reader.poll().unwrap();
    assert!(
        matches!(&malformed[..], [ChatEvent { body: ChatBody::Unknown { name, .. }, .. }] if name == "user_input")
    );
}
