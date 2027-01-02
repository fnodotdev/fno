use super::*;

#[test]
fn a_finished_headless_judge_never_enters_quiet_recovery() {
    let base = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(base.path().join("agents"));
    home.ensure_root().unwrap();
    let sid = "3e2a23bb-5e45-4a15-963c-9a69c71ccc6e";
    let mut entry = RegistryEntry::default();
    entry.name = "ordinary-name".into();
    entry.harness = Some("claude".into());
    entry.harness_session_id = Some(sid.into());
    entry.substrate = Some("headless".into());
    entry.status = crate::AgentStatus::Exited;
    entry.node = Some("x-quiet-judge".into());
    entry.node_basis = Some("first-turn".into());
    entry.cwd = base.path().join("gone").to_string_lossy().into_owned();
    let registry = crate::state::Registry {
        entries: vec![entry],
        ..Default::default()
    };
    let rows = vec![json!({"id": "x-quiet-judge", "status": "in_progress"})];
    VENDOR_LISTING.with(|slot| {
        *slot.borrow_mut() = Some(crate::claude_roster::ClaudeAgentsSnapshot::known(vec![]))
    });
    let result = run(&home, &registry, &rows);
    VENDOR_LISTING.with(|slot| *slot.borrow_mut() = None);
    result.unwrap();
    assert!(!home
        .root()
        .join("quiet-recovery")
        .join(format!("{sid}.json"))
        .exists());
    let events = crate::event_store::journal_text(&home.events_jsonl(), &[]);
    assert!(!events.contains("quiet_worker_"), "{events}");
}

/// One assistant row: real work, or a quota 429 naming its reset.
fn quota_row(ts: i64, reset: Option<i64>) -> String {
    let stamp = reset
        .map(|r| format!(" reset at {}", crate::provider_cap::epoch_to_rfc3339(r)))
        .unwrap_or_default();
    format!(
        concat!(
            r#"{{"timestamp":"{ts}","type":"assistant","isApiErrorMessage":true,"#,
            r#""message":{{"content":[{{"type":"text","text":"API Error: 429 usage limit{stamp}"}}]}}}}"#,
            "\n"
        ),
        ts = crate::provider_cap::epoch_to_rfc3339(ts),
        stamp = stamp,
    )
}

#[test]
fn quota_tail_holds_only_for_a_future_reset() {
    // The verdict scan and the stamp parse run over the in-memory lines:
    // the same contracts `quota_reset_ahead` composes, without the file
    // round-trip whose read this runner's tests cannot order reliably.
    let now = chrono::Utc::now().timestamp();
    let row = quota_row(now - 2000, Some(now + 3600));
    let lines: Vec<String> = row.lines().map(String::from).collect();
    let (ts, excerpt, unknown) = crate::provider_cap::capped_tail_lines(&lines, row.len() as u64);
    assert!(
            excerpt.is_some(),
            "the scan said {unknown:?} (ts {ts:?}); lines: {n}; marker: {marker}; serde: {serde_ok:?}; row: {row:?}",
            n = lines.len(),
            marker = lines.iter().any(|l| l.contains("\"type\":\"assistant\"")),
            serde_ok = lines
                .first()
                .map(|l| serde_json::from_str::<serde_json::Value>(l).is_ok()),
        );
    let reset = crate::provider_cap::reset_epoch_from_excerpt(
        excerpt.as_deref().expect("quota excerpt"),
        None,
        now,
    );
    assert_eq!(reset, Some(now + 3600), "the offset stamp parses");
}

#[test]
fn quota_tail_reads_not_blocked_for_passed_reset_or_clean_work() {
    let now = chrono::Utc::now().timestamp();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    std::fs::write(&path, quota_row(now - 2000, Some(now - 60))).unwrap();
    assert_eq!(quota_reset_ahead(Some(&path), false, now, || None), None);
    // A 429 with no parsable reset holds one pool window from the error.
    std::fs::write(&path, quota_row(now - 30, None)).unwrap();
    let reset = quota_reset_ahead(Some(&path), false, now, || None).unwrap_or_else(|| {
        panic!(
            "a resetless 429 still holds one window; the tail reading: {:?}",
            crate::provider_cap::capped_tail(&path)
        )
    });
    assert!(
        reset >= now + QUOTA_UNKNOWN_RESET_HOLD_S - 60,
        "the fallback holds one 5h window from the error stamp: {reset}"
    );
    // Real work at the tail is never a hold.
    let work = format!(
        r#"{{"timestamp":"{ts}","type":"assistant","message":{{"content":[{{"type":"text","text":"building the gate"}}]}}}}"#,
        ts = crate::provider_cap::epoch_to_rfc3339(now - 30),
    );
    std::fs::write(&path, work).unwrap();
    assert_eq!(quota_reset_ahead(Some(&path), false, now, || None), None);
}

#[test]
fn a_naive_vendor_reset_stamp_resolves_in_the_vendor_zone() {
    // A z.ai 1308 names its reset on the vendor's UTC+8 clock with no offset.
    let now = chrono::DateTime::parse_from_rfc3339("2026-09-15T09:00:00Z")
        .unwrap()
        .timestamp();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let row = format!(
        concat!(
            r#"{{"timestamp":"{ts}","type":"assistant","isApiErrorMessage":true,"#,
            r#""message":{{"content":[{{"type":"text","text":"API Error: 429 usage limit reset at 2026-09-15 18:41:02]"}}]}}}}"#,
            "\n"
        ),
        ts = crate::provider_cap::epoch_to_rfc3339(now - 30),
    );
    std::fs::write(&path, row).unwrap();
    let named = chrono::DateTime::parse_from_rfc3339("2026-09-15T10:41:02Z")
        .unwrap()
        .timestamp();
    assert_eq!(
        quota_reset_ahead(Some(&path), false, now, || Some("Asia/Shanghai".into())),
        Some(named),
        "the zone puts the named reset at 10:41:02Z"
    );
    assert_eq!(
        quota_reset_ahead(Some(&path), false, now, || None),
        Some(now - 30 + QUOTA_UNKNOWN_RESET_HOLD_S),
        "no zone falls back to one window from the error"
    );
}

#[test]
fn the_hold_folds_the_ladder_and_reports_each_transition() {
    let now = 1_000_000i64;
    let mut armed = None;
    let reading = |reset: i64| Some(reset);
    let (decision, event) = hold(Action::Nudge(1), &mut armed, reading(now + 3600), now);
    assert_eq!(
        decision,
        Action::Wait,
        "the nudge holds under a future reset"
    );
    assert_eq!(event, Some(true), "arming emits once");
    let (decision, event) = hold(Action::Nudge(1), &mut armed, reading(now + 3600), now);
    assert_eq!(decision, Action::Wait);
    assert_eq!(event, None, "an unchanged hold is silent");
    let (decision, event) = hold(Action::Nudge(1), &mut armed, None, now);
    assert_eq!(decision, Action::Nudge(1), "the nudge fires once unblocked");
    assert_eq!(event, Some(false), "clearing emits once");
    assert_eq!(armed, None);
    let (decision, _) = hold(Action::Stop("done"), &mut armed, reading(now + 3600), now);
    assert_eq!(
        decision,
        Action::Stop("done"),
        "a closed-node stop passes through"
    );
}

