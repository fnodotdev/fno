use super::*;

fn seed_graph(graph: &std::path::Path, body: &str) {
    let document: Value = serde_json::from_str(body).unwrap();
    let rows = document["entries"].as_array().unwrap();
    crate::graph_store::seed_rows(graph, rows).unwrap();
}

fn entries() -> Vec<Value> {
    serde_json::from_str(
        r#"[
            {"id": "e-1", "type": "epic", "status": "in_progress"},
            {"id": "x-1", "parent": "e-1", "status": "in_progress", "pr_number": 3,
             "slug": "x-1-slug",
             "sessions": [{"session_id": "s1"}, {"session_id": "s2"}],
             "session_id": "s3", "cost_sessions": ["s4", "s2"],
             "locked_by_harness_session": "s5"},
            {"id": "x-2", "parent": "e-1", "status": "done"},
            {"id": "x-3", "parent": "e-1", "status": "idea"}
        ]"#,
    )
    .unwrap()
}

fn no_projects() -> Result<HashMap<String, String>, String> {
    Ok(HashMap::new())
}

/// A failed owner read: the fold must answer nulls with a reason,
/// never a quiet zero.
fn no_owners() -> Result<(HashMap<String, String>, HashSet<String>), String> {
    Err("owner read did not run".to_string())
}

#[test]
fn fold_one_counts_whole_scope_lists_active_states_the_omitted_count() {
    let workers = BTreeMap::new();
    let mut e = entries();
    // Ledger-derived cost sessions arrive as objects, not bare strings;
    // both shapes can coexist in one list.
    e[1]["cost_sessions"] = json!(["s4", {"session_id": "s6", "cost_usd": 0.4}]);
    let fold = fold_one(
        "e-1",
        Some(2),
        &e,
        &no_projects(),
        &workers,
        true,
        &no_owners(),
        0,
    );
    assert_eq!(fold["status"], "ok");
    assert_eq!(fold["total"], 4);
    // x-2 (done) and x-3 (idea) are the two inactive rows.
    assert_eq!(fold["omitted"], 2);
    let nodes = fold["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[0]["id"], "e-1");
    assert_eq!(nodes[1]["sessions"][0], "s1");
    assert_eq!(nodes[1]["sessions"].as_array().unwrap().len(), 6);
    assert_eq!(nodes[1]["pr_number"], 3);
    assert_eq!(nodes[1]["slug"], "x-1-slug");
    let counts = fold["counts"].as_object().unwrap();
    let sum: i64 = counts.values().map(|v| v.as_i64().unwrap()).sum();
    assert_eq!(sum, 4);
    assert!(counts.contains_key("done") && counts.contains_key("idea"));
}

#[test]
fn fold_one_unresolved_names_the_scope_never_an_empty_table() {
    let workers = BTreeMap::new();
    let fold = fold_one(
        "ghost",
        Some(2),
        &entries(),
        &no_projects(),
        &workers,
        true,
        &no_owners(),
        0,
    );
    assert_eq!(fold["status"], "unresolved");
    assert!(fold["reason"].as_str().unwrap().contains("ghost"));
    assert!(fold["reason"]
        .as_str()
        .unwrap()
        .contains("is not an epic in the graph"));
    assert!(fold.get("nodes").is_none());
    let empty = fold_one(
        "ghost",
        Some(2),
        &[],
        &no_projects(),
        &workers,
        true,
        &no_owners(),
        0,
    );
    let reason = empty["reason"].as_str().unwrap();
    assert!(
        reason.contains("returned 0 nodes") && reason.contains("unknown, not absent"),
        "{reason}"
    );
}

#[test]
fn a_sweep_that_did_not_run_reads_unreadable_never_no_record() {
    let fold = fold_one(
        "e-1",
        Some(2),
        &entries(),
        &no_projects(),
        &BTreeMap::new(),
        false,
        &no_owners(),
        0,
    );
    let nodes = fold["nodes"].as_array().unwrap();
    assert!(!nodes.is_empty());
    for n in nodes {
        assert_eq!(n["claim_state"], "unreadable");
        assert_ne!(n["claim_state"], "no-record");
    }
}

/// One team's fold, shaped as `fold_one` returns it.
fn folds(rows: &[Value]) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    out.insert(
        "alpha".to_string(),
        json!({"status": "ok", "total": rows.len(), "counts": {},
                   "nodes": rows, "omitted": 0}),
    );
    out
}

