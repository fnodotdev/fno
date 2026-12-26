use super::*;
use serde_json::json;

fn row_commit_state(graph: PathBuf) -> StoreState {
    crate::store_exec::fresh_store_state(graph, false, Duration::from_secs(2), None, None, None)
}

fn seed_rows(graph: &std::path::Path, entries: &str) {
    let doc: Value = serde_json::from_str(entries).unwrap();
    graph_store::seed_rows(graph, doc["entries"].as_array().unwrap()).unwrap();
}

/// begin's row versions ride back under `base_digests`. A fixture that
/// fell to the json leg has no map and fails here, not on the fallback.
fn row_commit_params(begin: &Value, row: Value) -> Value {
    assert!(begin["base_digests"].is_object(), "{begin}");
    json!({
        "base_version": begin["version"],
        "base_digests": begin["base_digests"],
        "changed": [row],
        "removed": [],
        "plan_rungs": {},
    })
}

/// The seed row has no status, so it rides the raw carry until the
/// first commit moves it into nodes. The move must not restart the
/// row's version at the value the second writer's begin saw.
#[test]
fn commit_rows_same_row_conflicts_and_names_the_id() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    seed_rows(&graph, r#"{"entries":[{"id":"x-left","title":"left"}]}"#);
    let state = row_commit_state(graph);
    let begin = handle_begin(&state).unwrap();
    let mut first = begin["entries"][0].clone();
    first["title"] = json!("first");
    let mut second = begin["entries"][0].clone();
    second["title"] = json!("second");

    handle_commit_rows(&state, &row_commit_params(&begin, first)).unwrap();
    match handle_commit_rows(&state, &row_commit_params(&begin, second)) {
        Err(CommitRowsError::Conflict(ids)) => assert_eq!(ids, vec!["x-left"]),
        _ => panic!("same-row commit must conflict"),
    }
}

fn read_state(graph: &std::path::Path) -> StoreState {
    crate::store_exec::fresh_store_state(
        graph.to_path_buf(),
        false,
        Duration::from_secs(2),
        None,
        None,
        None,
    )
}

#[test]
fn a_read_waits_out_an_in_flight_commit_and_never_sees_half_of_one() {
    // AC2: while a write guard is held (a commit's publish window), a
    // read blocks; when the guard drops, the read completes against the
    // published file. Asserted on the positive marker (the read finishing
    // only after release), never on a timeout absence.
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    seed_rows(
        &graph,
        "{\"entries\": [{\"id\": \"x-1\", \"title\": \"before\"}]}",
    );
    let state = Arc::new(read_state(&graph));
    let gate = Arc::clone(&state);
    let writer = std::thread::spawn(move || {
        let _w = gate.gate.write().unwrap_or_else(|e| e.into_inner());
        std::thread::sleep(Duration::from_millis(150));
        seed_rows(
            &gate.graph,
            "{\"entries\": [{\"id\": \"x-1\", \"title\": \"after\"}]}",
        );
    });
    std::thread::sleep(Duration::from_millis(30));
    let reader_state = Arc::clone(&state);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let reply = handle_read(&reader_state, &json!({})).unwrap();
        let _ = tx.send(reply);
    });
    // Positive marker: the read cannot finish while the writer holds the
    // gate (writer is at ~30ms of its 150ms hold here).
    assert!(
        rx.recv_timeout(Duration::from_millis(60)).is_err(),
        "a read must not complete while a commit's write guard is held"
    );
    let _ = writer.join();
    let reply = rx.recv().unwrap();
    let body = reply.to_string();
    assert!(
        body.contains("after"),
        "the read must observe the published write: {body}"
    );
}

