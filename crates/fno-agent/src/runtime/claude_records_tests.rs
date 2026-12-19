use super::*;
use crate::footnote_transcript::read_records;

fn row(v: Value) -> String {
    v.to_string()
}

/// One prompt, two API messages (the second split over two rows that
/// repeat its id and usage), three answered tool calls, a meta row, and
/// one row type the adapter does not map. No row says end_turn.
fn fixture() -> String {
    let ts = "2026-10-16T10:00:00.000Z";
    let assistant = |id: &str, blocks: Value, stop: &str| {
        json!({"type": "assistant", "timestamp": ts, "cwd": "/w", "sessionId": "s-claude",
                "message": {"id": id, "role": "assistant", "model": "claude-opus-5-5",
                    "content": blocks, "stop_reason": stop,
                    "usage": {"input_tokens": 10, "output_tokens": 4}}})
    };
    let tool = |id: &str| json!({"type": "tool_use", "id": id, "name": "Read", "input": {}});
    [
            row(json!({"type": "file-history-snapshot", "snapshot": {}})),
            row(
                json!({"type": "user", "timestamp": ts, "cwd": "/w", "sessionId": "s-claude",
                "gitBranch": "main", "message": {"role": "user", "content": "read two files"}}),
            ),
            row(assistant("m1", json!([tool("t1"), tool("t2")]), "tool_use")),
            row(json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "one"},
                {"type": "tool_result", "tool_use_id": "t2", "content": "two", "is_error": true}]}})),
            row(json!({"type": "user", "timestamp": ts, "isMeta": true,
                "message": {"role": "user", "content": "Stop hook feedback: keep going"}})),
            row(assistant(
                "m2",
                json!([{"type": "text", "text": "and a third"}]),
                "tool_use",
            )),
            row(assistant("m2", json!([tool("t3")]), "tool_use")),
            row(json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t3", "content": "three"}]}})),
            "{not json".to_string(),
        ]
        .join("\n")
}

/// AC3-HP and AC3-ERR: the converted record passes the reader with the
/// fixture's turns, tool calls and deduped token totals; the unmapped
/// row lands ignorable; the classifier reads the same turns it read off
/// the raw rows.
#[test]
fn a_claude_transcript_converts_to_records_the_reader_accepts() {
    let records = convert(&fixture(), "s-claude").unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("s-claude.jsonl");
    let lines: Vec<String> = records.iter().map(Value::to_string).collect();
    std::fs::write(&path, lines.join("\n")).unwrap();
    let read = read_records(&path).expect("the reader accepts the conversion");
    let header = &read[0];
    assert_eq!(
        (header["type"].as_str(), header["data"]["harness"].as_str()),
        (Some("header"), Some("claude"))
    );
    assert_eq!(header["session_id"], "s-claude");
    assert!(read
        .iter()
        .enumerate()
        .all(|(n, r)| r["seq"] == n && r["v"] == 1));
    let end = &read.last().unwrap()["data"];
    assert_eq!(
        (end["state"].as_str(), end["turns"].as_u64()),
        (Some("done"), Some(2))
    );
    assert_eq!(
        (end["tool_calls"].as_u64(), end["input_tokens"].as_u64()),
        (Some(3), Some(20))
    );
    let snapshot = read
        .iter()
        .find(|r| r["type"] == "claude_file-history-snapshot")
        .unwrap();
    assert_eq!(snapshot["ignorable"], true);
    let results: Vec<_> = read.iter().filter(|r| r["type"] == "tool_result").collect();
    assert_eq!(results[1]["data"]["is_error"], true);

    let turns = crate::provenance::record_turns(records.clone());
    let raw_turns = crate::provenance::claude_shaped_turns(&fixture());
    let texts = |t: &[crate::provenance::Turn]| -> Vec<String> {
        t.iter()
            .filter(|t| !t.text.is_empty())
            .map(|t| t.text.clone())
            .collect()
    };
    assert_eq!(texts(turns.as_slice()), texts(raw_turns.as_slice()));
    let bus = crate::provenance::BusIndex::empty();
    let labels = |t: &[crate::provenance::Turn]| -> Vec<&'static str> {
        t.iter()
            .filter(|t| !t.text.is_empty())
            .map(|t| crate::provenance::classify_turn(&t.obj, &bus, "s").label())
            .collect()
    };
    assert_eq!(labels(turns.as_slice()), labels(raw_turns.as_slice()));
    assert_eq!(crate::provenance::record_tool_uses(records), 3);
}
