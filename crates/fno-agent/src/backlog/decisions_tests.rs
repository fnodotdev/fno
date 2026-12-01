use super::*;
use tempfile::TempDir;

fn event(id: &str) -> Value {
    serde_json::json!({
        "ts": "2026-09-16T00:00:01Z",
        "type": DECISION_EVENT,
        "source": "target",
        "data": {
            "decision_id": id,
            "decision": "store decisions in graph.db",
            "subject": "x-node",
        },
    })
}

#[test]
fn decisions_import_rejects_an_orphan_node_reference() {
    let temp = TempDir::new().unwrap();
    let graph = temp.path().join("graph.json");
    let mut connection = crate::backlog::open(&graph).unwrap();
    connection
        .execute(
            "DELETE FROM graph_meta WHERE key = 'decisions_imported'",
            [],
        )
        .unwrap();
    let node = crate::backlog::model::Node::from_json(&serde_json::json!({
        "id": "x-node",
        "slug": "node",
        "title": "Node",
        "type": "feature",
        "status": "ready",
        "priority": "p2"
    }))
    .unwrap();
    crate::backlog::nodes::save(&connection, &node).unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys = OFF;")
        .unwrap();
    connection
        .execute(
            "INSERT INTO node_decisions (node_id, event_id, seq)
                 VALUES ('x-node', 'd-missing', 0)",
            [],
        )
        .unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys = ON;")
        .unwrap();
    std::fs::write(
        temp.path().join("decisions.jsonl"),
        serde_json::to_string(&event("d-present")).unwrap() + "\n",
    )
    .unwrap();

    let error = import_if_needed(&mut connection, &graph).unwrap_err();

    assert!(error.contains("x-node"));
    assert!(error.contains("d-missing"));
    assert!(crate::backlog::meta(&connection, "decisions_imported")
        .unwrap()
        .is_none());
}

fn answered(id: &str, question_id: &str) -> Value {
    serde_json::json!({
        "ts": "2026-11-08T01:38:44Z",
        "type": DECISION_EVENT,
        "source": "target",
        "data": {
            "decision_id": id,
            "decision": "Approve the paint as shown.",
            "question_id": question_id,
        },
    })
}

fn decision_id_of(found: (String, Option<String>, String)) -> String {
    serde_json::from_str::<Value>(&found.2)
        .unwrap()
        .get("decision_id")
        .and_then(Value::as_str)
        .unwrap()
        .to_string()
}

#[test]
fn live_answer_reads_one_ruling_across_bare_and_copy_ids() {
    let temp = TempDir::new().unwrap();
    let connection = crate::backlog::open(&temp.path().join("graph.json")).unwrap();
    // The answering board showed the copy id, so the ruling carries it;
    // the origin reads by the bare id the question was asked with.
    record(&connection, &answered("d-copy1", "q-70b0e591@mac2")).unwrap();
    let bare = live_answer(&connection, "q-70b0e591")
        .unwrap()
        .expect("the bare id finds the copy's ruling");
    assert_eq!(decision_id_of(bare), "d-copy1");
    // The reverse: the ruling carries the bare id and a copy holder reads.
    record(&connection, &answered("d-bare1", "q-8ac1d002")).unwrap();
    let copy = live_answer(&connection, "q-8ac1d002@mac2")
        .unwrap()
        .expect("the copy id finds the bare ruling");
    assert_eq!(decision_id_of(copy), "d-bare1");
    // A different question never joins.
    assert!(live_answer(&connection, "q-0e591000").unwrap().is_none());
}

#[test]
fn live_answer_keeps_same_named_fixed_id_lanes_apart() {
    let temp = TempDir::new().unwrap();
    let connection = crate::backlog::open(&temp.path().join("graph.json")).unwrap();
    // Two machines may ask the same named lane; the suffix keeps them
    // different questions, so the bare form joins neither.
    record(
        &connection,
        &answered("d-fixed", "provider-cap:paint@hosta"),
    )
    .unwrap();
    assert!(live_answer(&connection, "provider-cap:paint")
        .unwrap()
        .is_none());
    let exact = live_answer(&connection, "provider-cap:paint@hosta")
        .unwrap()
        .expect("the exact fixed id reads its own ruling");
    assert_eq!(decision_id_of(exact), "d-fixed");
}

fn scope_amend(amendment_id: &str, target: &str, reach: &str) -> Value {
    serde_json::json!({
        "ts": "2026-11-24T00:00:00Z",
        "type": SCOPE_AMEND_EVENT,
        "source": "target",
        "data": {
            "amendment_id": amendment_id,
            "target_decision_id": target,
            "reach": reach,
        },
    })
}

#[test]
fn a_scope_amend_records_by_its_amendment_id_or_refuses() {
    let temp = TempDir::new().unwrap();
    let connection = crate::backlog::open(&temp.path().join("graph.json")).unwrap();
    record(&connection, &event("d-aaaa0001")).unwrap();
    record(
        &connection,
        &scope_amend("d-cccc0003", "d-aaaa0001", "global"),
    )
    .unwrap();
    let rows = read_rows(&connection).unwrap().0;
    assert_eq!(rows.len(), 2, "the amend is its own row, no twin");
    assert_eq!(
        rows.get(1)
            .and_then(|r| r.get(de::EVENT_TYPE))
            .and_then(Value::as_str),
        Some(SCOPE_AMEND_EVENT)
    );
    // A replay of the same amendment dedupes on the event id.
    record(
        &connection,
        &scope_amend("d-cccc0003", "d-aaaa0001", "global"),
    )
    .unwrap();
    assert_eq!(read_rows(&connection).unwrap().0.len(), 2);
    // No amendment id is the damaged shape, refused at write.
    let bad = serde_json::json!({
        "ts": "2026-11-24T00:00:01Z",
        "type": SCOPE_AMEND_EVENT,
        "data": {"target_decision_id": "d-aaaa0001", "reach": "global"},
    });
    let err = insert_event(&connection, &bad).unwrap_err();
    assert!(err.contains("no amendment_id"), "{err}");
}
