static HANDOVER_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_thread_joins_its_handover_window_when_ambient_identity_does_not_resolve() {
    let _guard = HANDOVER_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for var in [
        "FNO_NODE_CLAIM_HOLDER",
        "TARGET_SESSION_ID",
        "CODEX_THREAD_ID",
        "CLAUDE_CODE_SESSION_ID",
    ] {
        std::env::remove_var(var);
    }
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_AGENT_HOME", home.path());
    std::env::set_var("FNO_WORKER_NAME", "t-own-thread");
    let record = |holder: &str| crate::claims::ClaimRecord {
        schema_version: 1,
        key: "node:x-aaaa".into(),
        holder: holder.into(),
        acquired_at: 0,
        pid: None,
        host: String::new(),
        pid_unavailable: false,
        expires_at: None,
        reason: None,
        harness: None,
        session_id: None,
        pid_provenance: None,
        machine_id: None,
        metadata: Default::default(),
    };
    // The roster and env-carrier lookup alone finds nothing for this session.
    assert_eq!(super::own_handover_holder("unresolved-sid"), None);
    // The shared own-session check names the window; another worker's stays refused.
    let own = record("spawn-handover:t-own-thread");
    assert_eq!(
        super::own_handover_claim("unresolved-sid", Some(&own)).as_deref(),
        Some("spawn-handover:t-own-thread")
    );
    let other = record("spawn-handover:t-someone-else");
    assert_eq!(
        super::own_handover_claim("unresolved-sid", Some(&other)),
        None
    );
    std::env::remove_var("FNO_WORKER_NAME");
    std::env::remove_var("FNO_AGENT_HOME");
}

#[test]
fn origin_first_fill_writes_once_and_names_the_holder() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(
        &graph,
        &[serde_json::json!({"id": "x-aaaa", "title": "t", "status": "ready"})],
    )
    .unwrap();
    // AC19, first clause: the empty origin takes the appending session.
    let holder = super::first_fill_origin(&graph, "x-aaaa", "claude", "sid-earlier").unwrap();
    assert_eq!(holder, None);
    let rows = crate::graph_store::read_rows(&graph).unwrap();
    let row = rows.iter().find(|r| r["id"] == "x-aaaa").unwrap();
    assert_eq!(row["source_session_id"], "sid-earlier");
    assert_eq!(row["source_harness"], "claude");
    // AC19, second clause: a filled origin is never overwritten; the
    // caller's receipt names the session that holds it.
    let holder = super::first_fill_origin(&graph, "x-aaaa", "codex", "sid-later").unwrap();
    assert_eq!(holder.as_deref(), Some("sid-earlier"));
    let rows = crate::graph_store::read_rows(&graph).unwrap();
    let row = rows.iter().find(|r| r["id"] == "x-aaaa").unwrap();
    assert_eq!(row["source_session_id"], "sid-earlier");
    assert_eq!(row["source_harness"], "claude");
}
