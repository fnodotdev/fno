use super::*;

fn hold(id: &str, expiry: Value) -> String {
    json!({
        "type": "operator_decision",
        "ts": "2026-12-24T00:00:00Z",
        "data": {
            "decision_id": id,
            "subject": "install-hold",
            "decision": "Wait for the codex fix",
            "decided_by": "c94993f1",
            "authority_source": "role",
            "expiry_ref": expiry,
        },
    })
    .to_string()
}

/// Only a hold that has ended, or no hold at all, lets an install run.
#[test]
fn a_live_or_unreadable_hold_stops_the_install() {
    let read = |lines: &[String]| {
        let dir = tempfile::tempdir().unwrap();
        let (graph, jsonl) = (
            dir.path().join("graph.json"),
            dir.path().join("decisions.jsonl"),
        );
        if !lines.is_empty() {
            std::fs::write(&jsonl, lines.join("\n") + "\n").unwrap();
        }
        fold(crate::backlog::decisions_cache::at_subjects_in(
            &graph,
            &jsonl,
            &[SUBJECT],
        ))
    };
    let dated = |at: &str| hold("d-0aa0aa01", json!({"kind": "date", "at": at}));
    let live = dated("2999-01-01T00:00:00+00:00");
    let ended = dated("2020-01-01T00:00:00+00:00");
    let damaged = "{not json".to_string();

    let Reading::Held(line) = read(std::slice::from_ref(&live)) else {
        panic!("a live hold holds");
    };
    for part in ["d-0aa0aa01", "2999-01-01", "c94993f1", "codex fix"] {
        assert!(line.contains(part), "{part} in {line}");
    }
    // With no graph to ask, a hold that ends with a node stays.
    let by_node = hold("d-0aa0aa02", json!({"kind": "node", "node_id": "x-0001"}));
    assert!(matches!(read(&[by_node]), Reading::Held(_)));
    assert_eq!(read(std::slice::from_ref(&ended)), Reading::Clear);
    assert!(matches!(read(&[ended, damaged]), Reading::Unreadable(_)));
    assert!(
        matches!(read(&[]), Reading::Unreadable(_)),
        "a store that cannot be read holds"
    );

    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    assert_eq!(database_error(&graph), None, "no database is no error");
    let database = crate::backlog::database_path(&graph);
    std::fs::create_dir_all(database.parent().unwrap()).unwrap();
    std::fs::write(&database, "not a database").unwrap();
    assert!(database_error(&graph).is_some());
}

#[test]
fn only_a_lead_or_the_user_sets_and_lifts_a_hold_and_it_has_an_end() {
    let future = json!({"kind": "date", "at": "2999-01-01T00:00:00+00:00"});
    let past = json!({"kind": "date", "at": "2020-01-01T00:00:00+00:00"});
    let never = json!({"kind": "never"});
    let set = |who, end| record_refusal("Install-Hold", Some(who), end);
    assert_eq!(set("role", Some(&future)), None);
    assert_eq!(set("operator", Some(&future)), None);
    assert!(set("agent", Some(&future)).is_some());
    assert!(set("chat_attested", Some(&future)).is_some());
    for end in [None, Some(&past), Some(&never)] {
        assert!(set("role", end).is_some(), "{end:?} is no end");
    }
    assert_eq!(record_refusal("release-cadence", Some("agent"), None), None);

    let row = json!({"subject": "install-hold"});
    assert!(retire_refusal(&row, || false).is_some());
    assert_eq!(retire_refusal(&row, || true), None);
    let other = json!({"subject": "release-cadence"});
    assert_eq!(retire_refusal(&other, || false), None);
}