#[test]
fn ladder_requires_reads_resets_on_items_and_recovers_unfinished_death() {
    let mut e = Episode {
        activity: 100,
        ..Default::default()
    };
    let mut t = Tail {
        activity: 100,
        ..Default::default()
    };
    assert_eq!(action(&mut e, &t, 1000, true, false), Action::Nudge(1));
    e.pending = Some(("marker".into(), 1000, 1));
    t.touched = 950;
    assert_eq!(
        action(&mut e, &t, 1001, true, false),
        Action::Wait,
        "an unread nudge never recovers a worker still writing its transcript"
    );
    t.touched = 0;
    assert_eq!(action(&mut e, &t, 1001, true, false), Action::Recover);
    assert_eq!(action(&mut e, &t, 1600, true, false), Action::Recover);
    t.read = true;
    assert_eq!(action(&mut e, &t, 1900, true, false), Action::Nudge(2));
    e.pending = Some(("second".into(), 1900, 2));
    assert_eq!(action(&mut e, &t, 2800, true, false), Action::Help);
    e.pending = Some(("unread".into(), 2700, 2));
    t.read = false;
    assert_eq!(action(&mut e, &t, 2801, false, true), Action::Recover);
    e.pending = None;
    t.activity = 2800;
    assert_eq!(action(&mut e, &t, 2801, true, false), Action::Wait);
    assert_eq!(e.read_stage, 0);
    assert_eq!(
        action(&mut e, &t, 2801, false, true),
        Action::Wait,
        "fresh transcript work outranks a gone pid"
    );
    assert_eq!(
        action(&mut e, &t, 4000, true, true),
        Action::Nudge(1),
        "a live own claim outranks a gone pid: the quiet ladder runs, not recovery"
    );
    assert_eq!(action(&mut e, &t, 4000, false, true), Action::Recover);
    t.touched = 3900;
    e.recovered = false;
    assert_eq!(
        action(&mut e, &t, 4000, false, true),
        Action::Wait,
        "a transcript file write mid tool call is progress"
    );
    assert_eq!(action(&mut e, &t, 5000, false, false), Action::Wait);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollout.jsonl");
    std::fs::write(&path, concat!(
            "{\"timestamp\":\"2026-01-01T00:00:00Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"reasoning\"}}\n",
            "{\"timestamp\":\"2026-01-01T00:15:00Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n",
            "{\"timestamp\":\"2026-01-01T00:15:01Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"text\":\"marker\"}}\n",
            "{\"timestamp\":\"2026-01-01T00:15:02Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\",\"error\":{\"message\":\"routing timeout\"}}}\n",
            "{\"timestamp\":\"2026-01-01T00:15:03Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"text\":\"retry started\"}}\n"
        )).unwrap();
    let evidence = tail(&path, Some("marker")).unwrap();
    assert_eq!(evidence.activity, 1767226503);
    assert!(
        !evidence.failed,
        "new transcript work clears stale failure state"
    );
    assert!(
        evidence.read,
        "receipt bytes in the recipient transcript confirm the nudge"
    );

    std::fs::write(
            &path,
            "{\"timestamp\":\"2026-01-01T00:15:00Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n",
        )
        .unwrap();
    assert_eq!(tail(&path, None).unwrap().activity, 1767226500);
    // An open tool call inside its own timeout holds the ladder: the
    // worker is inside a foreground wait. Past the timeout it reads quiet.
    let opened = chrono::DateTime::parse_from_rfc3339("2026-11-25T10:00:00Z")
        .unwrap()
        .timestamp();
    let open_dir = tempfile::tempdir().unwrap();
    let open_path = open_dir.path().join("session.jsonl");
    std::fs::write(&open_path, r#"{"type":"assistant","timestamp":"2026-11-25T10:00:00Z","message":{"content":[{"type":"tool_use","id":"toolu_open","name":"Bash","input":{"command":"rest-loop","timeout":600000}}]}}"#).unwrap();
    let open = tail(&open_path, None).unwrap();
    assert!(
        open.call_open(opened + 60),
        "an open call inside its timeout is not quiet"
    );
    assert!(
        open.call_open(opened + 599),
        "the call still holds before its bound"
    );
    assert!(
        !open.call_open(opened + 601),
        "the same call past its timeout reads quiet"
    );
    // A closed call (a tool_result row) never holds the ladder.
    std::fs::write(&open_path, concat!(
            r#"{"type":"assistant","timestamp":"2026-11-25T10:00:00Z","message":{"content":[{"type":"tool_use","id":"toolu_done","name":"Bash","input":{"command":"ls","timeout":600000}}]}}"#, "
",
            r#"{"type":"user","timestamp":"2026-11-25T10:00:05Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_done","content":"ok"}]}}"#
        )).unwrap();
    assert!(
        !tail(&open_path, None).unwrap().call_open(opened + 60),
        "a call with a result is not open"
    );
    // Codex: a function_call with no output is open until its timeout_ms.
    std::fs::write(&open_path, r#"{"type":"response_item","timestamp":"2026-11-25T10:00:00Z","payload":{"type":"function_call","name":"shell","call_id":"call_open","arguments":"{\"command\":[\"sleep\",\"900\"],\"timeout_ms\":1200000}"}}"#).unwrap();
    let codex = tail(&open_path, None).unwrap();
    assert!(
        codex.call_open(opened + 900),
        "a codex call inside its timeout is not quiet"
    );
    assert!(
        !codex.call_open(opened + 1201),
        "past its timeout it reads quiet"
    );
}

#[test]
fn a_read_confirmed_nudge_keeps_its_credit_through_the_delivery_rows_it_wrote() {
    let mut e = Episode {
        activity: 100,
        ..Default::default()
    };
    let mut t = Tail {
        activity: 100,
        ..Default::default()
    };
    assert_eq!(action(&mut e, &t, 1000, true, false), Action::Nudge(1));
    e.pending = Some(("marker".into(), 1000, 1));
    // The accepted nudge turn writes harness rows beside the marker line,
    // so the tail's activity advances past the episode's on the read pass.
    t.activity = 1050;
    t.read = true;
    assert_eq!(
        action(&mut e, &t, 1060, true, false),
        Action::Wait,
        "a read-confirmed nudge resolves its pending and waits out the window"
    );
    assert_eq!(
        e.read_stage, 1,
        "the read credit survives the delivery's own activity advance"
    );
    assert_eq!(e.pending, None);
    assert_eq!(
        action(&mut e, &t, 2850, true, false),
        Action::Nudge(2),
        "the next nudge is stage 2, not a stage-1 repeat"
    );
    // Real output after the read still opens a fresh episode.
    t.activity = 2900;
    assert_eq!(action(&mut e, &t, 2901, true, false), Action::Wait);
    assert_eq!(
        e.read_stage, 0,
        "real work after the read resets the ladder"
    );
}

#[test]
fn replay_a_finished_session_with_no_pid_is_recovered_once() {
    // The measured shape: a finished job session whose recovery turn says it
    // is done and advances the transcript once, after the read is confirmed.
    let mut e = Episode {
        activity: 100,
        ..Default::default()
    };
    let mut t = Tail {
        activity: 100,
        ..Default::default()
    };
    let mut recoveries = 0;
    for pass in 0..3 {
        let idle = e.activity + 1000;
        if action(&mut e, &t, idle, false, true) == Action::Recover {
            recoveries += 1;
            e.recovered = true;
            e.pending = Some((format!("resume-{pass}"), idle, 3));
        }
        t.activity = idle + 30;
        t.read = true;
        action(&mut e, &t, idle + 60, false, true);
        t.read = false;
        t.activity = idle + 90;
        action(&mut e, &t, idle + 120, false, true);
    }
    assert_eq!(recoveries, 1);
    // Work after a quiet gap is a new episode, and its death recovers again.
    let later = t.activity + 5000;
    t.activity = later;
    action(&mut e, &t, later + 1, false, true);
    assert_eq!(
        action(&mut e, &t, later + 1000, false, true),
        Action::Recover
    );
}

#[test]
fn a_help_handoff_that_cannot_resolve_its_owner_errors_once_and_holds() {
    dead_worker_handoff(None);
}

#[test]
fn a_dead_headless_worker_with_an_explicit_node_still_reaches_recovery() {
    dead_worker_handoff(Some("headless"));
}

fn dead_worker_handoff(substrate: Option<&str>) {
    let base = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(base.path().join("agents"));
    home.ensure_root().unwrap();
    let sid = "9f1c2a44-7c18-4b5e-9a24-3d0e8f6b1c77";
    let mut entry = RegistryEntry::default();
    entry.name = "t-quiet-help-once".into();
    entry.substrate = substrate.map(str::to_string);
    entry.harness = Some("claude".into());
    entry.short_id = "9f1c2a44".into();
    entry.harness_session_id = Some(sid.into());
    entry.status = crate::AgentStatus::Exited;
    entry.node = Some("x-quiet-help-once".into());
    // The recorded worktree is gone, so restore and salvage refuse before
    // any spawn and the handoff refuses at owner resolution: the pass can
    // reach the help mail through no real subprocess.
    entry.cwd = base
        .path()
        .join("worktree-gone")
        .to_string_lossy()
        .into_owned();
    let mut registry = crate::state::Registry::default();
    registry.entries.push(entry);
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let graph = crate::gc_sweep::graph_path(&home);
    crate::graph_store::locked_mutate(
        &graph,
        crate::graph_store::MutateInput {
            entries: vec![json!({
                "id": "x-quiet-help-once",
                "status": "in_progress",
                "priority": "p2",
                "created_at": "2026-12-01T19:00:00+00:00",
            })],
            canonical_path: None,
            base_version: crate::graph_store::base_version(&graph).unwrap(),
            plan_rungs: None,
        },
        crate::graph_store::DEFAULT_LOCK_TIMEOUT,
    )
    .unwrap();
    // A gone transcript reads Tail::default(), whose zero activity would
    // hold the ladder at its activity-0 guard forever; seed the episode
    // with a past activity so the dead branch reaches Recover.
    let quiet_dir = home.root().join("quiet-recovery");
    std::fs::create_dir_all(&quiet_dir).unwrap();
    let seeded = Episode {
        activity: 86400,
        ..Default::default()
    };
    std::fs::write(
        quiet_dir.join(format!("{sid}.json")),
        serde_json::to_vec(&seeded).unwrap(),
    )
    .unwrap();
    VENDOR_LISTING.with(|slot| {
        *slot.borrow_mut() = Some(crate::claude_roster::ClaudeAgentsSnapshot::known(vec![]))
    });
    for _ in 0..3 {
        run(
            &home,
            &crate::state::load_registry(&home.registry_json()).unwrap(),
            &super::super::settle_rows::read(
                &crate::gc_sweep::graph_path(&home),
                &crate::state::load_registry(&home.registry_json()).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
    }
    VENDOR_LISTING.with(|slot| *slot.borrow_mut() = None);
    // The emitter commits rows into the events store beside the journal
    // (events.db), never a bare events.jsonl; read the store's text.
    let events = crate::event_store::journal_text(&home.events_jsonl(), &[]);
    assert!(
        events.contains("quiet_worker_recovery"),
        "the pass reached the recover arm: {events}"
    );
    assert_eq!(
        events.matches("quiet_worker_error").count(),
        1,
        "the failed handoff errors once, then the persisted escalation holds: {events}"
    );
    let bytes = std::fs::read(
        home.root()
            .join("quiet-recovery")
            .join(format!("{sid}.json")),
    )
    .unwrap();
    let episode: Episode = serde_json::from_slice(&bytes).unwrap();
    assert!(
        episode.escalated,
        "the escalation intent persists with the state save, not after the handoff"
    );
    assert!(episode.recovered, "the recover pass ran before the help");
}

#[test]
fn closed_node_stops_an_idle_worker_instead_of_resuming_it() {
    let superseded = json!({"id": "x-1", "status": "in_progress", "superseded_by": "x-2"});
    assert_eq!(closed(&superseded), Some("superseded"));
    assert_eq!(
        on_closed(Action::Recover, closed(&superseded)),
        Action::Stop("superseded")
    );
    assert_eq!(
        on_closed(Action::Nudge(1), closed(&json!({"status": "done"}))),
        Action::Stop("done")
    );
    assert_eq!(
        on_closed(Action::Wait, Some("merged")),
        Action::Wait,
        "a worker still writing on a merged node finishes its ritual"
    );
    let open = json!({"status": "in_progress", "superseded_by": null});
    assert_eq!(on_closed(Action::Recover, closed(&open)), Action::Recover);
}

#[test]
fn a_stopped_row_records_its_skip_only_on_a_delivered_node() {
    for why in ["done", "superseded", "merged"] {
        let reason = stopped_skip_reason(Some(why)).expect("delivered nodes record a skip");
        assert!(
            reason.contains(why) && reason.contains("never revived"),
            "{reason}"
        );
    }
    assert!(
        stopped_skip_reason(None).is_none(),
        "an open node's stopped worker keeps the silent grace skip"
    );
}

#[test]
fn the_vendor_stopped_word_stands_in_for_a_missing_stop_record() {
    let claude_row = |short_id: Option<&str>, sid: Option<&str>| {
        let mut entry = RegistryEntry::default();
        entry.name = "t-vendor-stop-opus".into();
        entry.harness = Some("claude".into());
        entry.short_id = short_id.unwrap_or_default().into();
        entry.harness_session_id = sid.map(str::to_string);
        entry
    };
    let listing_with = |state: Option<&str>| {
        crate::claude_roster::ClaudeAgentsSnapshot::known(vec![
            crate::claude_roster::ClaudeAgentRow::new("2645b710", state),
        ])
    };
    // The 2026-11-11 specimen ids: the lead stopped the workers at the
    // claude CLI, so no agent_stopped row exists; the listing carries
    // the stop instead.
    let mut stopped = Some(listing_with(Some("stopped")));
    assert!(vendor_stopped(
        &claude_row(Some("2645b710"), None),
        &mut stopped
    ));
    let mut prefixed = Some(listing_with(Some("stopped")));
    assert!(
        vendor_stopped(
            &claude_row(None, Some("2645b710-862f-463a-9959-fe3c21690ffc")),
            &mut prefixed
        ),
        "the session-id prefix answers when the row carries no short id"
    );
    // Every other word is a word the worker reached on its own, and an
    // unreadable or absent listing is unknown: none of them holds the
    // seat.
    for state in ["done", "failed", "working"] {
        let mut listing = Some(listing_with(Some(state)));
        assert!(
            !vendor_stopped(&claude_row(Some("2645b710"), None), &mut listing),
            "{state}"
        );
    }
    let mut absent = Some(listing_with(None));
    assert!(!vendor_stopped(
        &claude_row(Some("2645b710"), None),
        &mut absent
    ));
    let mut unreadable = Some(crate::claude_roster::ClaudeAgentsSnapshot::unknown("boom"));
    assert!(!vendor_stopped(
        &claude_row(Some("2645b710"), None),
        &mut unreadable
    ));
    // A codex row has no claude listing to consult.
    let mut codex = RegistryEntry::default();
    codex.name = "t-x-glm".into();
    codex.harness = Some("codex".into());
    codex.short_id = "2645b710".into();
    let mut fresh = None;
    assert!(!vendor_stopped(&codex, &mut fresh));
}

#[test]
fn a_worker_a_lead_stopped_stays_stopped_when_quiet_recovery_runs() {
    let base = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(base.path().join("agents"));
    home.ensure_root().unwrap();
    let sid = "2645b710-862f-463a-9959-fe3c21690ffc";
    let mut entry = RegistryEntry::default();
    entry.name = "t-vendor-stop-opus".into();
    entry.harness = Some("claude".into());
    entry.short_id = "2645b710".into();
    entry.harness_session_id = Some(sid.into());
    entry.status = crate::AgentStatus::Exited;
    entry.node = Some("x-quiet-stop-guard".into());
    // The recorded worktree is gone, so even a gate regression cannot
    // reach a real subprocess: restore refuses before any spawn, and
    // the handoff refuses at owner resolution.
    entry.cwd = base
        .path()
        .join("worktree-gone")
        .to_string_lossy()
        .into_owned();
    let mut registry = crate::state::Registry::default();
    registry.entries.push(entry);
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let graph = crate::gc_sweep::graph_path(&home);
    crate::graph_store::locked_mutate(
        &graph,
        crate::graph_store::MutateInput {
            entries: vec![json!({
                "id": "x-quiet-stop-guard",
                "status": "in_progress",
                "priority": "p2",
                "created_at": "2026-11-10T19:00:00+00:00",
            }), json!({"id": "x-unrelated-quiet", "status": "in_progress", "priority": "p2", "created_at": "2026-11-10T19:00:00+00:00"})],
            canonical_path: None,
            base_version: crate::graph_store::base_version(&graph).unwrap(),
            plan_rungs: None,
        },
        crate::graph_store::DEFAULT_LOCK_TIMEOUT,
    )
    .unwrap();
    let selected = super::super::settle_rows::read(&graph, &registry).unwrap();
    assert_eq!(selected.len(), 1);
    #[derive(serde::Deserialize)]
    struct SelectedNode {
        id: String,
    }
    let selected: Vec<SelectedNode> =
        serde_json::from_value(serde_json::to_value(selected).unwrap()).unwrap();
    assert_eq!(
        selected.first().map(|row| row.id.as_str()),
        Some("x-quiet-stop-guard")
    );
    VENDOR_LISTING.with(|slot| {
        *slot.borrow_mut() = Some(crate::claude_roster::ClaudeAgentsSnapshot::known(vec![
            crate::claude_roster::ClaudeAgentRow::new("2645b710", Some("stopped")),
        ]))
    });
    let result = run(
        &home,
        &crate::state::load_registry(&home.registry_json()).unwrap(),
        &super::super::settle_rows::read(
            &crate::gc_sweep::graph_path(&home),
            &crate::state::load_registry(&home.registry_json()).unwrap(),
        )
        .unwrap(),
    );
    VENDOR_LISTING.with(|slot| *slot.borrow_mut() = None);
    result.unwrap();
    let episode = home
        .root()
        .join("quiet-recovery")
        .join(format!("{sid}.json"));
    assert!(
        !episode.exists(),
        "the stopped worker left no recovery episode: {}",
        episode.display()
    );
    // The emitter commits rows into the events store beside the journal
    // (events.db), never a bare events.jsonl; read the store's text.
    let events = crate::event_store::journal_text(&home.events_jsonl(), &[]);
    assert!(
        !events.contains("quiet_worker_recovery") && !events.contains("quiet_worker_nudge"),
        "quiet recovery acted on a stopped worker: {events}"
    );
}

#[test]
fn the_newest_live_ruling_parks_and_lifts_a_node_s_seat() {
    let ruling = |ts: &str, id: &str, text: &str| {
        json!({
            "_event_type": "operator_decision",
            "decision_id": id,
            "subject": "n-1",
            "ts": ts,
            "decision": text,
        })
    };
    let parked = vec![ruling(
        "2026-10-18T23:37:22Z",
        "d-1",
        "Park n-1 under the CI lane hold. Stop the worker.",
    )];
    assert!(parked_by_newest_ruling(&parked, "n-1"));
    assert!(
        !parked_by_newest_ruling(&parked, "n-2"),
        "another node's park ruling holds nothing here"
    );
    let mut lifted = parked.clone();
    lifted.push(ruling(
        "2026-10-19T01:00:00Z",
        "d-2",
        "Resume n-1: the lane hold lifted.",
    ));
    assert!(
        !parked_by_newest_ruling(&lifted, "n-1"),
        "the newest ruling governs, so a later resume lifts the park"
    );
    let lowercased = vec![ruling(
        "2026-10-18T23:37:22Z",
        "d-1",
        "park n-1 until the operator answers",
    )];
    assert!(parked_by_newest_ruling(&lowercased, "n-1"));
    assert!(!parked_by_newest_ruling(&[], "n-1"));
}

#[test]
fn a_display_number_subject_parks_when_it_resolves_to_the_node() {
    // D3928's shape: the decide door stored the board number, not the id,
    // so an exact-string match never saw the park.
    let ruling = |ts: &str, id: &str, subject: &str, text: &str| {
        json!({
            "_event_type": "operator_decision",
            "decision_id": id,
            "subject": subject,
            "ts": ts,
            "decision": text,
        })
    };
    let parked = vec![ruling(
        "2026-10-18T23:37:22Z",
        "d-1",
        "x-7123",
        "Park x-c6f3 under the merge hold. Stop the worker.",
    )];
    let resolves = |token: &str| (token == "x-7123").then(|| "x-c6f3".to_string());
    assert!(
        parked_by_newest_ruling_text_with(&parked, "x-c6f3", &resolves).is_some(),
        "a park stored under the display number holds the node's seat"
    );
    assert!(
        !parked_by_newest_ruling_text_with(&parked, "x-c6f3", &|_: &str| None::<String>).is_some(),
        "with resolution inert the number row parks nothing: the fix is the resolver, not a wider match"
    );
}

#[test]
fn a_newer_exact_subject_decision_lifts_a_park_stored_under_a_display_number() {
    let ruling = |ts: &str, id: &str, subject: &str, text: &str| {
        json!({
            "_event_type": "operator_decision",
            "decision_id": id,
            "subject": subject,
            "ts": ts,
            "decision": text,
        })
    };
    let lifted = vec![
        ruling(
            "2026-10-18T23:37:22Z",
            "d-1",
            "x-7123",
            "Park x-c6f3 under the merge hold.",
        ),
        ruling(
            "2026-10-19T01:00:00Z",
            "d-2",
            "x-c6f3",
            "Resume x-c6f3: the hold lifted.",
        ),
    ];
    let resolves = |token: &str| (token == "x-7123").then(|| "x-c6f3".to_string());
    assert!(
        !parked_by_newest_ruling_text_with(&lifted, "x-c6f3", &resolves).is_some(),
        "the newest ruling governs across both subject forms, so the newer resume lifts the park"
    );
}

#[test]
fn a_worker_aged_past_the_quiet_window_is_never_resumed_through_the_gates() {
    // The ladder alone resumes: dead, aged past the quiet window, no
    // fresh transcript work.
    let mut episode = Episode {
        activity: 100,
        ..Default::default()
    };
    let tail = Tail {
        activity: 100,
        ..Default::default()
    };
    assert_eq!(
        action(&mut episode, &tail, 4000, false, true),
        Action::Recover,
        "the ladder alone resumes a dead worker aged past the quiet window"
    );
    // Each gate outranks that ladder verdict. The lead's stop holds its
    // own worker, stamped per session, so a respawn keeps its own
    // recovery. A live park ruling holds the node's seat for whichever
    // worker sits in it.
    let sid = "11111111-1111-1111-1111-111111111111";
    let stopped: std::collections::HashSet<_> = [sid.to_string()].into_iter().collect();
    assert!(stopped.contains(sid));
    assert!(
        !stopped.contains("22222222-2222-2222-2222-222222222222"),
        "the stop evidence is stamped per session"
    );
    let park = json!({
        "_event_type": "operator_decision",
        "decision_id": "d-1",
        "subject": "n-1",
        "ts": "2026-10-18T23:37:22Z",
        "decision": "Park n-1 under the CI lane hold.",
    });
    assert!(parked_by_newest_ruling(&[park], "n-1"));
}

#[test]
fn a_fleet_stop_holds_the_whole_arm_and_an_absent_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path().to_path_buf());
    let path = crate::fleet_incident::fleet_stop_path(&home);
    assert!(
        !crate::fleet_incident::read_at(&path).holds("spawns"),
        "an absent incident file reads clear: the arm runs"
    );
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "not json").unwrap();
    assert!(
        crate::fleet_incident::read_at(&path).holds("spawns"),
        "an unreadable breaker holds, the way every admission door reads it"
    );
}

#[test]
fn salvage_preserves_untracked_work_and_the_original_branch_and_index() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let cwd = dir.to_str().unwrap();
    assert_eq!(command(&["git", "init", "-q"], cwd).0, 0);
    assert_eq!(
        command(&["git", "config", "user.name", "Fixture"], cwd).0,
        0
    );
    assert_eq!(
        command(
            &["git", "config", "user.email", "fixture@example.test"],
            cwd
        )
        .0,
        0
    );
    std::fs::write(dir.join("tracked"), "base").unwrap();
    assert_eq!(command(&["git", "add", "tracked"], cwd).0, 0);
    assert_eq!(command(&["git", "commit", "-qm", "base"], cwd).0, 0);

    // A linked worktree off the canonical repo above: this is the
    // worker's own tree, AC7-HP's "transcript names its node worktree".
    let worker_dir = dir.join("worker-wt");
    assert_eq!(
        command(
            &[
                "git",
                "worktree",
                "add",
                "-q",
                "-b",
                "feature/x",
                worker_dir.to_str().unwrap(),
            ],
            cwd,
        )
        .0,
        0
    );
    let worker = worker_dir.to_str().unwrap();
    let head = command(&["git", "rev-parse", "HEAD"], worker).1;
    std::fs::write(worker_dir.join("tracked"), "staged").unwrap();
    assert_eq!(command(&["git", "add", "tracked"], worker).0, 0);
    std::fs::write(worker_dir.join("tracked"), "working").unwrap();
    std::fs::write(worker_dir.join(" new file"), "untracked").unwrap();

    let sid = "00000000-0000-4000-8000-000000000001";
    let home_root = tempfile::tempdir().unwrap();
    let claude_home = crate::claude_ask::ClaudeHome::at(home_root.path());
    let transcript_dir = claude_home
        .projects_dir()
        .join(crate::claude_ask::claude_cwd_slug(&worker_dir));
    std::fs::create_dir_all(&transcript_dir).unwrap();
    std::fs::write(transcript_dir.join(format!("{sid}.jsonl")), "[]").unwrap();

    // The registry's recorded cwd is still the canonical repo; the
    // transcript resolves salvage to the worker's own linked worktree.
    let entry = RegistryEntry {
        cwd: cwd.into(),
        ..Default::default()
    };
    let receipt = salvage(&entry, sid, 1, &claude_home).unwrap();
    let branch = format!("refs/heads/recovery/{sid}-1");
    assert!(receipt.contains(&branch));
    assert_eq!(
        command(&["git", "show", &format!("{branch}:tracked")], worker).1,
        "working"
    );
    assert_eq!(
        command(&["git", "show", &format!("{branch}: new file")], worker).1,
        "untracked"
    );
    assert_eq!(command(&["git", "show", ":tracked"], worker).1, "staged");
    assert_eq!(command(&["git", "rev-parse", "HEAD"], worker).1, head);
    assert_eq!(
        std::fs::read_to_string(worker_dir.join("tracked")).unwrap(),
        "working"
    );

    // AC7-EDGE: a second row whose recorded cwd resolves to nothing but
    // itself (no transcript, no linked worktree it owns) must skip -
    // never mint a recovery ref from the canonical repo's own files.
    let canonical_only = RegistryEntry {
        cwd: cwd.into(),
        ..Default::default()
    };
    let other_sid = "00000000-0000-4000-8000-000000000002";
    let err = salvage(&canonical_only, other_sid, 1, &claude_home).unwrap_err();
    assert!(
        err.contains("salvage skipped") && err.contains("the main worktree"),
        "{err}"
    );
}

