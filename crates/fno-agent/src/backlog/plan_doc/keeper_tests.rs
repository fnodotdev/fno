use super::*;

#[test]
fn argv_refuses_bad_input() {
    let bad = |command: &str, args: Value| argv_params(&json!({"verb": command, "args": args}));
    assert!(bad("stamp", json!(["--session-id", "s"])).is_err());
    assert!(bad("set-expected", json!(["--plan-path", "p", "--count", "x"])).is_err());
    assert!(bad("stamp", json!(["--plan-path"])).is_err());
    assert!(bad("stamp", json!(["--plan-path", "p", "--bogus", "1"])).is_err());
    assert!(bad("nope", json!(["--plan-path", "p"])).is_err());
    // A failure's message reaches the caller's stderr; success stays quiet.
    assert_eq!(
        op_result(2, "error: x".into())["warnings"],
        json!(["error: x"])
    );
    assert_eq!(op_result(0, "note".into())["warnings"], json!([]));
}

fn reconcile_state(graph: std::path::PathBuf) -> StoreState {
    crate::store_exec::fresh_store_state(
        graph,
        false,
        std::time::Duration::from_secs(2),
        None,
        None,
        None,
    )
}

fn seed_entries(graph: &std::path::Path, doc: Value) {
    crate::graph_store::seed_rows(graph, doc["entries"].as_array().unwrap()).unwrap();
}

fn reconcile_params(dir: &std::path::Path, apply: bool, archive: bool) -> Value {
    let mut p = json!({
        "op": "reconcile_status",
        "plans_dir": dir.join("plans").to_string_lossy(),
        "cwd": dir.to_string_lossy(),
        "apply": apply,
    });
    if archive {
        p["archive_path"] = json!(dir.join("graph-archive.json").to_string_lossy());
    }
    p
}

#[test]
fn terminal_writes_leave_a_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    seed_entries(
        &graph,
        json!({"entries": [
            {"id": "x-gone", "slug": "x-gone", "title": "t", "type": "feature", "status": "superseded", "priority": "p2"},
        ]}),
    );
    let state = reconcile_state(graph);
    std::fs::create_dir_all(dir.path().join("plans")).unwrap();
    let doc_path = dir.path().join("plans/a.md");
    let doc = "---\nnode: x-gone\nstatus: OPEN\n---\n# T\n\nbody\n";
    std::fs::write(&doc_path, doc).unwrap();
    let receipt = dir.path().join("state/plan-sweep/terminal-writes.jsonl");
    let params = |apply: bool, path: &std::path::Path| {
        let mut p = reconcile_params(dir.path(), apply, false);
        p["receipt_path"] = json!(path.to_string_lossy());
        p
    };

    // Dry run: the reply names the change, no receipt exists.
    super::handle_plan_docs(&state, &params(false, &receipt)).unwrap();
    assert!(!receipt.exists());

    // An unwritable location: the doc write stands, a warning names it.
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, "").unwrap();
    let bad = blocker.join("receipt.jsonl");
    let reply = super::handle_plan_docs(&state, &params(true, &bad)).unwrap();
    assert_eq!(reply["superseded"], 1);
    assert!(std::fs::read_to_string(&doc_path)
        .unwrap()
        .contains("status: \"superseded\""));
    assert!(reply["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap().contains("terminal receipt not written")));

    // Apply: the receipt names the path and both words.
    std::fs::write(&doc_path, doc).unwrap();
    super::handle_plan_docs(&state, &params(true, &receipt)).unwrap();
    let body = std::fs::read_to_string(&receipt).unwrap();
    let line: Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(line["path"], json!(doc_path.to_string_lossy()));
    assert_eq!(line["old"], json!("OPEN"));
    assert_eq!(line["new"], json!("superseded"));
}

#[test]
fn a_corrupt_store_stands_down_not_archive_only_truth() {
    // The stand-down keys on an empty map: a corrupt working store must
    // not be topped up by the archive into a map that covers no live node.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("graph.db"), "not sqlite").unwrap();
    std::fs::write(
        dir.path().join("graph-archive.json"),
        r#"{"entries": [{"id": "x-archived", "status": "done"}]}"#,
    )
    .unwrap();
    let state = reconcile_state(dir.path().join("graph.json"));
    std::fs::create_dir_all(dir.path().join("plans")).unwrap();
    std::fs::write(
        dir.path().join("plans/live.md"),
        "---\nnode: x-live-and-active\nstatus: implemented\n---\n# T\n\nbody\n",
    )
    .unwrap();

    let reply = super::handle_plan_docs(&state, &reconcile_params(dir.path(), true, true)).unwrap();
    assert_eq!(reply["stood_down"], 1);
    assert_eq!(reply["superseded"], 0);
    assert!(std::fs::read_to_string(dir.path().join("plans/live.md"))
        .unwrap()
        .contains("status: implemented"));
}
