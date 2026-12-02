use super::*;

#[test]
fn legacy_decisions_match_captured_answers() {
    let fixtures: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/team_spawn.json"
    )))
    .unwrap();
    for case in fixtures["cases"].as_array().unwrap() {
        assert_eq!(
            resolve(&case["payload"]).unwrap(),
            case["answer"],
            "{}",
            case["payload"]
        );
    }
}

#[test]
fn rebound_successor_cannot_clear_the_predecessor() {
    let answer = resolve(&json!({"op": "apply", "stamp": true, "scope": "epic-a",
            "successor": "successor", "successor_identity": {"session_id": "original"},
            "rows": [{"name": "successor", "harness_session_id": "rebound"},
                {"name": "predecessor", "role_level": 2, "role_scope": "epic-a"}]}))
    .unwrap();
    assert_eq!(answer["outcome"], "declined");
    assert_eq!(answer["updates"], json!({}));
    assert_eq!(answer["vacated"], json!([]));
}
