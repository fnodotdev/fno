use super::*;
use crate::provenance::TranscriptSource;
use serde_json::json;
use std::io::Write as _;

fn line(f: &mut File, seq: u64, ty: &str, data: Value, ignorable: bool) {
    let mut rec = json!({"v": SCHEMA_V, "seq": seq, "id": format!("r{seq}"),
            "ts": "2026-10-09T00:00:00.000Z", "session_id": "s1", "type": ty, "data": data});
    if ignorable {
        rec["ignorable"] = json!(true);
    }
    writeln!(f, "{rec}").unwrap();
}

/// The intel source lists a footnote session with its turns and calls; an
/// unknown non-ignorable record type refuses the read.
#[test]
fn readers_see_the_transcript_and_refuse_unknown_types() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("sessions");
    let dir = root.join("_none").join("s1");
    std::fs::create_dir_all(&dir).unwrap();
    let cwd = tmp.path().join("cwd");
    let path = transcript_file(&dir, "s1");
    let mut f = File::create(&path).unwrap();
    line(&mut f, 0, "header", json!({"cwd": cwd}), false);
    line(
        &mut f,
        1,
        "user_input",
        json!({"text": "hi", "origin": "operator"}),
        false,
    );
    line(&mut f, 2, "tool_call", json!({"name": "Read"}), false);
    line(&mut f, 3, "future_thing", json!({}), true);
    let src = crate::footnote_harness::source::FootnoteSource {
        sessions_root: root.clone(),
        roots: None,
    };
    let files = src.sessions(0);
    assert_eq!(files.len(), 1);
    let raw = src.read(&files[0]);
    assert_eq!(src.turns(&raw).len(), 1);
    assert_eq!(src.tool_uses(&raw), 1);
    assert!(read_records(&path).is_ok());
    line(&mut f, 4, "future_thing", json!({}), false);
    assert!(read_records(&path).unwrap_err().contains("future_thing"));
}

/// The published JSON Schema names every record type a reader knows or
/// the spec lists as ignorable, and the lifecycle types match its fields.
#[test]
fn the_published_schema_matches_the_record_types() {
    let schema: Value = serde_json::from_str(include_str!(
        "../../../../docs/architecture/footnote-records.schema.json"
    ))
    .unwrap();
    let defs = schema["$defs"].as_object().unwrap();
    for ty in KNOWN_TYPES.iter().chain(LOG_TYPES) {
        assert!(defs.contains_key(*ty), "schema has no $defs.{ty}");
    }
    // An unknown ignorable type validates through one branch; a named
    // type missing from its exclusion list would match two and fail.
    let excluded: Vec<&str> = defs["unknown_ignorable"]["properties"]["type"]["not"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let named: Vec<&str> = KNOWN_TYPES.iter().chain(LOG_TYPES).copied().collect();
    assert_eq!(
        excluded.iter().collect::<std::collections::BTreeSet<_>>(),
        named.iter().collect::<std::collections::BTreeSet<_>>()
    );
    let records = vec![
        json!({"type": "heartbeat", "data": {"state": "idle", "turn": 1, "spent_usd": 0.1, "wall_secs": 31, "pid": 9}}),
        json!({"type": "heartbeat", "data": {"state": "working", "turn": 2, "spent_usd": 0.2, "wall_secs": 61, "pid": 9}}),
        json!({"type": "terminal", "data": {"state": "done", "turns": 2, "cost_usd": 0.42}}),
    ];
    let data = |ty: &str| last_of(&records, ty).unwrap()["data"].clone();
    let beat: Heartbeat = serde_json::from_value(data("heartbeat")).unwrap();
    let end: Terminal = serde_json::from_value(data("terminal")).unwrap();
    assert_eq!((beat.turn, end.cost_usd), (2, 0.42));
    assert!(last_of(&records, "usage").is_none());
    for (ty, sample) in [("heartbeat", json!(beat)), ("terminal", json!(end))] {
        let data = &defs[ty]["properties"]["data"];
        for key in sample.as_object().unwrap().keys() {
            assert!(
                data["properties"].get(key).is_some(),
                "schema {ty} lacks {key}"
            );
        }
        for key in data["required"].as_array().unwrap() {
            assert!(
                sample.get(key.as_str().unwrap()).is_some(),
                "{ty} lacks {key}"
            );
        }
    }
}
