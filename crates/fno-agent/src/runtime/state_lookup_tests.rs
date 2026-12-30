//! Lookup-law tests: the registry's primary key is the
//! `(harness, harness_session_id)` pair; a label - its own
//! name or a prior `aliases` entry - resolves, but an AMBIGUOUS label (two
//! rows answer it) resolves to nothing rather than to the first match.

use super::*;

/// One row, minimal, with the identity axes the lookups key on.
fn entry(name: &str, harness: &str, sid: Option<&str>) -> RegistryEntry {
    RegistryEntry {
        name: name.into(),
        aliases: Vec::new(),
        short_id: String::new(),
        legacy_provider: String::new(),
        provider: None,
        model: None,
        model_basis: None,
        effort: None,
        cwd: "/tmp/x".into(),
        project_root: String::new(),
        session_id: None,
        claude_session_uuid: None,
        harness: Some(harness.into()),
        harness_session_id: sid.map(str::to_string),
        predecessor_session_ids: Vec::new(),
        forked_from_session_id: None,
        launch_account: None,
        related_session_id: None,
        transcript_path: None,
        start_source: None,
        sandbox_transcript: None,
        node: None,
        node_reason: None,
        pending_session_row: None,
        requested_model: None,
        requested_provider: None,
        requested_effort: None,
        harness_args: Vec::new(),
        route_provider_id: None,
        model_name: None,
        account_record_id: None,
        messaging_socket_path: None,
        codex_session_id: None,
        gemini_session_id: None,
        mcp_channel_id: None,
        host_mode: None,
        cc_session_id: None,
        status: AgentStatus::Live,
        last_message_at: None,
        created_at: "2026-09-04T00:00:00Z".into(),
        pid: None,
        pid_start_time: None,
        keeper_child_pid: None,
        substrate: None,
        log_path: None,
        last_reconciled_at: None,
        inside_leg: None,
        exited_at: None,
        stop: None,
        mux: None,
        screen_state: None,
        role_level: None,
        role_scope: None,
        role_grantor: None,
        route_settings_path: None,
        fno_id: None,
        delivery_policy: None,
        sandbox_posture: None,
        resolved_sandbox: None,
        granted_writable_roots: Vec::new(),
        requested_permission_mode: None,
        turn_policy_source: None,
        git_grant: None,
        origin: None,
        spawn_trigger: None,
        liveness: None,
        liveness_measured_at: None,
        harness_title: None,
        launch_account_source: None,
        spawned_by_session: None,
        spawned_by_harness: None,
        spawned_by_cwd: None,
        lineage_kind: None,
        lineage_reason: None,
        adopted_by_session: None,
        legacy_claude_short_id: None,
        spawn_id: None,
        spawn_provenance: None,
        ..Default::default()
    }
}

#[test]
fn keyed_write_hits_only_the_resolved_row_ac1_hp() {
    // AC1-HP: two rows share a label; a writer that resolved ONE by session
    // id and writes under the lock changes only that row.
    let sid_a = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let sid_b = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    let mut reg = Registry::default();
    reg.entries = vec![
        entry("dup", "claude", Some(sid_a)),
        entry("dup", "claude", Some(sid_b)),
    ];
    let key = ("claude".to_string(), Some(sid_b.to_string()));
    if let Some(e) = find_keyed_mut(&mut reg, &key, "dup") {
        e.last_message_at = Some("hit".into());
    }
    assert!(
        reg.find_by_session("claude", sid_a)
            .unwrap()
            .last_message_at
            .is_none(),
        "row a untouched"
    );
    assert_eq!(
        reg.find_by_session("claude", sid_b)
            .unwrap()
            .last_message_at
            .as_deref(),
        Some("hit"),
        "row b carries the write"
    );
    // And the ambiguous label resolves to nothing: find refuses rather than
    // handing the writer whichever row iterates first.
    assert!(reg.find("dup").is_none(), "ambiguous label refuses");
    assert!(reg.find_mut("dup").is_none());
    assert_eq!(reg.label_matches_count("dup"), 2, "both rows answer it");
}

