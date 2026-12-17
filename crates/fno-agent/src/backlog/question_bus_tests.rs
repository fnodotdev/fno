use super::*;
use crate::store_remote::test_primary;

fn ask(me: &Host, qid: &str) {
    let event = json!({"ts": "2026-10-27T00:00:00Z", "type": "operator_question",
            "source": "test", "data": {"question_id": qid, "question": "ship it?", "asker": "w1"}});
    crate::provider_cap::append_questions_row(&me.index(), &event).unwrap();
}

type Notices = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

fn machine(id: &str, host: &str, dir: &tempfile::TempDir, notices: &Notices) -> Host {
    let notices = notices.clone();
    Host {
        machine: id.into(),
        host: host.into(),
        root: dir.path().into(),
        home: crate::paths::AgentsHome::at(dir.path().join("agents")),
        notify: Box::new(move |_, body| {
            notices.borrow_mut().push(body.to_string());
            true
        }),
    }
}

fn reasons(me: &Host) -> Vec<String> {
    let closed = fold(&me.index()).closed.into_values();
    closed
        .map(|c| c["data"]["reason"].as_str().unwrap_or_default().into())
        .collect()
}

// One declaration for the bus's two-machine contracts: the CI delta caps
// new test declarations.
#[test]
fn a_question_crosses_machines_and_its_close_follows() {
    let primary = test_primary::start();
    let remote = &primary.remote;
    ensure_schema(remote).unwrap();
    let (ta, tb) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let notices = Notices::default();
    let a = machine("m-A", "hosta", &ta, &notices);
    let b = machine("m-B", "hostb", &tb, &notices);

    // B asks; A's beat copies it once, stamped with B's host, beside
    // A's own question of the same id.
    ask(&a, "q-1");
    ask(&b, "q-1");
    assert_eq!(beat(remote, &b).unwrap().published, 1);
    let first = beat(remote, &a).unwrap();
    assert_eq!(
        (first.copied, first.peer_hosts),
        (1, vec!["hostb".to_string()])
    );
    // A quiet beat folds the journal once; a beat that wrote it refolds.
    FOLDS.with(|n| n.set(0));
    assert_eq!(
        beat(remote, &a).unwrap(),
        Beat {
            peer_hosts: vec!["hostb".into()],
            ..Beat::default()
        }
    );
    assert_eq!(FOLDS.with(|n| n.get()), 1);
    let copy = fold(&a.index()).asked["q-1@hostb"].clone();
    assert_eq!(
        (copy["data"]["host"].as_str(), peer_origin(&copy)),
        (Some("hostb"), Some("m-B"))
    );

    // B climbs it; the climbed row replaces the primary record and A's
    // copy follows.
    let mut climbed = fold(&b.index()).asked["q-1"].clone();
    climbed["data"]["via"] = json!([{"holder_name": "tomas", "evidence": "read PR 12"}]);
    crate::provider_cap::append_questions_row(&b.index(), &climbed).unwrap();
    assert_eq!(beat(remote, &b).unwrap().published, 1);
    assert_eq!(beat(remote, &a).unwrap().copied, 1);
    assert_eq!(climbs(&fold(&a.index()).asked["q-1@hostb"]), 1);

    // B closes it; the close publishes and A's copy follows.
    let close = json!({"ts": "2026-10-27T00:01:00Z", "type": "operator_question_closed",
            "source": "test", "data": {"question_id": "q-1", "answer": "yes"}});
    crate::provider_cap::append_questions_row(&b.index(), &close).unwrap();
    assert_eq!(beat(remote, &b).unwrap().published, 1);
    assert_eq!(beat(remote, &a).unwrap().closed, 1);
    assert_eq!(
        reasons(&a),
        vec!["closed on hostb: answered: yes".to_string()]
    );

    // A copy whose origin row is gone from a clean pull closes as gone.
    ask(&b, "q-2");
    beat(remote, &b).unwrap();
    assert_eq!(beat(remote, &a).unwrap().copied, 1);
    let db = primary.db.lock().unwrap();
    db.execute("DELETE FROM fleet_question WHERE question_id = 'q-2'", [])
        .unwrap();
    drop(db);
    assert_eq!(beat(remote, &a).unwrap().closed, 1);
    assert!(reasons(&a).contains(&"gone from hostb".to_string()));
}

// A primary from before the refusal columns gains them on the next start.
#[test]
fn ensure_schema_adds_the_refusal_columns_to_an_old_answer_table() {
    let primary = test_primary::start();
    primary
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TABLE fleet_question_answer (machine_id TEXT NOT NULL, \
question_id TEXT NOT NULL, origin_machine TEXT NOT NULL, answer_host TEXT NOT NULL, \
record TEXT NOT NULL, created_at INTEGER NOT NULL, applied_at INTEGER, \
PRIMARY KEY (machine_id, question_id))",
        )
        .unwrap();
    ensure_schema(&primary.remote).unwrap();
    ensure_schema(&primary.remote).unwrap();
    let reply = primary
        .remote
        .execute(
            "SELECT COUNT(*) FROM pragma_table_info('fleet_question_answer') \
WHERE name IN ('refused', 'reported_at')",
            &[],
        )
        .unwrap();
    assert_eq!(reply.rows[0][0], SqlValue::Integer(2));
}

// One declaration for the apply lane's notes contract: the CI delta caps
// new test declarations.
#[test]
fn an_applied_peer_answer_keeps_the_notes_its_record_carried() {
    let dir = tempfile::tempdir().unwrap();
    let notices = Notices::default();
    let a = machine("m-A", "hosta", &dir, &notices);
    ask(&a, "q-notes");
    // The record shape the answering machine publishes: an option pick with
    // notes beside it.
    let record = json!({"type": "attention_answer", "data": {
        "origin_question_id": "q-notes", "option": 2, "words": "check legal first",
        "host": "hostb", "attested_by": "m-B"}});
    let local = fold(&a.index());
    assert!(matches!(
        apply_one(&a, &local, "m-B", &record),
        Applied::Done
    ));
    let raw = crate::event_store::journal_text(&a.index(), &[]);
    let row = raw
        .lines()
        .find(|l| l.contains("attention_answer"))
        .unwrap_or_else(|| panic!("no answer row: {raw}"));
    let v: Value = serde_json::from_str(row).unwrap();
    assert_eq!(v.pointer("/data/option").and_then(Value::as_u64), Some(2));
    assert_eq!(
        v.pointer("/data/words").and_then(Value::as_str),
        Some("check legal first")
    );
}
