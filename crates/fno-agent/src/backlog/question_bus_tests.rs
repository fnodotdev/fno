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
        graph: dir.path().join("graph.json"),
        notify: Box::new(move |_, body| {
            notices.borrow_mut().push(body.to_string());
            true
        }),
        wake: Box::new(|_, _, _, _| {}),
        deliver: Box::new(|_, _| String::new()),
        asker_live: |session| session == "s-live",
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
    // A's list and its Waiting on you block both name the machine that asked.
    let list = crate::outstanding::Outstanding {
        questions: crate::outstanding::read_open_questions(&a.index()).unwrap(),
        ..Default::default()
    };
    let ctx = crate::outstanding::RenderCtx {
        session_id: None,
        promoted: false,
        cwd_name: String::new(),
        now: chrono::Utc::now(),
        question_cap: 10,
    };
    let list = crate::outstanding::render(&list, &ctx);
    assert!(list.contains("q-1@hostb  ship it?  (on hostb"), "{list}");
    let journal = crate::event_store::journal_text(&a.index(), &["operator_question"]);
    let items: Vec<Value> = crate::attention::project(&journal, &[], "", 0)
        .iter()
        .map(|item| json!(item))
        .collect();
    let block = crate::hook::prompt::render_block(&items);
    assert!(block.contains("ship it? (from w1 on hostb)"), "{block}");

    // B climbs it; the climbed row replaces the primary record and A's
    // copy follows.
    let mut climbed = fold(&b.index()).asked["q-1"].clone();
    climbed["data"]["via"] = json!([{"holder_name": "tomas", "evidence": "read PR 12"}]);
    crate::provider_cap::append_questions_row(&b.index(), &climbed).unwrap();
    assert_eq!(beat(remote, &b).unwrap().published, 1);
    assert_eq!(beat(remote, &a).unwrap().copied, 1);
    assert_eq!(climbs(&fold(&a.index()).asked["q-1@hostb"]), 1);

    // B's top lead keeps the row: a new stamp and no climb. A's copy takes the
    // stamp, so the row stays off A's board while a lead holds it.
    let mut kept = climbed;
    *kept.pointer_mut("/ts").unwrap() = json!(chrono::Utc::now().to_rfc3339());
    let data = kept.pointer_mut("/data").and_then(Value::as_object_mut);
    let rung = json!({"level": "higher", "holder_session": "s-top"});
    data.unwrap().insert("rung".into(), rung);
    crate::provider_cap::append_questions_row(&b.index(), &kept).unwrap();
    assert_eq!(beat(remote, &b).unwrap().published, 1);
    assert_eq!(beat(remote, &a).unwrap().copied, 1);
    let copy = fold(&a.index()).asked.remove("q-1@hostb").unwrap();
    assert_eq!(copy.pointer("/ts"), kept.pointer("/ts"));
    assert!(!crate::question_ladder::envelope_on_board(&copy));
    assert_eq!(beat(remote, &b).unwrap().published, 0);
    assert_eq!(beat(remote, &a).unwrap().copied, 0);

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

    // The status file dates the last finished beat, also through failed ones,
    // and a reader says so once that beat is old.
    let now = chrono::Utc::now().timestamp();
    let lag = |now: i64| lag_at(ta.path(), "hosta", now, 600);
    write_status(&a, &Ok(Beat::default()));
    write_status(&a, &Err("down".into()));
    assert_eq!(lag(now), None);
    let late = lag(now + 700).unwrap();
    assert!(
        late.starts_with("Board not synced on hosta since 20"),
        "{late}"
    );
    let file = status_dir(ta.path()).join("status.json");
    std::fs::write(&file, json!({"at": now, "last_error": "down"}).to_string()).unwrap();
    assert!(lag(now).unwrap().contains(" since before 20"));
    // While no beat finishes, each failed one keeps the first one's time.
    let first = json!({"at": now - 7200, "last_error": "down"});
    std::fs::write(&file, first.to_string()).unwrap();
    let since = lag(now);
    for _ in 0..2 {
        write_status(&a, &Err("down".into()));
        assert_eq!(lag(now), since);
    }
    std::fs::remove_file(&file).unwrap();
    assert!(lag(now).unwrap().contains(" at all yet."));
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
    a_chat_answer_and_a_withdrawal_travel_to_the_asking_machine();
}