#[test]
fn ask_resolves_a_unique_short_id_and_refuses_a_shared_head() {
    // The prompt-parked notice prints the transport short id; ask must take
    // it. A head two rows share resolves to nothing.
    let sid_a = "e3c2d45e-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let sid_b = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    let mut worker = entry("t-main-red-at", "claude", Some(sid_a));
    worker.short_id = "9f00aa11".into();
    let mut reg = Registry::default();
    reg.entries = vec![worker, entry("other", "claude", Some(sid_b))];
    assert!(reg.find_name_or_full_session_id("e3c2d45e").is_none());
    let by_head = reg.find_name_session_or_short_id("e3c2d45e").unwrap();
    assert_eq!(by_head.name, "t-main-red-at");
    let by_short = reg.find_name_session_or_short_id("9f00aa11").unwrap();
    assert_eq!(by_short.name, "t-main-red-at");

    let twin = "e3c2d45e-cccc-4ccc-8ccc-cccccccccccc";
    reg.entries.push(entry("twin", "claude", Some(twin)));
    assert!(reg.find_name_session_or_short_id("e3c2d45e").is_none());
}

#[test]
fn holds_session_id_reads_any_identity_field_and_never_a_related_row() {
    // Each primary or alias id field answers alone, so a lane recognizes
    // the row its own turn produced whichever field the report machinery
    // filled first. A related-session observation against another session's
    // primary is not ownership.
    const TURN: &str = "sess_6e0f11aa-1111-4111-8111-111111111111";
    let mut row = entry("row-a", "codex", None);
    assert!(!row.holds_session_id(TURN));
    row.related_session_id = Some(TURN.into());
    assert!(!row.holds_session_id(TURN));
    row.related_session_id = None;
    row.harness_session_id = Some(TURN.into());
    assert!(row.holds_session_id(TURN));
    // A pi or opencode row has only this field, and its state reports match
    // through the daemon's lookup.
    assert!(crate::daemon::entry_holds_session(&row, TURN));
    row.harness_session_id = None;
    row.codex_session_id = Some(TURN.into());
    assert!(row.holds_session_id(TURN));
    row.codex_session_id = None;
    row.gemini_session_id = Some(TURN.into());
    assert!(row.holds_session_id(TURN));
    row.gemini_session_id = None;
    row.claude_session_uuid = Some(TURN.into());
    assert!(row.holds_session_id(TURN));
    row.claude_session_uuid = None;
    row.session_id = Some(TURN.into());
    assert!(row.holds_session_id(TURN));
    assert!(!row.holds_session_id("sess_7a1b22bb-2222-4222-8222-222222222222"));
}