#[test]
fn watch_shield_covers_the_bound_and_one_quiet_interval_past_it() {
    let watch = crate::watch_expiry::Watch {
        event_id: "e1".into(),
        seq: 1,
        session_id: "sess-a".into(),
        pr: Some(258),
        node: "x-1".into(),
        blocker: "ci".into(),
        task_id: None,
        reason: None,
        run_id: String::new(),
        harness: String::new(),
        cwd: String::new(),
        expires_at_ms: 1_000_000,
        ts_ms: 100_000,
    };
    assert!(watch_shielded(&watch, &[], watch.expires_at_ms - 1));
    assert!(watch_shielded(&watch, &[], watch.expires_at_ms));
    assert!(watch_shielded(
        &watch,
        &[],
        watch.expires_at_ms + WATCH_LINGER_MS - 1
    ));
    assert!(!watch_shielded(
        &watch,
        &[],
        watch.expires_at_ms + WATCH_LINGER_MS
    ));

    // The shield keys on the declared `<watching>` row, never on the
    // runner: a `fno do pr wait` watch and a background REST loop that
    // the worker declares write the same row, so both must shield.
    let now = 1_000_000;
    for runner_task in [None, Some("bash-rest-loop")] {
        let mut data = serde_json::json!({
            "harness": "claude",
            "pr": 149,
            "blocker": "ci",
            "reason": "ci",
            "node": "x-aaaa",
            "expires_at_ms": now + 15 * 60_000,
        });
        if let (Some(task), Some(obj)) = (runner_task, data.as_object_mut()) {
            obj.insert("task_id".into(), serde_json::json!(task));
        }
        let evidence = vec![crate::watch_expiry::Evidence {
            event_id: "e1".into(),
            seq: 1,
            ts_ms: now - 60_000,
            kind: crate::watch_expiry::WATCH_IDLE.into(),
            session_id: Some("sess-a".into()),
            data,
        }];
        let watches = crate::codex_watch::settle_watches(&evidence);
        let [registered] = watches.as_slice() else {
            panic!("a declared watch registers for {runner_task:?}");
        };
        assert!(
            watch_shielded(&registered.watch, &evidence, now + 60_000),
            "a live declared watch must shield the seat for {runner_task:?}"
        );
    }
}

