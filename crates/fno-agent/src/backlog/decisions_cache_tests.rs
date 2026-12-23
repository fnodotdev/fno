use super::*;

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

#[test]
fn parses_the_gate_argv_shapes() {
    let held = argv(&[
        "backlog",
        "decisions",
        "pr-hold:o/r#7",
        "--lane",
        "law",
        "--state",
        "live",
        "--json",
    ]);
    let q = parse_query(&held).expect("gate shape parses");
    assert_eq!(q.subject, Some("pr-hold:o/r#7"));
    assert_eq!(q.lane, Some("law"));
    assert_eq!(q.state, Some("live"));
    assert_eq!(q.limit, 0);

    let lane_only = argv(&[
        "backlog",
        "decisions",
        "--lane",
        "law",
        "--state",
        "live",
        "--limit",
        "0",
        "--json",
    ]);
    let q = parse_query(&lane_only).expect("lane listing parses");
    assert_eq!(q.subject, None);
    assert_eq!(q.limit, 0);

    let dash_j = argv(&["backlog", "decisions", "x", "-J"]);
    let q = parse_query(&dash_j).expect("the machine-output twin spelling parses");
    assert_eq!(q.subject, Some("x"));
}

#[test]
fn non_decisions_or_human_argv_answers_none() {
    assert!(parse_query(&argv(&["doctor", "test"])).is_none());
    assert!(
        parse_query(&argv(&["backlog", "decisions", "x", "--lane", "law"])).is_none(),
        "no --json falls through to the CLI"
    );
    assert!(
        parse_query(&argv(&[
            "backlog",
            "decisions",
            "x",
            "--json",
            "--output",
            "f.json"
        ]))
        .is_none(),
        "an --output ask renders through the CLI"
    );
    assert!(
        parse_query(&argv(&["backlog", "decisions", "x", "--wat", "--json"])).is_none(),
        "an unknown flag refuses at the CLI"
    );
}

#[test]
fn scheme_subjects_skip_the_graph_read_but_node_ids_keep_it() {
    // The branch is structural: scheme-shaped subjects answer with no
    // entries, and the function delegates everything else. Assert the
    // skip arm directly through a colon subject on the law lane.
    let entries = entries_for(Some("pr-hold:o/r#7"), None);
    assert!(
        entries.is_none(),
        "scheme subject on the law lane skips the read"
    );
    // A colon-free non-id subject keeps the CLI's soft read (which may
    // load the graph); only the shape decision is asserted here, so run
    // it only when a graph exists.
    if crate::graph_get::default_graph_path().exists() {
        let entries = entries_for(Some("no-such-subject-shape"), Some("law"));
        assert!(entries.is_some(), "colon-free subject keeps the soft read");
    }
}

#[test]
fn exact_hold_subject_keeps_node_expiry_reads_without_unrelated_reads() {
    let rows = vec![json!({
        "subject": "pr-hold:o/r#8",
        "lane": "coord",
        "expiry_ref": {"kind": "node", "node_id": "x-0001"}
    })];
    assert!(!super::super::decisions_cli::any_row_reads_graph(
        &rows,
        Some("pr-hold:o/r#7"),
        None
    ));
    assert!(super::super::decisions_cli::any_row_reads_graph(
        &rows,
        Some("  PR-HOLD:O/R#8  "),
        None
    ));
    assert!(super::super::decisions_cli::any_row_reads_graph(
        &rows,
        Some("node-alias"),
        None
    ));
}