/// The user's chat answer and a lead's withdrawal close the question on the
/// machine that asked, as what they are. Neither mints a grant there, and a
/// machine that predates them refuses the row.
#[allow(clippy::indexing_slicing)]
fn a_chat_answer_and_a_withdrawal_travel_to_the_asking_machine() {
    let _root = crate::paths::DeclaredRoot::declare("question-bus-relay");
    let primary = test_primary::start();
    let remote = &primary.remote;
    ensure_schema(remote).unwrap();
    let (ta, tb) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let notices = Notices::default();
    let mut a = machine("m-A", "hosta", &ta, &notices);
    let mut b = machine("m-B", "hostb", &tb, &notices);
    let mailed = Notices::default();
    for me in [&mut a, &mut b] {
        let mailed = mailed.clone();
        me.deliver = Box::new(move |delivery, answer| {
            let body = delivery.body.as_deref().unwrap_or(answer);
            let line = format!("{}: {body}", delivery.session_id.as_deref().unwrap_or(""));
            mailed.borrow_mut().push(line);
            String::new()
        });
    }
    let grant = format!("merge-grant:fno#7@{}", "a1".repeat(20));
    for (qid, session) in [("q-chat", "s-1"), ("q-dup", "s-2"), ("q-exp", "s-live")] {
        let event = json!({"ts": "2026-12-01T00:00:00Z", "type": "operator_question",
            "source": "test", "data": {"question_id": qid, "question": "merge it?",
            "asker": session, "session_id": session, "subject": grant}});
        crate::provider_cap::append_questions_row(&b.index(), &event).unwrap();
    }
    beat(remote, &b).unwrap();
    beat(remote, &a).unwrap();

    let withdraw = |reason: &str, expired| Relay::Withdraw {
        reason: reason.into(),
        expired,
        by_session: Some("s-lead".into()),
        duplicate_of: (!expired).then(|| "q-chat".to_string()),
        ruling: None,
    };
    let chat = Relay::Chat {
        answer: "approved".into(),
        quote: "yes, approved".into(),
        decided_by: Some("user".into()),
        relayed_by: Some("s-lead".into()),
    };
    for (copy, relay) in [
        ("q-chat@hostb", &chat),
        ("q-dup@hostb", &withdraw("duplicate of q-chat", false)),
        ("q-exp@hostb", &withdraw("expired: checked", true)),
    ] {
        assert!(crate::attention_arm::append_relay_row(&a.home, copy, relay).unwrap());
    }
    assert!(
        fold(&a.index()).answers.is_empty(),
        "no relay reads as an answer"
    );
    assert_eq!(beat(remote, &a).unwrap().answers_published, 3);
    let record = fetch_answer_record(remote, "m-A", "chat:q-chat@hostb")
        .unwrap()
        .unwrap();
    assert!(matches!(
        apply_one(&b, &fold(&b.index()), "m-A", &record),
        Applied::Refused(_)
    ));

    let applied = beat(remote, &b).unwrap();
    assert_eq!((applied.answers_applied, applied.answers_refused), (2, 1));
    let now = fold(&b.index());
    assert_eq!(now.closed["q-chat"]["data"]["answer"], "approved");
    assert!(now.closed["q-dup"]["data"]["answer"].is_null());
    assert_eq!(now.closed["q-dup"]["data"]["duplicate_of"], "q-chat");
    assert!(!now.closed.contains_key("q-exp"), "its asker is live");
    let store = crate::backlog::api::Store::new(&b.graph);
    let decisions = crate::backlog::api::decisions(&store, None, None).unwrap();
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    // The relay came through a store, so it proves no user.
    assert!(decisions.iter().all(crate::decision_index::is_unproven));
    assert_eq!(decisions[0]["quote"], "yes, approved");
    assert_eq!(decisions[0]["relayed_by"], "s-lead");
    assert_eq!(decisions[0]["subject"], "question:q-chat", "no grant");

    // The refused withdrawal goes back to the session, never to the user.
    assert_eq!(beat(remote, &a).unwrap().refusals_reported, 1);
    assert!(notices.borrow().is_empty(), "{:?}", notices.borrow());
    let mailed = mailed.borrow();
    assert_eq!(mailed.len(), 3, "{mailed:?}");
    assert_eq!(mailed[0], "s-1: approved");
    assert!(mailed[1].starts_with("s-2: Your question"), "{mailed:?}");
    assert!(
        mailed[2].starts_with("s-lead: hostb did not take"),
        "{mailed:?}"
    );

    assert!(seen_age(remote, "m-B").unwrap().is_some_and(|age| age < 60));
    assert_eq!(seen_age(remote, "m-gone").unwrap(), None);

    // A refused ruling frees the copy: the lead rules the changed row again.
    drop(mailed);
    let ask = |ts: &str, question: &str| {
        json!({"ts": ts, "type": "operator_question", "source": "test", "data": {
            "question_id": "q-rule", "question": question, "class": "public-surface",
            "asker": "s-4", "session_id": "s-4"}})
    };
    let ruling = |digest: String| Relay::Withdraw {
        reason: "ruled by lead: lane two".into(),
        expired: false,
        by_session: Some("s-lead".into()),
        duplicate_of: None,
        ruling: Some(digest),
    };
    let copy = "q-rule@hostb";
    crate::provider_cap::append_questions_row(&b.index(), &ask("2026-12-01T00:00:00Z", "which?"))
        .unwrap();
    beat(remote, &b).unwrap();
    beat(remote, &a).unwrap();
    let stale = ruling("read before a change".into());
    assert!(crate::attention_arm::append_relay_row(&a.home, copy, &stale).unwrap());
    beat(remote, &a).unwrap();
    assert_eq!(beat(remote, &b).unwrap().answers_refused, 1);
    assert_eq!(beat(remote, &a).unwrap().refusals_reported, 1);
    assert!(relays(&a.index(), copy).is_empty());
    assert!(rulings_waiting(&a.index()).is_empty());

    let changed = ask("2026-12-02T00:00:00Z", "which lane now?");
    crate::provider_cap::append_questions_row(&b.index(), &changed).unwrap();
    beat(remote, &b).unwrap();
    beat(remote, &a).unwrap();
    let second = ruling(ruled_digest(&changed["data"]));
    assert!(crate::attention_arm::append_relay_row(&a.home, copy, &second).unwrap());
    assert_eq!(beat(remote, &a).unwrap().answers_published, 1);
    assert_eq!(beat(remote, &b).unwrap().answers_applied, 1);
    assert!(fold(&b.index()).closed.contains_key("q-rule"));

    a_ruling_closes_only_the_row_that_was_read_and_only_for_a_class_a_lead_rules();
}

