use super::*;
use serde_json::json;

#[test]
fn a_grant_with_no_launch_record_is_listed_and_left_out() {
    let grant = json!({"approved": true, "source": "config", "recorded_by": "spawn",
        "recorded_at": "2026-12-23T00:00:00Z"});
    let node = |id: &str, session: &str, merge_status: Value| {
        json!({"id": id, "pr_url": format!("https://github.com/example/app/pull/{id}"),
            "merge_status": merge_status,
            "sessions": [{"phase": "execute", "harness": "claude", "session_id": session,
                "merge_grant": grant}]})
    };
    let entries = [
        node("x-1", "launched", Value::Null),
        node("x-2", "forged", Value::Null),
        node("x-3", "launched", json!("merged")),
    ];
    let picked = pick(&entries, &|session| {
        (session == "launched").then(|| "x-1".to_string())
    });
    let granted: Vec<_> = picked.grants.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(granted, ["x-1"]);
    assert_eq!(picked.links.len(), 2);
    assert_eq!(picked.left_out.len(), 1);
    assert!(picked.left_out[0].contains("x-2"), "{:?}", picked.left_out);
}

#[test]
fn a_ruling_whose_words_differ_between_the_stores_is_left_out() {
    let data = |id: &str, words: &str, authority: &str| {
        json!({"decision_id": id, "subject": "pr-hold:example/app#7", "decision": words,
            "authority_source": authority, "decided_by": "operator"})
    };
    let journal = [
        data("d-1", "hold", "operator"),
        data("d-2", "release", "operator"),
        data("d-3", "hold", "agent"),
    ]
    .map(|data| json!({"ts": "t", "type": "operator_decision", "data": data}).to_string())
    .join("\n");
    let stored = [
        data("d-1", "hold", "operator"),
        data("d-2", "hold", "operator"),
    ];
    let (kept, left_out) = pick_rulings(&journal, &stored);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["data"]["decision_id"], "d-1");
    assert_eq!(left_out.len(), 1);
}