#[test]
fn cache_render_parity_with_the_full_read() {
    // A wide row, a retraction, and a superseder: the lifecycle
    // derivation must answer identically through the cached render and
    // the full read over the same rows.
    let rows = vec![
        json!({
            "_event_type": "operator_decision",
            "decision_id": "d-00000001",
            "subject": "pr-hold:o/r#7",
            "decision": "hold",
            "authority_source": "operator",
            "scope": "global",
            "ts": "2026-11-10T00:00:01Z",
            "text": "veto this merge",
        }),
        json!({
            "_event_type": "decision_retracted",
            "target_decision_id": "d-00000001",
            "retraction_id": "r-00000001",
            "ts": "2026-11-10T00:00:02Z",
            "reason": "released",
        }),
        json!({
            "_event_type": "operator_decision",
            "decision_id": "d-00000002",
            "subject": "pr-hold:o/r#7",
            "decision": "hold",
            "authority_source": "operator",
            "scope": "global",
            "supersedes": "d-00000001",
            "ts": "2026-11-10T00:00:03Z",
            "text": "hold again",
        }),
        json!({
            "_event_type": "operator_decision",
            "decision_id": "d-00000003",
            "subject": "unrelated-subject",
            "decision": "note",
            "authority_source": "operator",
            "scope": "global",
            "ts": "2026-11-10T00:00:04Z",
        }),
    ];
    let held = argv(&[
        "backlog",
        "decisions",
        "pr-hold:o/r#7",
        "--lane",
        "law",
        "--state",
        "live",
        "--json",
    ]);
    let query = parse_query(&held).unwrap();
    let Answer::Bytes(cached) = render_rows(&rows, 0, &query) else {
        panic!("the fixture's readable rows render as bytes");
    };
    #[derive(serde::Deserialize)]
    struct RenderedDecisions {
        decisions: Vec<Value>,
    }
    let rendered: RenderedDecisions = serde_json::from_slice(&cached).unwrap();
    let full = crate::backlog::decisions_cli::list_core_over(
        &rows,
        0,
        crate::backlog::decisions_cli::GraphEntries::default(),
        Some("pr-hold:o/r#7"),
        Some("law"),
        Some("live"),
        false,
    );
    assert_eq!(
        rendered.decisions, full.rows,
        "the cached render answers the same rows the full read derives"
    );
}

#[test]
fn the_store_key_moves_on_a_decision_or_a_certificate_and_on_no_other_graph_write() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _home =
        crate::claims::EnvVarGuard::set(crate::paths::HOME_ENV, dir.path().to_str().unwrap());
    let graph = dir.path().join("graph.json");
    let jsonl = dir.path().join("decisions.jsonl");
    let store = crate::backlog::api::Store::new(&graph);
    let ruling = |id: &str| {
        json!({"type": "operator_decision", "ts": "2026-10-30T00:00:00Z", "source": "backlog",
               "data": {"decision_id": id, "subject": "pr-hold:o/r#7", "decision": "hold",
                        "authority_source": "operator"}})
    };
    let ids = || match live_at(&graph, &jsonl) {
        Ok(index) => index
            .rows
            .iter()
            .filter_map(|row| row.pointer("/decision_id")?.as_str().map(str::to_string))
            .collect::<Vec<_>>(),
        Err(reason) => panic!("live rulings read: {reason}"),
    };
    let cached_ids = || match store_rows_at(&graph, &jsonl) {
        StoreRead::Rows(rows, _) => rows
            .iter()
            .filter_map(|row| row.pointer("/decision_id")?.as_str().map(str::to_string))
            .collect::<Vec<_>>(),
        StoreRead::Unreadable(reason) => panic!("the store reads: {reason}"),
    };
    crate::backlog::api::decision_record(&store, ruling("d-00000001")).unwrap();
    let first = store_key(&graph, &jsonl).expect("a readable table has a key");
    assert_eq!(ids(), ["d-00000001"]);
    assert_eq!(ids(), cached_ids());

    let node = json!({"id": "x-0001", "slug": "x-0001", "title": "n", "type": "feature",
                      "status": "idea", "priority": "p2"});
    crate::graph_store::seed_rows(&graph, &[node]).unwrap();
    assert!(store_key(&graph, &jsonl) == Some(first.clone()));

    crate::backlog::api::decision_record(&store, ruling("d-00000002")).unwrap();
    assert!(store_key(&graph, &jsonl) != Some(first));
    assert_eq!(ids(), ["d-00000001", "d-00000002"]);

    // Installing a certificate writes no decision, yet it withholds the
    // global law this machine's user never signed.
    let unsigned = json!({"type": "operator_decision", "ts": "2026-11-04T00:00:00Z",
                          "source": "backlog",
                          "data": {"decision_id": "d-00000003", "subject": "topic",
                                   "decision": "Ruling.", "authority_source": "operator",
                                   "scope": "global"}});
    crate::backlog::api::decision_record(&store, unsigned).unwrap();
    assert_eq!(ids(), ["d-00000001", "d-00000002", "d-00000003"]);
    let user_key =
        crate::machine_key::MachineKey::load_or_create(&dir.path().join("user.pk8")).unwrap();
    let own = crate::machine_key::own().unwrap().public_key();
    std::fs::write(
        crate::machine_key::cert_path(dir.path()),
        crate::machine_key::mint_cert(&user_key, "jason", &own, 1),
    )
    .unwrap();
    assert_eq!(ids(), ["d-00000001", "d-00000002"]);
}

