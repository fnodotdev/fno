use super::*;
use serde_json::json;

fn row(name: &str, session: Value) -> Value {
    json!({"name": name, "harness_session_id": session})
}

#[test]
fn the_carried_pair_matches_its_row() {
    let out = resolve(&json!({
        "rows": [row("worker", "sess-old".into()), row("other", "sess-x".into())],
        "expect": {"name": "worker", "harness_session_id": "sess-old"},
    }))
    .unwrap();
    assert_eq!(out["matched"], true);
    assert_eq!(out["index"], 0);
}

#[test]
fn a_name_rebound_to_another_session_does_not_match() {
    let out = resolve(&json!({
        "rows": [row("worker", "sess-new".into())],
        "expect": {"name": "worker", "harness_session_id": "sess-old"},
    }))
    .unwrap();
    assert_eq!(out["matched"], false);
}