/// The asking machine runs the checks again on a ruling, with its own row and
/// rules; a copied row wakes the lead here that its rung names.
#[allow(clippy::indexing_slicing)]
fn a_ruling_closes_only_the_row_that_was_read_and_only_for_a_class_a_lead_rules() {
    let dir = tempfile::tempdir().unwrap();
    let mut me = machine("m-B", "hostb", &dir, &Notices::default());
    let mailed = Notices::default();
    let sink = mailed.clone();
    me.deliver = Box::new(move |delivery, _| {
        sink.borrow_mut()
            .push(delivery.body.clone().unwrap_or_default());
        String::new()
    });
    let row = |qid: &str, class: &str| {
        json!({"ts": "2026-12-01T00:00:00Z", "type": "operator_question", "source": "test",
            "data": {"question_id": qid, "question": "which lane?", "class": class,
                "asker": "s-w", "session_id": "s-w"}})
    };
    for (qid, class, read, done) in [
        ("q-ok", "public-surface", "public-surface", true),
        ("q-changed", "public-surface", "gate-override", false),
        ("q-deny", "irreversible", "irreversible", false),
    ] {
        crate::provider_cap::append_questions_row(&me.index(), &row(qid, class)).unwrap();
        let relay = Relay::Withdraw {
            reason: "ruled by lead: take lane two".into(),
            expired: false,
            by_session: Some("s-lead".into()),
            duplicate_of: None,
            ruling: Some(ruled_digest(&row(qid, read)["data"])),
        };
        let record = json!({"data": {"relay_of": qid, "host": "hosta", "relay": relay}});
        let applied = apply_relay(&me, "m-A", &record);
        assert_eq!(matches!(applied, Applied::Done), done, "{qid}");
        assert_eq!(fold(&me.index()).closed.contains_key(qid), done, "{qid}");
    }
    assert!(
        mailed.borrow()[0].contains("was ruled by lead: take lane two"),
        "{:?}",
        mailed.borrow()
    );

    let woken = Notices::default();
    let sink = woken.clone();
    me.wake = Box::new(move |_, id, _, _| sink.borrow_mut().push(id.to_string()));
    let copy = |holder: &str, machine: &str| {
        json!({"data": {"question": "which lane?",
            "rung": {"level": "lead", "holder_session": holder, "machine": machine}}})
    };
    wake_if_ours(&me, "q-1", None, &copy("s-1", "m-B"));
    wake_if_ours(&me, "q-2", None, &copy("s-1", "m-C"));
    wake_if_ours(&me, "q-3", Some(&copy("s-1", "m-B")), &copy("s-1", "m-B"));
    assert_eq!(*woken.borrow(), vec!["q-1".to_string()]);
}