#[test]
fn advisory_closure_reuses_rows_but_exact_reads_observe_closure() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let hold = || crate::decision_index::Index {
        rows: vec![
            json!({"subject": "topic", "expiry_ref": {"kind": "node", "node_id": "x-0001"}}),
        ],
        damaged: 0,
    };
    let mut unreadable = hold();
    crate::decision_index::drop_expired(&mut unreadable, &graph);
    assert_eq!(unreadable.rows.len(), 1);
    let node = json!({"id": "x-0001", "slug": "x-0001", "title": "n", "type": "feature", "status": "idea", "priority": "p2"});
    crate::graph_store::seed_rows(&graph, &[node.clone()]).unwrap();
    let mut first = hold();
    crate::gc_sweep::graph_snapshot::advisory(|| {
        crate::decision_index::drop_expired(&mut first, &graph)
    });
    assert_eq!(first.rows.len(), 1);
    let mut closed = node;
    closed
        .as_object_mut()
        .expect("node fixture is an object")
        .extend([
            ("completed_at".into(), json!("2026-12-19T00:00:00Z")),
            ("status".into(), json!("done")),
        ]);
    crate::graph_store::seed_rows(&graph, &[closed]).unwrap();
    let mut cached = hold();
    crate::gc_sweep::graph_snapshot::advisory(|| {
        crate::decision_index::drop_expired(&mut cached, &graph)
    });
    assert_eq!(
        cached.rows.len(),
        1,
        "a cached open row keeps the hold longer"
    );
    let mut exact = hold();
    crate::decision_index::drop_expired(&mut exact, &graph);
    assert!(
        exact.rows.is_empty(),
        "the exact reader sees the closed node"
    );
}

/// The narrow closure read keeps the same decisions as the full rows, for
/// each way a node closes, and it sees a node closed just now.
#[test]
fn the_closure_read_expires_the_same_decisions_as_the_full_rows() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let node = |id: &str, facts: Value| {
        let mut row = json!({"id": id, "slug": id, "title": "n", "type": "feature", "status": "idea", "priority": "p2"});
        let facts = facts.as_object().expect("facts are an object").clone();
        row.as_object_mut().expect("a row object").extend(facts);
        row
    };
    let at = "2026-12-19T00:00:00Z";
    let mut rows = vec![
        node("x-0001", json!({})),
        node("x-0002", json!({"completed_at": at})),
        node("x-0003", json!({"superseded_by": "x-0001"})),
        node(
            "x-0004",
            json!({"superseded_by": "x-0001", "supersession": {"successor": "x-0001"}}),
        ),
        node(
            "x-0005",
            json!({"superseded_by": "x-0001", "supersession": {"successor": "x-0001", "verified_at": at}}),
        ),
        // No title: the store carries these two rows raw.
        json!({"id": "x-0006", "status": "idea", "completed_at": format!("deferred:{at}")}),
        json!({"id": "x-0007", "status": "done", "completed_at": at}),
    ];
    let held = |narrow: bool| -> Vec<String> {
        let mut index = crate::decision_index::Index {
            rows: (1..=7)
                .map(|n| json!({"subject": "topic", "expiry_ref": {"kind": "node", "node_id": format!("x-000{n}")}}))
                .collect(),
            damaged: 0,
        };
        if narrow {
            crate::decision_index::drop_expired(&mut index, &graph);
        } else {
            let full = crate::graph_store::read_rows(&graph).unwrap();
            crate::decision_index::drop_expired_in(&mut index, &full);
        }
        index
            .rows
            .iter()
            .filter_map(|row| row.pointer("/expiry_ref/node_id"))
            .map(Value::to_string)
            .collect()
    };
    crate::graph_store::seed_rows(&graph, &rows).unwrap();
    assert_eq!(held(true), held(false));
    assert_eq!(held(true), ["\"x-0001\"", "\"x-0004\"", "\"x-0006\""]);

    *rows.first_mut().expect("a first row") = node("x-0001", json!({"completed_at": at}));
    crate::graph_store::seed_rows(&graph, &rows).unwrap();
    assert_eq!(held(true), ["\"x-0004\"", "\"x-0006\""]);
}