#[test]
fn the_expiry_wake_does_not_unshield_a_parked_session() {
    // The incident: a session parks on ci, the bound fires, the daemon
    // emits its wake row (which ends is_current_watch), and the worker's
    // next transcript write is still minutes out. The shield must hold
    // through the wake and one quiet interval past the bound.
    let evidence = vec![
        crate::watch_expiry::Evidence {
            event_id: "e1".into(),
            seq: 1,
            ts_ms: 100_000,
            kind: crate::watch_expiry::WATCH_IDLE.into(),
            session_id: Some("sess-a".into()),
            data: serde_json::json!({
                "harness": "claude",
                "expires_at_ms": 1_000_000,
                "blocker": "ci",
                "node": "x-1",
            }),
        },
        crate::watch_expiry::Evidence {
            event_id: "e2".into(),
            seq: 2,
            ts_ms: 1_000_050,
            kind: crate::watch_expiry::WAKE_EVENT.into(),
            session_id: Some("sess-a".into()),
            data: serde_json::json!({"watch_event_id": "e1"}),
        },
    ];
    let watch = &crate::codex_watch::settle_watches(&evidence)[0].watch;
    assert!(
        crate::watch_expiry::is_current_watch(watch, &evidence),
        "the wake row is not superseding evidence, so the watch stays current"
    );
    assert!(watch_shielded(watch, &evidence, 1_000_050));
    assert!(watch_shielded(
        watch,
        &evidence,
        watch.expires_at_ms + WATCH_LINGER_MS - 1
    ));
    assert!(!watch_shielded(
        watch,
        &evidence,
        watch.expires_at_ms + WATCH_LINGER_MS
    ));
}

