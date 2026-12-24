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
    let ruling = |id: &str, subject: &str, words: &str, authority: &str| {
        json!({"decision_id": id, "subject": subject, "decision": words,
            "authority_source": authority, "decided_by": "operator"})
    };
    let data = |id: &str, words: &str, authority: &str| {
        ruling(id, "pr-hold:example/app#7", words, authority)
    };
    let waiver = ruling(
        "d-4",
        "review-coverage-waiver:example/app#7@abc",
        "waived",
        "operator",
    );
    let law = ruling("d-5", "ask-length", "short", "operator");
    let journal = [
        data("d-1", "hold", "operator"),
        data("d-2", "release", "operator"),
        data("d-3", "hold", "agent"),
        waiver.clone(),
        law.clone(),
    ]
    .map(|data| json!({"ts": "t", "type": "operator_decision", "data": data}).to_string())
    .join("\n");
    let stored = [
        data("d-1", "hold", "operator"),
        data("d-2", "hold", "operator"),
        waiver,
        law,
    ];
    let (kept, left_out) = pick_rulings(&journal, &stored);
    let kept: Vec<_> = kept.iter().map(|r| &r["data"]["decision_id"]).collect();
    assert_eq!(kept, ["d-1", "d-4"]);
    assert_eq!(left_out.len(), 1);
}