#[test]
fn cached_closed_verdict_does_not_expire_a_hold_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let mut node = json!({"id": "x-0001", "slug": "x-0001", "title": "n", "type": "feature", "status": "done", "priority": "p2", "completed_at": "2026-12-19T00:00:00Z"});
    crate::graph_store::seed_rows(&graph, &[node.clone()]).unwrap();
    let hold = || crate::decision_index::Index {
        rows: vec![
            json!({"subject": "topic", "expiry_ref": {"kind": "node", "node_id": "x-0001"}}),
        ],
        damaged: 0,
    };
    let mut closed = hold();
    crate::decision_index::drop_expired(&mut closed, &graph);
    assert!(closed.rows.is_empty());
    node.as_object_mut()
        .expect("node fixture is an object")
        .extend([
            ("status".into(), json!("idea")),
            ("completed_at".into(), Value::Null),
        ]);
    crate::graph_store::seed_rows(&graph, &[node]).unwrap();
    let mut reopened = hold();
    crate::decision_index::drop_expired(&mut reopened, &graph);
    assert_eq!(reopened.rows.len(), 1);
}

#[test]
fn advisory_render_cannot_hide_a_reopened_hold_from_authorization() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", dir.path().to_str().unwrap());
    let graph = crate::graph_get::default_graph_path();
    let node = |closed| json!({"id":"x-0001", "slug":"n", "title":"n", "type":"feature", "priority":"p2", "status": if closed {"done"} else {"ready"}, "completed_at": if closed {Some("2026-12-19T00:00:00Z")} else {None}});
    crate::graph_store::seed_rows(&graph, &[node(true)]).unwrap();
    crate::backlog::api::decision_record(&crate::backlog::api::Store::new(&graph), json!({
        "type":"operator_decision", "ts":"2026-12-20T00:00:00Z", "source":"backlog",
        "data":{"decision_id":"d-00000077", "subject":"pr-hold:o/r#77", "decision":"hold", "lane":"law", "scope":"internal", "authority_source":"operator", "expiry_ref":{"kind":"node", "node_id":"x-0001"}}
    })).unwrap();
    let args = argv(&[
        "backlog",
        "decisions",
        "pr-hold:o/r#77",
        "--state",
        "live",
        "--json",
    ]);
    let count = || {
        let Some(Answer::Bytes(bytes)) = payload(&args) else {
            panic!("readable decisions")
        };
        #[derive(serde::Deserialize)]
        struct Decisions {
            decisions: Vec<Value>,
        }
        let value: Decisions = serde_json::from_slice(&bytes).unwrap();
        value.decisions.len()
    };
    assert_eq!(crate::gc_sweep::graph_snapshot::advisory(count), 0);
    crate::graph_store::seed_rows(&graph, &[node(false)]).unwrap();
    assert_eq!(crate::gc_sweep::graph_snapshot::advisory(count), 0);
    assert_eq!(count(), 1, "exact authorization sees the reopened hold");
}
