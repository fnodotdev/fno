use super::*;

fn red() -> Value {
    json!({"verdict": "red", "workflow": "cli-ci", "sha": "abc"})
}

#[test]
fn record_commits_one_row_per_flip_through_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    assert!(record(&journal, "o/r", "abc", &red()).unwrap());
    assert!(
        !record(&journal, "o/r", "abc", &red()).unwrap(),
        "same state, no row"
    );
    assert!(record(&journal, "o/r", "def", &json!({"verdict": "green"})).unwrap());
    assert!(
        record(&journal, "o/r", "ghi", &red()).unwrap(),
        "a second red is its own flip"
    );
    let rows = crate::event_store::query_events(
        &journal,
        &crate::event_store::EventQuery::of_types(&[EVENT_TYPE]),
    )
    .unwrap();
    let states: Vec<String> = rows
        .iter()
        .filter(|r| r.r#type == EVENT_TYPE)
        .map(|r| {
            let v: Value = serde_json::from_str(&r.line).unwrap();
            v["data"]["state"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(states, ["red", "green", "red"]);
    assert!(
        record(&journal, "o/other", "abc", &red()).unwrap(),
        "another repo's last row never decides this repo's flip"
    );
    assert!(rows.iter().all(|r| r.retention_class == "durable"));
}