fn row(id: &str, status: &str, claim: &str, age: f64) -> Value {
    json!({
        "id": id, "slug": "s", "status": status, "worker": Value::Null,
        "claim_state": claim, "claim_basis": Value::Null,
        "pr_number": Value::Null, "sessions": [], "age_hours": age,
        "blocked_by": Value::Null, "blocked_reason": Value::Null,
    })
}

#[test]
fn an_old_unclaimed_ready_node_is_stuck_and_a_held_one_never_is() {
    let v = stuck_verdict(&folds(&[
        row("x-1", "ready", "no-record", 2.0),
        row("x-2", "in_progress", "free", 5.5),
        // Held is not stuck however old it is.
        row("x-3", "ready", "live", 99.0),
        // Young is not stuck however unclaimed it is.
        row("x-4", "ready", "no-record", 0.2),
    ]));
    assert_eq!(v["unclaimed"], json!(["x-1", "x-2"]));
    let line = stuck_line(&v);
    assert!(line.contains("2 ready over 60m with no worker"));
    assert!(!line.contains("x-3") && !line.contains("x-4"));
}

/// An ok fold carries its scope's epic load and the configured cap;
/// done and deferred children never count, and a sub-epic is its own
/// row (AC1-HP).
#[test]
fn an_ok_fold_carries_the_epic_load_and_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    crate::paths::pin_test_claims_root(dir.path());
    std::fs::write(
        dir.path().join("config.toml"),
        "[backlog]\nepic_max_open_children = 3\n",
    )
    .unwrap();
    let graph = dir.path().join("graph.json");
    seed_graph(
        &graph,
        &serde_json::to_string(&json!({"entries": [
            {"id": "e-1", "type": "epic", "status": "in_progress", "title": "Epic",
             "slug": "e-1", "priority": "p2", "created_at": "2026-09-11T00:00:00+00:00"},
            {"id": "x-1", "parent": "e-1", "status": "in_progress", "title": "Child",
             "slug": "x-1", "priority": "p2", "created_at": "2026-09-11T00:00:00+00:00"},
            {"id": "x-2", "parent": "e-1", "status": "ready", "title": "Child",
             "slug": "x-2", "priority": "p2", "created_at": "2026-09-11T00:00:00+00:00"},
            {"id": "x-3", "parent": "e-1", "status": "idea", "title": "Child",
             "slug": "x-3", "priority": "p2", "created_at": "2026-09-11T00:00:00+00:00"},
            {"id": "x-done", "parent": "e-1", "status": "done", "title": "Closed",
             "slug": "x-done", "priority": "p2", "created_at": "2026-09-11T00:00:00+00:00"},
            {"id": "x-def", "parent": "e-1", "status": "deferred", "title": "Parked",
             "slug": "x-def", "priority": "p2", "created_at": "2026-09-11T00:00:00+00:00"},
            {"id": "e-2", "type": "epic", "parent": "e-1", "status": "in_progress",
             "title": "Sub-epic", "slug": "e-2", "priority": "p2",
             "created_at": "2026-09-11T00:00:00+00:00"},
            {"id": "k-1", "parent": "e-2", "status": "in_progress", "title": "Grand",
             "slug": "k-1", "priority": "p2", "created_at": "2026-09-11T00:00:00+00:00"},
            {"id": "k-2", "parent": "e-2", "status": "ready", "title": "Grand",
             "slug": "k-2", "priority": "p2", "created_at": "2026-09-11T00:00:00+00:00"}
        ]}))
        .unwrap(),
    );
    let cwd = dir.path().to_path_buf();
    let teams = vec![json!({"scope": "e-1", "level": 2})];
    let fold = org_fold(
        &graph,
        &cwd,
        None,
        &dir.path().join("registry.json"),
        &teams,
    )
    .unwrap();
    let scope = &fold["scope_nodes"]["e-1"];
    assert_eq!(scope["epic_cap"], json!(3));
    assert_eq!(
        scope["epics"],
        json!([
            {"id": "e-1", "open_children": 4, "full": true},
            {"id": "e-2", "open_children": 2, "full": false}
        ])
    );
    assert_eq!(scope["idea_cap"], json!({"cap": 400, "source": "default"}));
    assert_eq!(
        scope["ideas"],
        json!([{"scope": "epic:e-1", "open_ideas": 1, "full": false}])
    );
}
