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

fn field<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(serde_json::Value::as_str)
}

fn assistant_line(model: &str) -> String {
    format!("{{\"type\":\"assistant\",\"message\":{{\"model\":\"{model}\"}}}}\n")
}

#[test]
fn the_model_reader_finds_a_codex_model_at_the_head_and_marks_a_synthetic_only_claude_start() {
    let dir = tempfile::tempdir().unwrap();
    let pad = format!(
        "{{\"type\":\"event_msg\",\"pad\":\"{}\"}}\n",
        "x".repeat(1000)
    );

    let codex = dir.path().join("rollout.jsonl");
    let mut body =
        String::from("{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6-luna\"}}\n");
    body.push_str(&pad.repeat(400));
    std::fs::write(&codex, body).unwrap();
    let got = super::read_transcript_model("codex", &codex);
    assert_eq!(field(&got, "kind"), Some("observed"));
    assert_eq!(field(&got, "model"), Some("gpt-6-luna"));

    let dead = dir.path().join("dead.jsonl");
    std::fs::write(&dead, assistant_line("<synthetic>")).unwrap();
    assert_eq!(
        field(&super::read_transcript_model("claude", &dead), "kind"),
        Some("synthetic-only")
    );

    let live = dir.path().join("live.jsonl");
    std::fs::write(
        &live,
        assistant_line("<synthetic>") + &assistant_line("claude-opus-5-5"),
    )
    .unwrap();
    let got = super::read_transcript_model("claude", &live);
    assert_eq!(field(&got, "kind"), Some("observed"));
    assert_eq!(field(&got, "model"), Some("claude-opus-5-5"));
}

#[test]
fn observe_model_finds_a_claude_transcript_under_a_configured_account_home() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let temp = tempfile::tempdir().unwrap();
    let ambient = temp.path().join("ambient");
    let account = temp.path().join("acct");
    let id = "7ebfc71b-a057-4fd1-94fa-e615ba618bc8";
    let project = account.join("projects").join("-some-project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&ambient).unwrap();
    std::fs::write(
        project.join(format!("{id}.jsonl")),
        assistant_line("claude-opus-5-5"),
    )
    .unwrap();
    let config = temp.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[[accounts.records]]\nid = \"acct\"\nconfig_dir = \"{}\"\n",
            account.display()
        ),
    )
    .unwrap();
    std::env::remove_var(crate::claude_drive::PROJECTS_DIR_ENV);
    std::env::set_var("CLAUDE_CONFIG_DIR", &ambient);
    std::env::set_var("FNO_CONFIG", &config);
    let got = super::observe_model("claude", id);
    std::env::remove_var("CLAUDE_CONFIG_DIR");
    std::env::remove_var("FNO_CONFIG");
    assert_eq!(field(&got, "kind"), Some("observed"));
    assert_eq!(field(&got, "model"), Some("claude-opus-5-5"));
}

#[test]
fn blueprint_lane_reads_inline_spawned_target_and_unknown() {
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
    // inline: the close's own blueprint claim outranks every other signal.
    let own_blue = record("blueprint-session:s1");
    let got = super::blueprint_extras(
        "blueprint-session:s1",
        true,
        "",
        "s1",
        Some(&own_blue),
        None,
    );
    assert_eq!(got.get("lane"), Some(&serde_json::json!("inline")));
    assert_eq!(
        got.get("holder_kind"),
        Some(&serde_json::json!("blueprint-session:"))
    );
    // spawned: an env-carried handover window names the lane with no claim.
    let got = super::blueprint_extras("", false, "spawn-handover:t-1", "s1", None, None);
    assert_eq!(got.get("lane"), Some(&serde_json::json!("spawned")));
    assert_eq!(got.get("holder_kind"), Some(&serde_json::Value::Null));
    // spawned: an own-handover claim record proves it too (AC1's arm); the
    // hash stays null while no node row carries a plan_path.
    std::env::set_var("FNO_WORKER_NAME", "t-1");
    let own = record("spawn-handover:t-1");
    let got = super::blueprint_extras("spawn-handover:t-1", false, "", "s1", Some(&own), None);
    assert_eq!(got.get("lane"), Some(&serde_json::json!("spawned")));
    assert_eq!(
        got.get("holder_kind"),
        Some(&serde_json::json!("spawn-handover:"))
    );
    assert_eq!(got.get("plan_sha256"), Some(&serde_json::Value::Null));
    std::env::remove_var("FNO_WORKER_NAME");
    // target: a target-session holder naming this session.
    let got = super::blueprint_extras("target-session:s1", false, "", "s1", None, None);
    assert_eq!(got.get("lane"), Some(&serde_json::json!("target")));
    assert_eq!(
        got.get("holder_kind"),
        Some(&serde_json::json!("target-session:"))
    );
    // unknown: a free claim proves no lane (AC2's arm) and still builds.
    let got = super::blueprint_extras("", false, "", "s1", None, None);
    assert_eq!(got.get("lane"), Some(&serde_json::json!("unknown")));
    std::env::remove_var("FNO_AGENT_HOME");
}