#[test]
fn a_superseded_watch_never_shields_the_seat() {
    // A watch a later idle row superseded (the worker re-armed or moved
    // on) releases the seat at once, however far its own bound still
    // sits in the future.
    let evidence = vec![crate::watch_expiry::Evidence {
        event_id: "e2".into(),
        seq: 2,
        ts_ms: 200_000,
        kind: crate::watch_expiry::WATCH_IDLE.into(),
        session_id: Some("sess-a".into()),
        data: serde_json::json!({
            "harness": "claude",
            "expires_at_ms": 1_100_000,
            "blocker": "ci",
            "node": "x-1",
        }),
    }];
    let superseded = crate::watch_expiry::Watch {
        event_id: "e1".into(),
        seq: 1,
        session_id: "sess-a".into(),
        pr: Some(258),
        node: "x-1".into(),
        blocker: "ci".into(),
        task_id: None,
        reason: None,
        run_id: String::new(),
        harness: String::new(),
        cwd: String::new(),
        expires_at_ms: 1_000_000,
        ts_ms: 100_000,
    };
    assert!(!crate::watch_expiry::is_current_watch(
        &superseded,
        &evidence
    ));
    assert!(!watch_shielded(&superseded, &evidence, 150_000));
}

#[test]
fn an_early_wake_lights_the_shield_from_the_wake_not_the_bound() {
    // A ci watch settled ahead of its bound: the worker got its answer
    // early, so the linger runs from the wake's own stamp, not from the
    // bound it never reached. A worker that stalls after answering is
    // read on the same cadence as any other quiet worker.
    let evidence = vec![
        crate::watch_expiry::Evidence {
            event_id: "e1".into(),
            seq: 1,
            ts_ms: 100_000,
            kind: crate::watch_expiry::WATCH_IDLE.into(),
            session_id: Some("sess-a".into()),
            data: serde_json::json!({
                "harness": "claude",
                "expires_at_ms": 1_000_000,
                "blocker": "ci",
                "node": "x-1",
            }),
        },
        crate::watch_expiry::Evidence {
            event_id: "e2".into(),
            seq: 2,
            ts_ms: 500_000,
            kind: crate::watch_expiry::WAKE_EVENT.into(),
            session_id: Some("sess-a".into()),
            data: serde_json::json!({"watch_event_id": "e1"}),
        },
    ];
    let watch = &crate::codex_watch::settle_watches(&evidence)[0].watch;
    assert!(watch_shielded(watch, &evidence, 500_000));
    assert!(watch_shielded(
        watch,
        &evidence,
        500_000 + WATCH_LINGER_MS - 1
    ));
    assert!(!watch_shielded(watch, &evidence, 500_000 + WATCH_LINGER_MS));
}

