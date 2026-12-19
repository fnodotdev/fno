use super::*;

/// A claude `--substrate thread` row: harness claude, a recorded job
/// short id, no pid, no pane - the exact `is_one_shot_ask` shape.
fn bg_thread(name: &str) -> RegistryEntry {
    let mut e = state::RegistryEntry::default();
    e.name = name.to_string();
    e.harness = Some("claude".into());
    e.short_id = "shortjob1".to_string();
    e
}

#[test]
fn a_positive_liveness_marker_outranks_roster_absence() {
    // A live bg row absent from a readable roster (a restart rebuilt it,
    // or the worker lives under an isolated account root) whose ladder
    // still answers Alive - an advancing heartbeat or a working
    // transcript - keeps its status: one positive running marker
    // outranks absence, and the exit stamp this arm used to write
    // dropped a live lead's role off the org chart until a human
    // re-registered the session. A finished ask answers Unknown and
    // still reaps (the test above).
    let entries = vec![bg_thread("live-lead")];
    let (changes, out) = plan_reconcile(
        &entries,
        |_| Ok(false),
        || false,
        |_| true,
        |_| false, // roster readable but the session is absent from it
        |_| false,
        |_| false,
        |_| false,
        |_| RowLiveness::Alive, // the transcript keeps advancing
        true,
        1_700_000_000_000,
    );
    assert_eq!(
        changes[0].new_status, None,
        "roster absence never outranks a positive running marker"
    );
    assert_eq!(changes[0].new_liveness, Some("alive"));
    assert!(out.updated.is_empty() && out.recovered.is_empty());
}

#[test]
fn a_worker_waiting_on_its_open_pr_is_not_reaped_by_silence() {
    // A worker whose node carries an open PR is waiting on a CI run or a
    // merge, and its silence is the watching protocol: zero turns while
    // its watcher polls. Two hours idle with a pending check settles
    // nothing; the flip would strand the PR and free the lane the
    // duplicate spawn takes. A row stamped Orphaned under an earlier
    // sweep recovers its seat, which the spawn gate counts again.
    let waiter = bg_thread("ci-waiter");
    let mut stamped = bg_thread("ci-stamped");
    stamped.status = AgentStatus::Orphaned;
    let merged = bg_thread("shipped");
    let entries = vec![waiter, stamped, merged];
    assert!(
        entries.iter().all(|e| e.is_one_shot_ask()),
        "the hold rides the bg-thread lane, or this test proves nothing"
    );
    let (changes, out) = plan_reconcile(
        &entries,
        |_| Ok(false),
        || false,
        |_| true,
        |_| false,               // roster absent: the watchers ended their turns
        |e| e.name != "shipped", // the open-PR hold, read from the graph rows
        |_| false,
        |_| false,
        |_| RowLiveness::Unknown, // 2h idle: the ladder answers Unknown
        true,                     // roster readable
        1_700_000_000_000,
    );
    assert_eq!(
        changes[0].new_status, None,
        "an open-PR row is never settled by roster absence or a quiet ladder"
    );
    assert_eq!(
        changes[1].new_status,
        Some(AgentStatus::Live),
        "a row orphaned while PR-busy recovers its seat"
    );
    assert_eq!(
        changes[2].new_status,
        Some(AgentStatus::Exited),
        "the sibling whose PR is recorded merged takes today's path"
    );
    assert_eq!(out.orphans, Vec::<String>::new());
    assert!(
        changes[0]
            .new_status
            .map(|s| crate::spawn_gate::status_is_liveish(&s))
            .unwrap_or(true),
        "the held row's settled status stays liveish: no spawn takes its lane"
    );
}

#[test]
fn team_running_rejects_a_recycled_pid_on_start_time_mismatch() {
    // The roster pid must be LIVE on this machine (the test process's
    // own), so the ESRCH probe passes and the start-time compare is what
    // the assertions exercise.
    let roster_json = format!(
        r#"{{"proto":1,"supervisorPid":4242,"updatedAt":1,"workers":{{"a1b2c3d4":{{"pid":{},"procStart":111,"sessionId":"a1b2c3d4-1111-2222-3333-444455556666"}}}}}}"#,
        std::process::id()
    );
    let roster = crate::claude_roster::ClaudeRoster::parse(roster_json.as_bytes()).unwrap();
    let witness = BgRoster {
        roster: Some(roster),
        readable: true,
        listing: crate::claude_roster::ClaudeAgentsSnapshot::unknown("not read"),
    };
    let mut e = state::RegistryEntry::default();
    e.name = "lead".into();
    e.harness = Some("claude".into());
    e.harness_session_id = Some("a1b2c3d4-1111-2222-3333-444455556666".into());
    // The recorded start time no longer matches the roster's: the pid
    // was recycled, so the row is not a running witness.
    e.pid_start_time = Some(222);
    assert!(
        !witness.team_running(&e),
        "a recycled pid fails the start-time compare"
    );
    e.pid_start_time = Some(111);
    assert!(witness.team_running(&e));
    e.pid_start_time = None;
    assert!(
        witness.team_running(&e),
        "a missing row start time leaves the pid answer standing"
    );
}

/// A headless row the ladder cannot vouch for, quiet past the settle
/// window with no session ever bound: the arm settles it Exited under
/// `failed-to-start`, and the applied write lands the word on the row.
#[test]
fn a_quiet_headless_row_past_the_window_settles_failed_to_start() {
    let mut entry = state::RegistryEntry::default();
    entry.name = "t-once".into();
    entry.substrate = Some("headless".into());
    entry.status = AgentStatus::Live;
    entry.created_at = "2026-11-12T00:00:00Z".into();
    let entries = vec![entry.clone()];
    let spawned_at =
        crate::event_store::parse_rfc3339_ms(&entry.created_at).expect("test clock parses");
    let now = spawned_at + HEADLESS_SETTLE_WINDOW_MS + 1;
    let (changes, _out) = plan_reconcile(
        &entries,
        |_| Ok(true),
        || false,
        |_| true,
        |_| false,
        |_| false,
        |_| false,
        |_| false,
        |_| RowLiveness::Unknown,
        true,
        now,
    );
    assert_eq!(changes.len(), 1, "the headless arm owns the row");
    let settle = changes.first().expect("the headless arm owns the row");
    assert_eq!(settle.new_status, Some(AgentStatus::Exited));
    assert_eq!(
        settle.new_result,
        Some(state::HeadlessResult::FailedToStart)
    );
    assert_eq!(settle.new_liveness, Some("dead"));
    // The applied write carries the word onto the row beside the stamp.
    let titles: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    let mut reg = state::Registry::default();
    reg.entries.push(entry);
    apply_reconcile_changes(
        &mut reg,
        &entries,
        &changes,
        &titles,
        &SweepMode::Full,
        "2026-11-12T00:20:00Z",
    );
    let row = reg.find_mut("t-once").unwrap();
    assert_eq!(row.status, AgentStatus::Exited);
    assert_eq!(row.result, Some(state::HeadlessResult::FailedToStart));
    assert!(row.exited_at.is_some(), "the Exited write stamps the time");
}