#[test]
fn finalize_create_row_adopts_the_sid_row_and_refuses_a_foreign_namesake() {
    // The end write of the codex and gemini create lanes: the row holding
    // this turn's sid is this run's, so the write takes it over in place
    // (watch opt-in, log path, Exited + Finished) while the report's own
    // facts stay. The pre-wait stamp row holds no sid, so the pid names it
    // ours when the sid never joined. A same-name row holding nothing of
    // this run refuses; with no row at all the lane inserts its own, and
    // the once-path teardown retires rows by sid with a name fallback only
    // for sid-less rows.
    const TURN: &str = "sess_6e0f11aa-1111-4111-8111-111111111111";
    const STRANGER: &str = "sess_7a1b22bb-2222-4222-8222-222222222222";
    const PID: u32 = 4242;
    let log = "agents/logs/spawn-name.jsonl";

    // Adopt: the report-minted row keeps its name. Its status and result
    // now read Exited and Finished, and watch and log_path fill in.
    let mut reg = Registry::default();
    reg.entries = vec![entry("report-name", "codex", Some(TURN))];
    let mut fresh = entry("spawn-name", "codex", None);
    fresh.log_path = Some(log.into());
    assert!(finalize_create_row(
        &mut reg,
        "spawn-name",
        &fresh,
        TURN,
        PID,
        true
    ));
    assert_eq!(reg.entries.len(), 1);
    let row = reg.entries.first().expect("the adopted row survives");
    assert_eq!(row.name, "report-name");
    assert!(row.watch);
    assert_eq!(row.log_path.as_deref(), Some(log));
    assert_eq!(row.result, Some(HeadlessResult::Finished));
    assert_eq!(row.status, AgentStatus::Exited);

    // Adopt by pid: the pre-wait stamp row holds no sid, so the pid names
    // it ours; a recycled pid on another run's row must not take the adopt.
    let mut stamped = entry("spawn-name", "codex", None);
    stamped.pid = Some(PID);
    stamped.watch = true;
    let mut other_run = entry("other-run", "codex", None);
    other_run.pid = Some(PID);
    let mut reg = Registry::default();
    reg.entries = vec![other_run, stamped];
    assert!(finalize_create_row(
        &mut reg,
        "spawn-name",
        &fresh,
        TURN,
        PID,
        true
    ));
    assert_eq!(reg.entries.len(), 2);
    let row = reg
        .entries
        .iter()
        .find(|e| e.name == "spawn-name")
        .expect("the stamp row is adopted");
    assert!(row.watch);
    assert_eq!(row.result, Some(HeadlessResult::Finished));
    let recycled = reg
        .entries
        .iter()
        .find(|e| e.name == "other-run")
        .expect("the recycled-pid row survives");
    assert_eq!(recycled.result, None);

    // Adopt over a same-name stranger: ours wins, the stranger is
    // untouched.
    let mut stranger = entry("spawn-name", "codex", Some(STRANGER));
    stranger.watch = false;
    let ours = entry("report-name", "codex", Some(TURN));
    let mut reg = Registry::default();
    reg.entries = vec![stranger, ours];
    assert!(finalize_create_row(
        &mut reg,
        "spawn-name",
        &fresh,
        TURN,
        PID,
        true
    ));
    let ours_row = reg
        .entries
        .iter()
        .find(|e| e.holds_session_id(TURN))
        .expect("ours is adopted");
    assert!(ours_row.watch);
    let foreign = reg
        .entries
        .iter()
        .find(|e| e.holds_session_id(STRANGER))
        .expect("the stranger stays");
    assert!(!foreign.watch);

    // Refuse: a same-name row holding nothing of this run is a live
    // stranger's; the write refuses and the row is untouched.
    let mut foreign = entry("spawn-name", "codex", Some(STRANGER));
    foreign.watch = false;
    let mut reg = Registry::default();
    reg.entries = vec![foreign];
    let fresh2 = entry("spawn-name", "codex", None);
    assert!(!finalize_create_row(
        &mut reg,
        "spawn-name",
        &fresh2,
        TURN,
        PID,
        true
    ));
    let row = reg.entries.first().expect("the foreign row survives");
    assert!(!row.watch);
    assert!(row.holds_session_id(STRANGER));

    // Insert: no row holds the sid and no namesake exists, so the lane
    // inserts its own row.
    let mut reg = Registry::default();
    reg.entries = Vec::new();
    let mut inserted = entry("spawn-name", "codex", None);
    inserted.log_path = Some(log.into());
    inserted.harness_session_id = Some(TURN.into());
    assert!(finalize_create_row(
        &mut reg,
        "spawn-name",
        &inserted,
        TURN,
        PID,
        true
    ));
    assert_eq!(reg.entries.len(), 1);
    let row = reg.entries.first().expect("the lane's row lands");
    assert_eq!(row.name, "spawn-name");
    assert!(row.watch);

    // Once-path teardown: the turn's sid names the row to remove; a same-name
    // stranger holding its own session survives with it, and the receipt's
    // sid comes from the removed row. Without the sid key a by-name removal
    // would delete the stranger's row.
    let mut ours = entry("spawn-name", "codex", None);
    ours.codex_session_id = Some(TURN.into());
    let mut stranger = entry("spawn-name", "codex", None);
    stranger.codex_session_id = Some(STRANGER.into());
    let mut reg = Registry::default();
    reg.entries = vec![ours, stranger];
    let receipt = teardown_turn_row(&mut reg, "spawn-name", TURN);
    assert_eq!(receipt.as_deref(), Some(TURN));
    assert_eq!(reg.entries.len(), 1);
    let left = reg.entries.first().expect("the stranger survives teardown");
    assert!(left.holds_session_id(STRANGER));

    // Name fallback: a sid-less stamp row under the name is this run's
    // un-joined stamp, so the teardown retires it; the fallback never takes
    // a row holding any sid.
    let stamped = entry("spawn-name", "codex", None);
    let mut reg = Registry::default();
    reg.entries = vec![stamped];
    let receipt = teardown_turn_row(&mut reg, "spawn-name", TURN);
    assert_eq!(receipt, None);
    assert!(reg.entries.is_empty());
}