#[test]
fn only_wake_owners_other_than_the_ladder_park_the_seat() {
    assert!(route_parks_the_seat("timer"));
    assert!(route_parks_the_seat("off-session"));
    assert!(route_parks_the_seat("climbed"));
    assert!(route_parks_the_seat("question-page"));
    assert!(route_parks_the_seat("holder-self"));
    assert!(!route_parks_the_seat("ruled"));
    assert!(!route_parks_the_seat("in-session"));
    assert!(!route_parks_the_seat(""));
    assert!(
        !route_parks_the_seat("some-future-kind"),
        "an unknown route kind holds nothing"
    );
}

#[test]
fn a_newest_help_wait_park_holds_the_ladder_until_activity_or_death() {
    let park = Some((2_000, "timer".to_string()));
    assert!(
        help_parked(park.as_ref(), 1_000, false),
        "a live route newer than the last work parks the seat"
    );
    assert!(
        help_parked(park.as_ref(), 2_000, false),
        "the help emission routes in the same second its transcript line lands"
    );
    assert!(
        !help_parked(park.as_ref(), 2_001, false),
        "activity past the row is the worker back, or the owner's wake landing"
    );
    assert!(
        !help_parked(park.as_ref(), 1_000, true),
        "a dead worker never parks: recovery stays the ladder's"
    );
    let ruled = Some((2_000, "ruled".to_string()));
    assert!(
        !help_parked(ruled.as_ref(), 1_000, false),
        "a settled escalation leaves the ordinary ladder"
    );
    assert!(!help_parked(None, 0, false), "no route row, no park");
}

/// One `help_route` row as the journal carries it.
fn route_row(ts: &str, run: &str, route: &str) -> String {
    json!({"ts": ts, "type": "help_route", "run": run,
               "data": {"route": route}})
    .to_string()
}

#[test]
fn the_newest_route_row_per_session_wins_over_journal_order() {
    let lines = [
        route_row("2026-01-01T00:05:00Z", "s1", "ruled"),
        route_row("2026-01-01T00:04:00Z", "s1", "off-session"),
        route_row("2026-01-01T00:04:00Z", "s2", "timer"),
        "not json at all".to_string(),
        route_row("2026-01-01T00:06:00Z", "s3", "ruled"),
    ];
    let stamp = |iso: &str| {
        chrono::DateTime::parse_from_rfc3339(iso)
            .unwrap()
            .timestamp()
    };
    let newest = fold_newest_help_routes(lines.iter().map(String::as_str));
    let s1 = "s1".to_string();
    assert_eq!(
        newest.get(&s1).expect("s1 joins the fold"),
        &(stamp("2026-01-01T00:05:00Z"), "ruled".to_string()),
        "the newest row wins over journal order"
    );
    let s2 = "s2".to_string();
    assert_eq!(
        newest.get(&s2).expect("s2 joins the fold"),
        &(stamp("2026-01-01T00:04:00Z"), "timer".to_string())
    );
    let s3 = "s3".to_string();
    assert_eq!(
        newest.get(&s3).expect("s3 joins the fold"),
        &(stamp("2026-01-01T00:06:00Z"), "ruled".to_string())
    );
    assert_eq!(
        newest.len(),
        3,
        "an unparsable line joins nothing, a session joins once"
    );
}

/// One journal row in the terminal vocabulary, keyed the way the store
/// reads them: session, kind, reason under data.
fn terminal_row(
    ts_ms: i64,
    seq: i64,
    kind: &str,
    reason: Option<&str>,
    sid: &str,
) -> crate::watch_expiry::Evidence {
    crate::watch_expiry::Evidence {
        event_id: format!("e{ts_ms}-{seq}-{kind}"),
        seq,
        ts_ms,
        kind: kind.to_string(),
        session_id: Some(sid.to_string()),
        data: match reason {
            Some(reason) => json!({"reason": reason}),
            None => json!({}),
        },
    }
}

#[test]
fn a_newest_terminal_row_holds_the_ladder_by_its_reason() {
    let sid = "01a1ad39-0b0a-7b61-aa9c-9c64eccc2710";
    let rows = vec![
        terminal_row(1_000, 1, "loop_check", None, sid),
        terminal_row(2_000, 1, "termination", Some("DonePRGreen"), sid),
    ];
    assert_eq!(
        terminal_run(&rows, sid, None).as_deref(),
        Some("DonePRGreen"),
        "the newest terminal row names the reason the run ended"
    );
    assert_eq!(
        terminal_run(&rows, "22222222-2222-2222-2222-222222222222", None),
        None,
        "another session's terminal row holds nothing here"
    );
}

#[test]
fn a_session_without_terminal_rows_decides_on_the_ordinary_ladder() {
    let sid = "01a1ad39-0b0a-7b61-aa9c-9c64eccc2710";
    let watching = vec![terminal_row(1_000, 1, "loop_check", None, sid)];
    assert_eq!(
        terminal_run(&watching, sid, None),
        None,
        "loop_check rows alone finalize nothing"
    );
    assert_eq!(
        terminal_run(&[], sid, None),
        None,
        "empty evidence holds nothing"
    );
    let mut episode = Episode {
        activity: 100,
        ..Default::default()
    };
    let tail = Tail {
        activity: 100,
        ..Default::default()
    };
    let (decision, skip_reason) = stand_down(
        action(&mut episode, &tail, 4000, true, false),
        terminal_run(&watching, sid, None).as_deref(),
        &mut episode.terminal_skip,
    );
    assert_eq!(
        decision,
        Action::Nudge(1),
        "the admit arm: an un-finalized quiet worker is still nudged"
    );
    assert_eq!(skip_reason, None, "no skip fires without a terminal row");
}

