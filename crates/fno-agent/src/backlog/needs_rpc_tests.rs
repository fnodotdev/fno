#![allow(clippy::indexing_slicing)]

use super::*;

fn scratch_home(dir: &Path) -> (AgentsHome, PathBuf) {
    let home = AgentsHome::at(dir.join(".fno/agents"));
    std::fs::create_dir_all(home.root().parent().unwrap()).unwrap();
    let cwd = dir.join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    (home, cwd)
}

/// Questions, permission prompts, waiting sessions and reviews are all question
/// rows, so one row stands for each of them here.
#[test]
fn every_row_change_shows_on_the_next_poll() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let temp = tempfile::tempdir().unwrap();
    let (home, cwd) = scratch_home(temp.path());
    crate::paths::pin_test_claims_root(temp.path());
    let root = home.root().parent().unwrap();
    let _pins = ["FNO_HOME", "FNO_STATE_DIR"]
        .map(|var| crate::claims::EnvVarGuard::set(var, root.to_str().unwrap()));
    let journal = crate::paths::space_dir(&cwd).join("events.jsonl");
    let log = |kind: &str, data: Value| {
        let ts = chrono::Utc::now().to_rfc3339();
        let row = json!({"ts": ts, "type": kind, "source": "test", "data": data});
        crate::event_store::append_envelope(&journal, &row.to_string(), None).unwrap();
    };
    let done = |ids: &[&str]| {
        let node = |id: &&str| json!({"id": id, "status": "done", "title": id, "completed_at": "2026-09-01T00:00:00Z"});
        let rows: Vec<Value> = ids.iter().map(node).collect();
        let graph = crate::org_board::graph_json_path(&cwd);
        crate::graph_store::seed_rows(&graph, &rows).unwrap();
    };
    let cache = NeedsCache::new();
    let reads = std::cell::Cell::new(0);
    let poll = || {
        let read = || {
            reads.set(reads.get() + 1);
            crate::gc_sweep::graph_snapshot::advisory(|| crate::needs::read_items(&home, &cwd))
        };
        let (answer, _) = cache.items(&home, &cwd, read).unwrap();
        (answer, reads.get())
    };

    assert_eq!(poll().1, 1);
    log(
        "operator_question",
        json!({"question_id": "q-1", "question": "Pick one", "ask": "pick", "node": "x-aaaa"}),
    );
    let (asked, count) = poll();
    assert_eq!((asked.items.len(), count), (1, 2), "a new question");
    assert!(!asked.items[0].settled);

    log(
        "control_plane_tick",
        json!({"arm": "any", "scheduler": "daemon", "acted": 0, "interval_s": 60}),
    );
    done(&["x-bbbb"]);
    assert_eq!(poll().1, 2, "another event and another node change no row");

    done(&["x-bbbb", "x-aaaa"]);
    let (settled, count) = poll();
    assert_eq!(
        (settled.items[0].settled, count),
        (true, 3),
        "its node closed"
    );

    let until = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    log(
        "operator_question_snoozed",
        json!({"question_id": "q-1", "until": until}),
    );
    assert_eq!(poll().1, 4, "a snooze");

    log(
        "attention_answer",
        json!({"item_id": "q-1", "sink": "test", "authority": "sink"}),
    );
    let (answered, count) = poll();
    assert_eq!((answered.items[0].state.as_str(), count), ("answered", 5));

    log("operator_question_closed", json!({"question_id": "q-1"}));
    let (closed, count) = poll();
    assert_eq!((closed.items.len(), count), (0, 6), "a close");

    let notes = crate::escalation::dir(&cwd);
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(notes.join("held.md"), "# Held").unwrap();
    assert_eq!(poll().1, 7, "a new escalation note");
    assert_eq!(poll().1, 7, "no change since");
}

#[test]
fn an_unreadable_answer_or_one_with_an_expired_row_is_not_held() {
    let temp = tempfile::tempdir().unwrap();
    let (home, cwd) = scratch_home(temp.path());
    let unreadable = ItemsRead {
        sources: vec![crate::needs::SourceRead {
            store: "events.jsonl".to_string(),
            readable: false,
            error: Some("permission denied".to_string()),
        }],
        ..Default::default()
    };
    let expired = ItemsRead {
        answered: vec![crate::attention::Answered {
            id: "q-1".to_string(),
            title: String::new(),
            asker: None,
            answer: String::new(),
            rung: None,
            outcome: None,
            at: String::new(),
            until: 0,
        }],
        ..Default::default()
    };
    assert_eq!(
        unreadable.unreadable().as_deref(),
        Some("events.jsonl: permission denied")
    );
    for read in [unreadable, expired] {
        let cache = NeedsCache::new();
        let reads = std::cell::Cell::new(0);
        for _ in 0..2 {
            let compute = || {
                reads.set(reads.get() + 1);
                read.clone()
            };
            cache.items(&home, &cwd, compute).unwrap();
        }
        assert_eq!(reads.get(), 2);
    }
}

#[test]
fn rpc_keeps_unreadable_source_details_in_its_answer() {
    let temp = tempfile::tempdir().unwrap();
    let (home, cwd) = scratch_home(temp.path());
    let journal = crate::paths::space_dir(&cwd).join("events.jsonl");
    std::fs::create_dir_all(&journal).unwrap();
    let req = Request::new(
        1,
        "agent.needs",
        json!({"cwd": cwd.to_string_lossy(), "leg": "items"}),
    );

    let response = rpc(&home, &req);
    let crate::protocol::ResponsePayload::Ok(answer) = response.payload else {
        panic!("unreadable source is returned with its payload");
    };
    assert_eq!(answer["answer"]["sources"][0]["readable"], false);
    assert!(answer["error"]
        .as_str()
        .is_some_and(|error| error.starts_with("events.jsonl:")));
}

#[test]
fn window_read_returns_internal_when_another_window_is_in_flight() {
    let cache = NeedsCache::new();
    let _items_guard = cache.compute.lock().unwrap();
    let independent = window_answer(1, &cache.window_compute, || json!({"items": []}));
    assert_eq!(independent.result().unwrap()["answer"]["items"], json!([]));
    drop(_items_guard);

    let _window_guard = cache.window_compute.lock().unwrap();
    let response = window_answer(1, &cache.window_compute, || {
        panic!("held lock must skip the read")
    });
    let error = response.error().expect("held lock is reported as an error");
    assert_eq!(error.code, ErrorCode::Internal);
    assert_eq!(
        error.message,
        "a compute is in flight and no current cached answer is available"
    );
}
