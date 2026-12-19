use super::*;

/// a note appends a thread row and leaves current_state alone;
/// the node's journal rides into the thread on the first append; a
/// second note adds a row without migrating again; --replace refuses.
#[test]
fn a_note_appends_a_thread_row_and_leaves_the_state() {
    let (_lock, _root) = claims_root_pin();
    let (_dir, graph) = comment_graph();
    let graph_s = graph.to_string_lossy().into_owned();
    // A prior state and a journal record: exactly what a pre-flip node
    // carries, so the append proves both untouched-or-migrated.
    node_state::replace_state(
        graph.as_path(),
        &node_state::StateWriteInput {
            node_id: "x-t1".into(),
            body: "prior state".into(),
            if_revision: Some(0),
            source_session_id: Some("sess-old".into()),
            source_harness: None,
            reads: None,
        },
    )
    .unwrap();
    note_history::append(
        graph.as_path(),
        "x-t1",
        note_history::REASON_STATE_REPLACED,
        Some(1),
        None,
        &json!({"revision": 1, "body": "prior state"}),
        Some("sess-old"),
        None,
    )
    .unwrap();
    let rc = run_note(&argv(&[
        "--graph",
        &graph_s,
        "x-t1",
        "hello thread",
        "--kind",
        "finding",
        "--self-session",
        "sess-me",
    ]));
    assert_eq!(rc, 0, "the note appends");
    let store = super::super::api::Store::new(graph.as_path());
    let thread =
        super::super::api::comments(&store, "x-t1", &super::super::api::Page::default()).unwrap();
    assert_eq!(
        thread.nodes.len(),
        2,
        "the migrated journal row plus the new finding"
    );
    assert_eq!(
        thread.nodes[0]
            .extras
            .get("migrated")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        thread.nodes[0].body.as_deref(),
        Some("prior state"),
        "the journal record verbatim"
    );
    assert_eq!(thread.nodes[1].kind.as_deref(), Some("finding"));
    let state = node_state::read_state(
        &graph_store::read_rows(graph.as_path())
            .unwrap()
            .into_iter()
            .find(|r| RowFacts::id_of(r) == Some("x-t1"))
            .unwrap(),
    )
    .expect("state still present");
    assert_eq!(state.body, "prior state", "the state is untouched");
    assert_eq!(state.revision, 1);
    // --replace refuses: appends cannot clobber.
    let rc = run_note(&argv(&[
        "--graph",
        &graph_s,
        "x-t1",
        "clobber",
        "--replace",
    ]));
    assert_eq!(rc, 3, "--replace refuses");
    // The refusal's own suggested command runs: the feed reads.
    let rc = run_comment(&argv(&["--graph", &graph_s, "x-t1", "--list"]));
    assert_eq!(rc, 0, "the retirement's suggested read runs");
}

// -- import route -----------------------------------------------------

fn comment_graph() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let store = super::super::api::Store::new(&graph);
    super::super::api::node_create(
        &store,
        super::super::api::NodeCreateInput {
            id: "x-t1".into(),
            title: "thread fixture".into(),
            ..Default::default()
        },
    )
    .unwrap();
    (dir, graph)
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// The comment test reads the claims state through `notice_holder`'s
/// holder probe; the hermetic guard demands a temp root, and the env is
/// process-global, so the tests serialize on the shared test-env lock.
/// A module-local mutex is not enough: a concurrent scenario elsewhere in
/// the binary (burn_watch pins FNO_CLAIMS_ROOT) must not see this flip.
fn claims_root_pin() -> (std::sync::MutexGuard<'static, ()>, tempfile::TempDir) {
    let guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", root.path());
    (guard, root)
}

#[test]
fn comment_thread_cli_contract() {
    let (_lock, _root) = claims_root_pin();
    let (_dir, graph) = comment_graph();
    let graph = graph.to_string_lossy().into_owned();
    let rc = run_comment(&argv(&[
        "--graph",
        &graph,
        "x-t1",
        "rename the flag",
        "--author",
        "user",
    ]));
    assert_eq!(rc, 0, "a user comment posts");
    let store = super::super::api::Store::new(graph.as_ref());
    let read = || {
        super::super::api::comments(&store, "x-t1", &super::super::api::Page::default()).unwrap()
    };
    let thread = read();
    assert_eq!(thread.nodes.len(), 1);
    assert_eq!(
        thread.nodes[0].extras.get("author").and_then(Value::as_str),
        Some("user")
    );
    assert_eq!(
        thread.nodes[0].extras.get("state").and_then(Value::as_str),
        Some("open")
    );
    let cid = thread.nodes[0]
        .extras
        .get("comment_id")
        .and_then(Value::as_str)
        .unwrap()
        .to_string();
    let rc = run_comment(&argv(&[
        "--graph", &graph, "x-t1", "--reply", &cid, "--state", "done", "landed",
    ]));
    assert_eq!(rc, 1, "done without a ref refuses");
    let rc = run_comment(&argv(&[
        "--graph",
        &graph,
        "x-t1",
        "--reply",
        &cid,
        "--state",
        "accepted",
        "--ref",
        "node x-9 filed",
        "on it",
    ]));
    assert_eq!(rc, 0, "an accepted reply with a ref lands");
    let thread = read();
    assert_eq!(thread.nodes.len(), 2);
    assert_eq!(
        thread.nodes[0].extras.get("state").and_then(Value::as_str),
        Some("accepted")
    );
}