#[test]
fn a_newer_loop_check_row_revives_a_finalized_session() {
    let sid = "01a1ad39-0b0a-7b61-aa9c-9c64eccc2710";
    let rows = vec![
        terminal_row(1_000, 1, "termination", Some("DonePRGreen"), sid),
        terminal_row(3_000, 1, "loop_check", None, sid),
    ];
    assert_eq!(
        terminal_run(&rows, sid, None),
        None,
        "a loop_check row newer than the termination row means the session is running again"
    );
    // A park on a person is no finish: a turn after it, then a dead host with
    // no stop row, must recover. A finished run's later turn lifts nothing.
    for (reason, worked_ms, holds) in [
        ("DoneAwaitingRuling", None, true),
        ("DoneAwaitingRuling", Some(1_000), true),
        ("DoneAwaitingRuling", Some(1_001), false),
        ("DonePRGreen", Some(1_001), true),
    ] {
        let rows = [terminal_row(1_000, 1, "termination", Some(reason), sid)];
        assert_eq!(
            terminal_run(&rows, sid, worked_ms).is_some(),
            holds,
            "{reason} {worked_ms:?}"
        );
    }
}

#[test]
fn mission_complete_finalizes_by_kind_when_no_reason_is_carried() {
    let sid = "01a1ad39-0b0a-7b61-aa9c-9c64eccc2710";
    let rows = vec![terminal_row(5_000, 1, "mission_complete", None, sid)];
    assert_eq!(
        terminal_run(&rows, sid, None).as_deref(),
        Some("mission_complete"),
        "a reason-less terminal row falls back to its kind"
    );
}

#[test]
fn the_terminal_hold_emits_once_per_reason_and_stops_pass_through() {
    let mut skip = None;
    // Pass one: the finished run's stage-1 nudge becomes a skip, emitted once.
    let (decision, emit_now) = stand_down(Action::Nudge(1), Some("DonePRGreen"), &mut skip);
    assert_eq!(decision, Action::Wait, "the nudge holds on a finished run");
    assert_eq!(
        emit_now.as_deref(),
        Some("DonePRGreen"),
        "the first pass names the reason to emit"
    );
    // Pass two over the same verdict is silent.
    let (decision, emit_now) = stand_down(Action::Recover, Some("DonePRGreen"), &mut skip);
    assert_eq!(decision, Action::Wait, "the resume holds too");
    assert_eq!(
        emit_now, None,
        "an unchanged hold emits nothing on later passes"
    );
    // A revival clears the persisted reason and the ladder acts again.
    let (decision, emit_now) = stand_down(Action::Nudge(1), None, &mut skip);
    assert_eq!(decision, Action::Nudge(1), "a revived session climbs again");
    assert_eq!(emit_now, None);
    assert_eq!(skip, None, "the revival clears the persisted reason");
    // A second finalization under a new reason emits again.
    let (decision, emit_now) = stand_down(Action::Help, Some("NoProgress"), &mut skip);
    assert_eq!(decision, Action::Wait);
    assert_eq!(
        emit_now.as_deref(),
        Some("NoProgress"),
        "each new terminal reason emits exactly once"
    );
    // Seat hygiene passes through untouched: a closed node still stops.
    let mut stop_skip = None;
    let (decision, emit_now) =
        stand_down(Action::Stop("done"), Some("DonePRGreen"), &mut stop_skip);
    assert_eq!(
        decision,
        Action::Stop("done"),
        "freeing a finished seat is not a request against the pool"
    );
    assert_eq!(emit_now, None, "the pass-through names no skip");
    assert_eq!(
        stop_skip, None,
        "the pass-through leaves the skip state alone"
    );
}

