use super::*;
use serde_json::{json, Map};
use std::fs;

#[test]
fn read_filters_by_kind_and_injects_path() {
    let dir = std::env::temp_dir().join(format!("wake-read-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("wake-a.json"),
        r#"{"ts": "2026-01-01T00:00:00+00:00", "kind": "question", "signal_id": "wake-aaaa"}"#,
    )
    .unwrap();
    fs::write(
        dir.join("wake-b.json"),
        r#"{"kind": "brief", "signal_id": "wake-bbbb"}"#,
    )
    .unwrap();
    fs::write(dir.join("wake-broken.json"), "not json").unwrap();
    fs::write(dir.join("other.json"), r#"{"kind": "question"}"#).unwrap();
    let all = read_signals_dir(&dir, None);
    assert_eq!(all.len(), 2, "malformed + non-wake- names skip");
    assert_eq!(all[0]["signal_id"], "wake-aaaa");
    assert!(all[0]["_path"].as_str().unwrap().contains("wake-a.json"));
    let questions = read_signals_dir(&dir, Some("question"));
    assert_eq!(questions.len(), 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn missing_dir_answers_empty() {
    let dir = std::env::temp_dir().join(format!("wake-missing-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    assert!(read_signals_dir(&dir, None).is_empty());
}

#[test]
fn output_is_python_default_json() {
    let mut map = Map::new();
    map.insert("kind".into(), Value::String("question".into()));
    map.insert("n".into(), json!(2));
    let s = python_json_default(&Value::Object(map));
    assert_eq!(s, r#"{"kind": "question", "n": 2}"#);
}