#[test]
fn read_ids_returns_overlaid_rows_in_order_and_reports_missing() {
    // AC9-HP / AC10-EDGE / AC11-EDGE: one row for one id (the reply body
    // is a row, not the graph), the readiness overlay applied server-side,
    // argument order preserved, unmatched tokens reported not guessed,
    // and a mixed-case slug resolving like the batch matcher's field_eq.
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let body = serde_json::to_string(&json!({
        "entries": [
            {"id": "x-hit", "slug": "first-node", "title": "hit",
             "status": "ready", "blocked_by": ["x-gate"]},
            {"id": "x-gate", "slug": "second-node", "title": "gate",
             "status": "in_progress"},
            {"id": "x-late", "slug": "third-node", "title": "late",
             "status": "ready"},
        ]
    }))
    .unwrap();
    seed_rows(&graph, &body);
    let state = read_state(&graph);
    let reply = handle_read_ids(
        &state,
        &json!({"ids": ["x-late", "second-node", "X-HIT", "x-nope"]}),
    )
    .unwrap();
    let entries = reply["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3, "three matched tokens, one row each");
    assert_eq!(entries[0]["id"], json!("x-late"));
    assert_eq!(entries[1]["id"], json!("x-gate"));
    assert_eq!(entries[2]["id"], json!("x-hit"));
    // The overlay: x-hit is blocked by x-gate's non-terminal status.
    assert_eq!(entries[2]["status"], json!("blocked"));
    assert!(entries[2]["blocked_reason"].is_string());
    let missing: Vec<String> = reply["missing"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert_eq!(missing, vec!["x-nope".to_string()]);
    let _ = handle_read_ids(&state, &json!({"ids": ["x-hit"]})).unwrap();
    assert_eq!(
        state.file_opens.load(Ordering::SeqCst),
        0,
        "read_ids must not fill the whole cache"
    );
}

/// A store-backed fixture seeded in graph.db.
fn sqlite_state(entries: Value) -> (tempfile::TempDir, StoreState) {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    graph_store::seed_rows(&graph, entries["entries"].as_array().unwrap()).unwrap();
    let state = read_state(&graph);
    (dir, state)
}

#[test]
fn a_sqlite_write_drops_the_cache_and_the_next_read_refills() {
    // AC2-HP: a warm cache, a keeper-side write, then a read: the write
    // drops the cache, the read refills once (file_opens 2) and shows
    // the new content.
    let (_dir, state) = sqlite_state(json!({
        "entries": [{"id": "x-a", "slug": "node-a", "title": "before", "status": "ready"}]
    }));
    let _ = handle_read(&state, &json!({})).unwrap();
    assert_eq!(state.file_opens.load(Ordering::SeqCst), 1);
    handle_op(
        &state,
        &json!({
            "name": "update_fields",
            "params": {"node_id": "x-a", "fields": {"title": "written"}},
        }),
    )
    .unwrap();
    let after = handle_read(&state, &json!({})).unwrap();
    assert_eq!(
        state.file_opens.load(Ordering::SeqCst),
        2,
        "the sqlite publish drops the cache; the read refills once"
    );
    assert!(
        after.to_string().contains("written"),
        "the read must show the write: {after}"
    );
}

#[test]
fn an_unversioned_sqlite_graph_answers_unreadable_as_today() {
    // AC7-ERR: a store whose db names sqlite but holds no version errors
    // kind unreadable, and the splice refuses so the reply keeps its
    // exact shape.
    let (_dir, state) = sqlite_state(json!({
        "entries": [{"id": "x-a", "slug": "node-a", "title": "a", "status": "ready"}]
    }));
    // The store resolves through the layout now; open the same file the
    // keeper read_state seeded, not the legacy root spelling.
    let db = rusqlite::Connection::open(crate::backlog::database_path(&state.graph)).unwrap();
    db.execute("DELETE FROM graph_meta WHERE key = 'version'", [])
        .unwrap();
    drop(db);
    for params in [
        json!({}),
        json!({"fields":["id"]}),
        json!({"filter":{"state_type":"open"}}),
    ] {
        let payload =
            serde_json::to_vec(&json!({"id":3,"method":"read_strict","params":params})).unwrap();
        let req = parse_request(&payload).unwrap();
        assert!(
            splice_reply(&state, &req).is_none(),
            "an erroring read must not splice"
        );
        let reply = handle_request(&state, &payload);
        assert_eq!(
            reply.outcome.map_err(|e| e.kind),
            Err(ErrorKind::Unreadable)
        );
    }
}

#[test]
fn a_misspelled_method_and_a_non_json_frame_answer_today_s_bytes() {
    let (_dir, state) = sqlite_state(json!({"entries": []}));
    let reply = handle_request(&state, br#"{"id":9,"method":"raed","params":{}}"#);
    assert_eq!(
        serde_json::to_vec(&reply).unwrap(),
        serde_json::to_vec(&json!({"id": 9, "ok": false,
                "error": {"kind": "invalid", "message": "unknown store method \"raed\""}}))
        .unwrap()
    );
    let reply = handle_request(&state, b"not json");
    assert_eq!(reply.id, 0);
    assert_eq!(
        reply.outcome.map_err(|e| e.kind),
        Err(ErrorKind::MalformedFrame)
    );
}

fn rules_envelope(ts: &str, data: Value) -> String {
    json!({"ts": ts, "type": "operator_decision", "source": "backlog", "data": data}).to_string()
}

#[test]
fn a_rules_ask_answers_the_assembled_set_for_the_caller_cwd() {
    let lock = crate::claims::test_env_lock();
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let prev = std::env::var_os("FNO_HOME");
    std::env::set_var("FNO_HOME", td.path().join("fno-home"));
    // The journal derives from the served graph, so it sits beside it.
    let (_dir, state) = sqlite_state(json!({
        "entries": [{"id": "x-a", "slug": "node-a", "title": "a", "status": "ready"}]
    }));
    let jsonl = state
        .graph
        .parent()
        .map(|p| p.join("decisions.jsonl"))
        .expect("the served graph has a parent");
    std::fs::create_dir_all(jsonl.parent().unwrap()).unwrap();
    let mut text = rules_envelope(
        "2026-10-24T00:00:00Z",
        json!({
            "decision_id": "d-aaaa1111",
            "subject": "graph writes",
            "decision": "write the graph through fno backlog only",
            "authority_source": "operator",
            "scope": "project:fno",
        }),
    );
    text.push('\n');
    text.push_str(
            &json!({
                "ts": "2026-10-24T02:00:00Z",
                "type": "law_trigger",
                "source": "backlog",
                "data": {
                    "decision_id": "d-aaaa1111",
                    "trigger_kind": "rule",
                    "rule_toml": "id = \"law-triggered\"\nlaw = \"d-aaaa1111\"\ntext = \"graph writes\"\naction = \"warn\"\nscope = \"project:fno\"\n[rule.when]\nevents = [\"pre-tool\"]\ntools = [\"Bash\"]\ncommands = [\"cargo build*\"]",
                },
            })
            .to_string(),
        );
    text.push('\n');
    std::fs::write(&jsonl, text).unwrap();
    let payload = serde_json::to_vec(&json!({
        "id": 10, "method": "rules", "params": {"cwd": "/"}
    }))
    .unwrap();
    let reply = handle_request(&state, &payload);
    match prev {
        Some(v) => std::env::set_var("FNO_HOME", v),
        None => std::env::remove_var("FNO_HOME"),
    }
    let result = reply.outcome.expect("the rules ask answers");
    let rules = result
        .pointer("/rules")
        .and_then(Value::as_array)
        .expect("rules array");
    assert!(
        rules.iter().any(|r| r["id"] == json!("law-triggered")),
        "the imported trigger rule ships: {result}"
    );
    assert!(
        !result
            .pointer("/version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty(),
        "the version rides the reply"
    );
}

/// AC1/AC2 write mechanics: extras ride the blueprint row the close builds,
/// a re-stamp replaces the prior map wholesale (a re-blueprint refreshes the
/// plan hash instead of leaving a stale one beside the fresh row), and a
/// stamp that carries no extras never disturbs the map already carried.
#[test]
fn extras_ride_the_row_and_a_re_stamp_replaces_the_prior_map() {
    let close = |sha: &str| {
        super::session_row(
            "blueprint",
            "claude",
            "s-x",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({
                "lane": "spawned",
                "holder_kind": "spawn-handover:",
                "plan_sha256": sha,
            })),
        )
        .unwrap()
    };
    let mut entries = vec![json!({"id": "x-1"})];
    super::session_append(&mut entries, "x-1", close("hash-1")).unwrap();
    super::session_append(&mut entries, "x-1", close("hash-2")).unwrap();
    let sessions = entries
        .first()
        .and_then(|e| e.get("sessions"))
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(sessions.len(), 1);
    let row = sessions.first().unwrap();
    assert_eq!(
        row.get("extras").and_then(|x| x.get("lane")),
        Some(&json!("spawned"))
    );
    assert_eq!(
        row.get("extras").and_then(|x| x.get("plan_sha256")),
        Some(&json!("hash-2"))
    );
    let bare = super::session_row(
        "blueprint",
        "claude",
        "s-x",
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    super::session_append(&mut entries, "x-1", bare).unwrap();
    let sessions = entries
        .first()
        .and_then(|e| e.get("sessions"))
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(sessions.len(), 1);
    let row = sessions.first().unwrap();
    assert_eq!(
        row.get("extras").and_then(|x| x.get("plan_sha256")),
        Some(&json!("hash-2"))
    );
}