#[test]
fn a_merge_hold_stands_quiet_recovery_down() {
    let plan_dir = tempfile::tempdir().unwrap();
    let hold =
        json!({"reason": "r", "release_when": "w", "review_on": "2099-01-01", "set_by": "lead"});
    let node = |extra: Value| {
        let mut row = json!({"id": "x-h", "status": "in_progress", "pr_number": 7});
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        row
    };
    // (settled, red) is the stored status; None is no stored status.
    let read = |row: &Value, stored: Option<(bool, bool)>, label: bool| {
        let rows = PassRows(std::slice::from_ref(row));
        let rested = true;
        let facts = |_| {
            stored.map(|(settled, red)| CachedFacts {
                head: "h".into(),
                red,
                settled,
                world: String::new(),
            })
        };
        merge_hold(row, &rows, rested, facts, |_| label)
    };
    let green = Some((true, false));
    let held = node(json!({"dispatch_hold": hold}));
    assert_eq!(
        read(&held, green, false).as_deref(),
        Some("dispatch-hold:x-h")
    );
    let open = node(json!({}));
    assert_eq!(
        read(&open, green, true).as_deref(),
        Some("pr-hold label on #7")
    );
    assert_eq!(read(&open, green, false), None, "a lifted hold reads none");
    // A failed read of any kind is no hold.
    let missing_plan = plan_dir.path().join("plan.md");
    let unreadable = node(json!({"plan_path": missing_plan.to_string_lossy()}));
    assert_eq!(read(&unreadable, green, false), None);
    assert_eq!(read(&open, None, true), None, "no stored status");
    // A hold proves nothing while the worker still has work.
    assert_eq!(read(&held, Some((true, true)), true), None, "fixable red");
    assert_eq!(read(&held, Some((false, false)), true), None, "unsettled");
    assert_eq!(read(&node(json!({"status": "done"})), green, true), None);
    assert_eq!(read(&node(json!({"pr_number": null})), green, true), None);
    // Only a turn the worker ended by itself reads as nothing left to do.
    let rested = |rows: &[&str]| {
        let path = plan_dir.path().join("transcript.jsonl");
        std::fs::write(&path, rows.join("\n")).unwrap();
        tail(&path, None).unwrap().rested()
    };
    let stamp = r#""timestamp":"2026-12-27T00:00:00Z""#;
    let ended = format!(
        r#"{{"type":"assistant",{stamp},"message":{{"stop_reason":"end_turn","content":[]}}}}"#
    );
    let cut_off = format!(r#"{{"type":"assistant",{stamp},"message":{{"content":[]}}}}"#);
    let open_call = format!(
        r#"{{"type":"assistant",{stamp},"message":{{"stop_reason":"end_turn","content":[{{"type":"tool_use","id":"t1"}}]}}}}"#
    );
    let revived = format!(r#"{{"type":"user",{stamp},"message":{{"content":[]}}}}"#);
    assert!(rested(&[&ended]), "the specimen: an ended turn");
    let trailer = format!(r#"{{"type":"system","subtype":"turn_duration",{stamp}}}"#);
    let attached = format!(r#"{{"type":"attachment",{stamp}}}"#);
    assert!(
        rested(&[&ended, &attached, &trailer]),
        "the rows a real turn leaves after its end keep it ended"
    );
    assert!(!rested(&[&cut_off]), "a turn cut off mid-way");
    assert!(!rested(&[&open_call]), "a call still open");
    assert!(!rested(&[&ended, &revived]), "work resumed after the turn");
    let done = format!(r#"{{"type":"event_msg",{stamp},"payload":{{"type":"task_complete"}}}}"#);
    let begun = format!(r#"{{"type":"event_msg",{stamp},"payload":{{"type":"task_started"}}}}"#);
    let errored = format!(
        r#"{{"type":"event_msg",{stamp},"payload":{{"type":"task_complete","error":"x"}}}}"#
    );
    assert!(rested(&[&begun, &done]), "a completed codex turn");
    assert!(!rested(&[&done, &begun]), "a codex turn begun again");
    assert!(!rested(&[&begun, &errored]), "a failed codex turn");
    // The ladder holds once per hold, then acts again once it lifts.
    let mut skip = None;
    let (decision, emit_now) = stand_down(Action::Recover, Some("dispatch-hold:x-h"), &mut skip);
    assert_eq!((decision, emit_now.is_some()), (Action::Wait, true));
    let (decision, emit_now) = stand_down(Action::Recover, Some("dispatch-hold:x-h"), &mut skip);
    assert_eq!((decision, emit_now), (Action::Wait, None));
    let (decision, _) = stand_down(Action::Recover, None, &mut skip);
    assert_eq!(decision, Action::Recover);
}

#[test]
fn a_permission_prompt_holds_the_seat_and_a_clear_listing_recovers() {
    let base = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(base.path().join("agents"));
    home.ensure_root().unwrap();
    let mut entry = RegistryEntry::default();
    entry.name = "t-prompt-quiet-opus".into();
    entry.harness = Some("claude".into());
    entry.short_id = "2645b710".into();
    entry.harness_session_id = Some("2645b710-862f-463a-9959-fe3c21690ffc".into());
    entry.node = Some("x-quiet-prompt-guard".into());
    let worker = QuietWorker {
        entry: &entry,
        sid: entry.harness_session_id.as_deref().unwrap(),
        node: "x-quiet-prompt-guard",
    };
    let row = |waits: Option<&str>| {
        let mut r = crate::claude_roster::ClaudeAgentRow::new("2645b710", Some("working"));
        r.pid = Some(42);
        r.waiting_for = waits.map(str::to_string);
        r
    };
    let listing = |waits: Option<&str>| {
        Some(crate::claude_roster::ClaudeAgentsSnapshot::known(vec![
            row(waits),
        ]))
    };
    // The emitter commits rows into the events store beside the journal
    // (events.db), never a bare events.jsonl; read the store's text.
    let skips = |home: &AgentsHome| {
        crate::event_store::journal_text(&home.events_jsonl(), &[])
            .lines()
            .filter(|line| line.contains("quiet_worker_skip") && line.contains("permission prompt"))
            .count()
    };
    // Production builds one QuietPass per pass, so each shield call here
    // re-reads the listing: the memo resets with every seam change.
    let mut pass = QuietPass::new(&home, &[]).unwrap();
    let mut episode = Episode::default();
    let tail = Tail::default();
    // The wait holds the ladder: no nudge, resume or help, one skip row.
    VENDOR_LISTING.with(|slot| *slot.borrow_mut() = listing(Some("permission prompt")));
    let held = pass
        .shield(worker, &mut episode, &tail, None, Action::Nudge(1))
        .unwrap();
    assert_eq!(held, Action::Wait, "a prompt a person owns holds the seat");
    assert_eq!(skips(&home), 1, "one quiet_worker_skip names the wait");
    let events = crate::event_store::journal_text(&home.events_jsonl(), &[]);
    assert!(
        !events.contains("quiet_worker_recovery") && !events.contains("quiet_worker_nudge"),
        "no resume or nudge against the wait: {events}"
    );
    // The same wait on the next pass is silent: the skip is persisted.
    pass.vendor_listing_memo = None;
    let held = pass
        .shield(worker, &mut episode, &tail, None, Action::Nudge(1))
        .unwrap();
    assert_eq!(held, Action::Wait);
    assert_eq!(skips(&home), 1, "an unchanged wait emits no second skip");
    // The wait ends: the same session climbs again, and the skip clears.
    VENDOR_LISTING.with(|slot| *slot.borrow_mut() = listing(None));
    pass.vendor_listing_memo = None;
    let held = pass
        .shield(worker, &mut episode, &tail, None, Action::Nudge(1))
        .unwrap();
    assert_eq!(
        held,
        Action::Nudge(1),
        "the answered prompt hands the seat back"
    );
    assert_eq!(
        episode.prompt_skip, None,
        "the revival clears the persisted reason"
    );
    // A new wait emits again.
    VENDOR_LISTING.with(|slot| *slot.borrow_mut() = listing(Some("permission prompt")));
    pass.vendor_listing_memo = None;
    let held = pass
        .shield(worker, &mut episode, &tail, None, Action::Nudge(1))
        .unwrap();
    assert_eq!(held, Action::Wait);
    assert_eq!(skips(&home), 2, "each new wait emits once");
    // A failed or partial listing holds no seat: recovery runs as before.
    VENDOR_LISTING.with(|slot| {
        *slot.borrow_mut() = Some(crate::claude_roster::ClaudeAgentsSnapshot::unknown("boom"))
    });
    pass.vendor_listing_memo = None;
    let held = pass
        .shield(worker, &mut episode, &tail, None, Action::Nudge(1))
        .unwrap();
    assert_eq!(
        held,
        Action::Nudge(1),
        "a broken listing never strands a worker"
    );
    assert_eq!(skips(&home), 2);
    VENDOR_LISTING.with(|slot| *slot.borrow_mut() = None);
}

#[test]
fn settle_rows_rejects_an_unreadable_graph() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.db");
    std::fs::write(&graph, b"invalid database").unwrap();
    let registry = crate::state::Registry::default();
    assert!(super::super::settle_rows::read(&graph, &registry).is_err());
}

#[test]
fn rows_held_at_peak_do_not_use_up_the_pass() {
    // Monday 2026-12-28T08:00:00Z, inside the shipped z.ai window.
    const PEAK: i64 = 1_798_444_800;
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = tempfile::tempdir().unwrap();
    let config = base.path().join("config.toml");
    std::fs::write(&config, "").unwrap();
    let _config = crate::claims::EnvVarGuard::set("FNO_CONFIG", &config.to_string_lossy());
    let home = AgentsHome::at(base.path().join("agents"));
    home.ensure_root().unwrap();
    let quiet_dir = home.root().join("quiet-recovery");
    std::fs::create_dir_all(&quiet_dir).unwrap();
    let sid = |n: usize| format!("9f1c2a44-7c18-4b5e-9a24-3d0e8f6b1c7{n}");
    let mut registry = crate::state::Registry::default();
    let mut nodes = Vec::new();
    // Four held rows ahead of one the peak hours do not touch.
    for n in 0..5 {
        let node = format!("x-quiet-peak-{n}");
        let mut entry = RegistryEntry::default();
        entry.name = format!("t-quiet-peak-{n}");
        entry.harness = Some("claude".into());
        entry.provider = (n < 4).then(|| "zai".to_string());
        entry.harness_session_id = Some(sid(n));
        entry.status = crate::AgentStatus::Exited;
        entry.node = Some(node.clone());
        // A gone worktree refuses the restore before any real subprocess.
        entry.cwd = base.path().join("gone").to_string_lossy().into_owned();
        registry.entries.push(entry);
        nodes.push(
            json!({"id": node, "status": "in_progress", "priority": "p2",
            "created_at": "2026-12-01T19:00:00+00:00"}),
        );
        let seeded = Episode {
            activity: 86400,
            ..Default::default()
        };
        std::fs::write(
            quiet_dir.join(format!("{}.json", sid(n))),
            serde_json::to_vec(&seeded).unwrap(),
        )
        .unwrap();
    }
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let graph = crate::gc_sweep::graph_path(&home);
    crate::graph_store::locked_mutate(
        &graph,
        crate::graph_store::MutateInput {
            entries: nodes,
            canonical_path: None,
            base_version: crate::graph_store::base_version(&graph).unwrap(),
            plan_rungs: None,
        },
        crate::graph_store::DEFAULT_LOCK_TIMEOUT,
    )
    .unwrap();
    let rows = super::super::settle_rows::read(&graph, &registry).unwrap();
    VENDOR_LISTING.with(|slot| {
        *slot.borrow_mut() = Some(crate::claude_roster::ClaudeAgentsSnapshot::known(vec![]))
    });
    let result = run_at(&home, &registry, &rows, PEAK);
    VENDOR_LISTING.with(|slot| *slot.borrow_mut() = None);
    result.unwrap();
    for n in 0..5 {
        let bytes = std::fs::read(quiet_dir.join(format!("{}.json", sid(n)))).unwrap();
        let episode: Episode = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(episode.recovered, n == 4, "row {n}");
    }
}
