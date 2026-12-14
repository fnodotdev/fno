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
    let entries = entries_for(Some("pr-hold:o/r#7"), Some("law"));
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
fn store_key_changes_when_a_store_file_moves() {
    let dir = std::env::temp_dir().join(format!("x51c4-key-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let graph = dir.join("graph.db");
    std::fs::write(&graph, b"one").unwrap();
    let jsonl = dir.join("decisions.jsonl");
    let before = store_key(&graph, &jsonl);
    std::fs::write(&graph, b"one-two-three").unwrap();
    let after = store_key(&graph, &jsonl);
    assert_ne!(before, after, "a rewritten store file invalidates the key");
    let _ = std::fs::remove_dir_all(&dir);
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
fn graph_slot_serves_repeated_reads_and_rebuilds_on_a_key_change() {
    // The graph slot answers every ask under one key from one read, and
    // a key change rebuilds: the merge gate's per-PR law listing costs
    // one graph read per store version, not one per PR.
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let count = std::cell::Cell::new(0usize);
    let read = || {
        count.set(count.get() + 1);
        Ok(vec![json!({"subject": "fixture"})])
    };
    let key = store_key(
        Path::new("/graph-cache-fixture/graph.db"),
        Path::new("/graph-cache-fixture/decisions.jsonl"),
    );
    let _first = graph_from_cache(key.clone(), read).unwrap();
    assert_eq!(count.get(), 1, "the first ask reads");
    let _second = graph_from_cache(key.clone(), read).unwrap();
    assert_eq!(count.get(), 1, "a same-key ask answers from the slot");
    let other = store_key(
        Path::new("/graph-cache-fixture/other/graph.db"),
        Path::new("/graph-cache-fixture/other/decisions.jsonl"),
    );
    let _third = graph_from_cache(other, read).unwrap();
    assert_eq!(count.get(), 2, "a key change rebuilds");
    drop(lock);
}
