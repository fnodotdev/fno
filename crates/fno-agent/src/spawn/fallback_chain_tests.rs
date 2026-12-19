use super::*;

fn ids(answer: &Value) -> Vec<String> {
    answer["eligible"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

fn walk(state: Value, links: Value, accounts: Value) -> Vec<String> {
    let payload = json!({
        "links": links,
        "state": state,
        "exclude": [],
        "accounts": accounts,
        "now": 1000.0,
    });
    ids(&resolve(&payload).unwrap())
}

#[test]
fn a_spent_link_is_filtered_by_its_id() {
    let links = json!([
        {"harness": "codex", "model": "m"},
        {"harness": "claude", "model": "m2"},
    ]);
    let payload = json!({
        "links": links,
        "state": {},
        "exclude": ["codex/m"],
        "accounts": {},
        "now": 1000.0,
    });
    let got = ids(&resolve(&payload).unwrap());
    assert_eq!(got, vec!["claude/m2"]);
}

#[test]
fn an_exhausted_second_link_is_skipped_not_fatal() {
    let state = json!({
        "usage": {"a1": {"probed_at": 990.0, "windows": [
            {"label": "5h", "used_pct": 100.0, "resets_at": null}
        ]}}
    });
    let got = walk(
        state,
        json!([
            {"harness": "codex", "model": "m", "account": "a1"},
            {"harness": "claude", "model": "m2"},
        ]),
        json!({"codex": ["a1"]}),
    );
    assert_eq!(got, vec!["claude/m2"]);
}

#[test]
fn an_unknown_harness_link_is_an_error_answer() {
    let payload = json!({
        "links": [{"harness": "gemini", "model": "m"}],
        "state": {},
        "exclude": [],
        "accounts": {},
        "now": 1000.0,
    });
    let answer = resolve(&payload).unwrap();
    assert!(answer["error"]
        .as_str()
        .unwrap()
        .contains("not a known harness"));
}
