use super::*;
use crate::event_store::{query_events, EventQuery};
use crate::launch_record::Launch;
use crate::paths::AgentsHome;
use crate::state::{self, Lineage, RegistryEntry};
use serde_json::{json, Value};

fn stamp(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .to_rfc3339()
}

fn no_roster() -> ClaudeAgentsSnapshot {
    ClaudeAgentsSnapshot::known(Vec::new())
}

fn live_row(name: &str, sid: &str) -> crate::claude_roster::ClaudeAgentRow {
    let mut row = crate::claude_roster::ClaudeAgentRow::new("4ac2b5b1", Some("busy"));
    row.pid = Some(33159);
    row.name = Some(name.into());
    row.session_id = Some(sid.into());
    row
}

#[test]
fn a_live_roster_session_is_a_worker_not_a_gate_stall() {
    let watch = Watch {
        name: Some("t-docs".into()),
        harness: "claude".into(),
        ..Default::default()
    };
    let live = ClaudeAgentsSnapshot::known(vec![live_row("t-docs", "sid-1")]);
    assert_eq!(roster_session(&live, &watch).as_deref(), Some("sid-1"));
    let other = ClaudeAgentsSnapshot::known(vec![live_row("t-other", "sid-2")]);
    assert_eq!(roster_session(&other, &watch), None);
    let mut dead = live_row("t-docs", "sid-1");
    dead.pid = None;
    let mut alive = live_row("t-x", "sid-3");
    alive.pid = Some(1);
    let dead_listing = ClaudeAgentsSnapshot::known(vec![dead, alive]);
    assert_eq!(roster_session(&dead_listing, &watch), None);
    let unnamed = Watch {
        name: None,
        ..watch
    };
    assert_eq!(roster_session(&live, &unnamed), None);
}

#[test]
fn a_spawn_reports_its_stuck_stage_once_and_its_first_turn_quietly() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior = std::env::var_os("FNO_CLAIMS_ROOT");
    let temp = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", temp.path());
    let home = AgentsHome::at(temp.path().join("agents"));
    let cwd = temp.path().join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_string_lossy().into_owned();
    let caller = "lead-1";
    let t0 = crate::claims::now_ms();
    for name in ["quick", "stuck", "refused"] {
        let launch = Launch {
            harness: "claude".into(),
            resume: None,
            name: Some(name.into()),
            node: None,
            slot: None,
            provider: None,
            model: None,
            cwd: cwd.clone(),
        };
        crate::launch_record::write_record(home.root(), launch, caller, Some("claude"), &cwd, t0)
            .unwrap();
    }
    // The native lane writes its own record of "quick" after admission: one
    // launch, one watch.
    let twin = Launch {
        harness: "claude".into(),
        resume: None,
        name: Some("quick".into()),
        node: None,
        slot: None,
        provider: None,
        model: None,
        cwd: cwd.clone(),
    };
    crate::launch_record::write_record(home.root(), twin, caller, Some("claude"), &cwd, t0 + 5_000)
        .unwrap();
    // A one-shot the caller waits on in its own Bash call is never watched.
    crate::launch_record::record_command(home.root(), "pi -p hello", &cwd, Some(caller), None, t0)
        .unwrap();

    // "quick" resumed a transcript with an old turn, booted, and answered
    // 70s after the call.
    let transcript = temp.path().join("quick.jsonl");
    std::fs::write(
        &transcript,
        format!(
            "{}\n{}\n{}\n",
            json!({"type": "assistant", "timestamp": stamp(t0 - 3_600_000)}),
            json!({"type": "user", "timestamp": stamp(t0 + 20_000)}),
            json!({"type": "assistant", "timestamp": stamp(t0 + 70_000)}),
        ),
    )
    .unwrap();
    let mut row = RegistryEntry::new(
        Some("quick-session".into()),
        Lineage::captured((
            Some(caller.into()),
            Some("claude".into()),
            Some(cwd.clone()),
        )),
    );
    row.name = "quick".into();
    row.harness = Some("claude".into());
    row.substrate = Some("thread".into());
    row.created_at = stamp(t0 + 10_000);
    row.transcript_path = Some(transcript.to_string_lossy().into_owned());
    state::update_registry(&home.registry_json(), |r| r.entries.push(row)).unwrap();

    // The caller already holds the refusal: its launch leaves the claim pool.
    settle_refused(&home, Some(caller), "refused", "no_wait");
    assert!(
        !crate::launch_record::records(home.root(), 0)
            .iter()
            .any(|(_, r)| r.launch.name.as_deref() == Some("refused")),
        "a refused launch is no longer claimable"
    );

    let mut notices: Vec<String> = Vec::new();
    let mut deliver = |argv: &[String], _: &str| {
        assert_eq!(argv[7], caller);
        notices.push(argv[8].clone());
        (0, "accepted-new-turn".to_string(), String::new())
    };
    run_pass_with(&home, t0 + 60_000, &mut deliver, &no_roster).unwrap();

    std::fs::write(watch_dir(&home).join("corrupt.json"), "{broken").unwrap();
    assert!(
        run_pass_with(&home, t0 + DEADLINE_MS, &mut deliver, &no_roster).is_err(),
        "an unreadable watch is reported"
    );
    std::fs::remove_file(watch_dir(&home).join("corrupt.json")).unwrap();
    run_pass_with(&home, t0 + DEADLINE_MS + 60_000, &mut deliver, &no_roster).unwrap();

    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
        notices[0].starts_with("spawn stuck: no first turn 4m"),
        "{}",
        notices[0]
    );
    assert!(notices[0].contains("Stuck at gate"), "{}", notices[0]);
    // The style door refuses a semicolon, so a notice with one never lands.
    assert!(notices.iter().all(|n| !n.contains(';')), "{notices:?}");

    let turns: Vec<Value> = query_events(
        &home.events_jsonl(),
        &EventQuery {
            include_rejected: true,
            ..Default::default()
        },
    )
    .unwrap_or_default()
    .iter()
    .filter_map(|r| serde_json::from_str::<Value>(&r.line).ok())
    .filter(|l| l["type"] == "spawn_first_turn")
    .collect();
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert_eq!(turns[0]["data"]["name"], "quick");
    assert_eq!(turns[0]["data"]["latency_ms"], 70_000);
    assert_eq!(turns[0]["data"]["row_ms"], 10_000);
    assert_eq!(turns[0]["data"]["substrate"], "thread");
    assert!(turns[0]["data"].get("machine").is_some());

    match prior {
        Some(value) => std::env::set_var("FNO_CLAIMS_ROOT", value),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
}

#[test]
fn a_late_read_follow_up_names_both_times_and_owns_the_wrong_notice() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let t0 = crate::claims::now_ms();
    let transcript = temp.path().join("w.jsonl");
    std::fs::write(
        &transcript,
        format!(
            "{}\n",
            json!({"type": "assistant", "timestamp": stamp(t0 + 6_000)})
        ),
    )
    .unwrap();
    let mut row = RegistryEntry::new(
        Some("w-session".into()),
        Lineage::captured((Some("lead-1".into()), Some("claude".into()), None)),
    );
    row.name = "w".into();
    row.harness = Some("claude".into());
    row.created_at = stamp(t0 + 1_000);
    row.transcript_path = Some(transcript.to_string_lossy().into_owned());
    state::update_registry(&home.registry_json(), |r| r.entries.push(row)).unwrap();
    let watch = Watch {
        caller: "lead-1".into(),
        harness: "claude".into(),
        name: Some("w".into()),
        called_at_ms: t0,
        stage: Some("first prompt".into()),
        notified: true,
        notified_age_ms: Some(5 * 60_000),
        ..Default::default()
    };
    std::fs::create_dir_all(watch_dir(&home)).unwrap();
    state::write_json_atomic(&watch_dir(&home).join("w.json"), &watch).unwrap();
    let mut notices: Vec<String> = Vec::new();
    let mut deliver = |argv: &[String], _: &str| {
        notices.push(argv[8].clone());
        (0, "accepted-new-turn".to_string(), String::new())
    };
    run_pass_with(&home, t0 + 6 * 60_000, &mut deliver, &no_roster).unwrap();
    assert!(
        matches!(
            notices.as_slice(),
            [n] if n.contains("first turn 6s after the call, before the 5m stuck notice")
        ),
        "{notices:?}"
    );
}

#[test]
fn a_synthetic_model_error_is_no_first_turn_and_names_itself_in_the_stage() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("dead.jsonl");
    let t0 = crate::claims::now_ms();
    let synthetic = json!({
        "type": "assistant",
        "timestamp": stamp(t0 + 11_000),
        "message": {
            "role": "assistant",
            "model": "<synthetic>",
            "content": [{"type": "text", "text": "There's an issue with the selected model (opus). It may not exist or you may not have access to it. Run /model to pick a different model."}]
        }
    });
    // The synthetic row alone is no first turn: the watch stays open.
    std::fs::write(&path, format!("{synthetic}\n")).unwrap();
    assert_eq!(
        first_turn(&path, t0, t0 + 60_000),
        None,
        "a synthetic error row is no first turn"
    );

    // A real turn after it is found, past the synthetic rows.
    let real = json!({"type": "assistant", "timestamp": stamp(t0 + 70_000)});
    std::fs::write(&path, format!("{synthetic}\n{real}\n")).unwrap();
    assert_eq!(first_turn(&path, t0, t0 + 60_000), Some(t0 + 70_000));
}

#[test]
fn a_string_content_synthetic_row_is_evidence_too() {
    let temp = tempfile::tempdir().unwrap();
    let t0 = crate::claims::now_ms();
    let path = temp.path().join("dead.jsonl");
    std::fs::write(
        &path,
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "timestamp": stamp(t0 + 11_000),
                "message": {
                    "role": "assistant",
                    "model": "<synthetic>",
                    "content": "selected model unavailable; try another lane"
                }
            })
        ),
    )
    .unwrap();
    let watch = Watch {
        child_session: Some("f676976f-dead-beef".into()),
        ..Default::default()
    };
    let (stage, evidence) = stage(&watch, None, Some(&path), None);
    assert_eq!(stage, "first prompt");
    assert!(
        evidence.contains("unavailable. try another lane"),
        "{evidence}"
    );
    assert!(!evidence.contains(';'), "{evidence}");
}

#[test]
fn a_long_synthetic_quote_folds_to_what_the_notice_door_accepts() {
    let temp = tempfile::tempdir().unwrap();
    let t0 = crate::claims::now_ms();
    let path = temp.path().join("dead.jsonl");
    let long = (1..=30)
        .map(|n| format!("word{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    std::fs::write(
        &path,
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "timestamp": stamp(t0 + 11_000),
                "message": {
                    "role": "assistant",
                    "model": "<synthetic>",
                    "content": [{"type": "text", "text": long}]
                }
            })
        ),
    )
    .unwrap();
    let watch = Watch {
        child_session: Some("dead-beef-cafe".into()),
        ..Default::default()
    };
    // The folded quote itself: 25 words plus the ellipsis.
    let quote = synthetic_error(&path).expect("synthetic evidence");
    assert!(quote.ends_with("..."), "{quote}");
    assert_eq!(quote.split_whitespace().count(), 26, "{quote}");
    assert!(!quote.contains(';'), "{quote}");
    // The stage line carries the quote behind its prefix and still folds.
    let (_, evidence) = stage(&watch, None, Some(&path), None);
    assert!(evidence.ends_with("..."), "{evidence}");
    assert!(evidence.contains("word25"), "{evidence}");
    assert!(!evidence.contains("word26"), "{evidence}");
}

/// A head line proves the launch started a session. With no adopt, no row and
/// no live process after it, the stage names the missing adopt and never
/// reads the worker as started.
#[test]
fn a_head_with_no_adopt_and_no_live_worker_reads_as_a_missing_adopt() {
    let watch = Watch {
        name: Some("w".into()),
        launch_short_id: Some("2ee23622".into()),
        ..Default::default()
    };
    let (name, evidence) = stage(&watch, None, None, None);
    assert_eq!(name, "adopt");
    assert!(evidence.contains("2ee23622"), "{evidence}");
    assert!(!evidence.contains("started"), "{evidence}");
    assert!(!evidence.contains(';'), "{evidence}");
    let adopted = Watch {
        child_session: Some("2ee23622-aaaa".into()),
        ..watch
    };
    let (name, _) = stage(&adopted, None, None, None);
    assert_eq!(name, "first prompt");
}

fn unnamed_call(home: &AgentsHome, caller: &str, cwd: &str, at: i64) {
    let launch = Launch {
        harness: "claude".into(),
        resume: None,
        name: None,
        node: None,
        slot: None,
        provider: None,
        model: None,
        cwd: cwd.into(),
    };
    crate::launch_record::write_record(home.root(), launch, caller, Some("claude"), cwd, at)
        .unwrap();
}

#[test]
fn a_refused_unnamed_retry_closes_its_watch_and_the_launch_keeps_its_own() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let cwd = temp.path().to_string_lossy().into_owned();
    let t0 = crate::claims::now_ms();
    let mut notices: Vec<String> = Vec::new();
    let mut deliver = |argv: &[String], _: &str| {
        notices.push(argv.get(7).cloned().unwrap_or_default());
        (0, "accepted-new-turn".to_string(), String::new())
    };

    // The refused call and its retry: each is settled as it returns.
    unnamed_call(&home, "lead-1", &cwd, t0);
    settle_refused(&home, Some("lead-1"), "", "no_wait");
    unnamed_call(&home, "lead-1", &cwd, t0 + 7_000);
    settle_refused(&home, Some("lead-1"), "", "no_wait");
    // The real launch, and a hung call from another caller.
    unnamed_call(&home, "lead-1", &cwd, t0 + 25_000);
    unnamed_call(&home, "lead-2", &cwd, t0 + 26_000);
    run_pass_with(&home, t0 + 30_000, &mut deliver, &no_roster).unwrap();

    // The native lane's named record of the launch folds into its own watch.
    let launch = Launch {
        harness: "claude".into(),
        resume: None,
        name: Some("w".into()),
        node: None,
        slot: None,
        provider: None,
        model: None,
        cwd: cwd.clone(),
    };
    crate::launch_record::write_record(
        home.root(),
        launch,
        "lead-1",
        Some("claude"),
        &cwd,
        t0 + 40_000,
    )
    .unwrap();
    let transcript = temp.path().join("w.jsonl");
    std::fs::write(
        &transcript,
        format!(
            "{}\n{}\n",
            json!({"type": "user", "timestamp": stamp(t0 + 50_000)}),
            json!({"type": "assistant", "timestamp": stamp(t0 + 60_000)}),
        ),
    )
    .unwrap();
    let mut row = RegistryEntry::new(
        Some("w-session".into()),
        Lineage::captured((
            Some("lead-1".into()),
            Some("claude".into()),
            Some(cwd.clone()),
        )),
    );
    row.name = "w".into();
    row.harness = Some("claude".into());
    row.substrate = Some("thread".into());
    row.created_at = stamp(t0 + 45_000);
    row.transcript_path = Some(transcript.to_string_lossy().into_owned());
    state::update_registry(&home.registry_json(), |r| r.entries.push(row)).unwrap();
    run_pass_with(&home, t0 + 90_000, &mut deliver, &no_roster).unwrap();
    run_pass_with(&home, t0 + DEADLINE_MS + 60_000, &mut deliver, &no_roster).unwrap();

    assert_eq!(notices, ["lead-2"], "only the hung call alerts");
    let watches: Vec<Watch> = std::fs::read_dir(watch_dir(&home))
        .unwrap()
        .flatten()
        .filter_map(|e| read(&e.path()).ok().flatten())
        .collect();
    let refused: Vec<_> = watches
        .iter()
        .filter(|w| w.closed && w.name.is_none())
        .collect();
    assert!(
        refused
            .iter()
            .all(|w| w.answered.as_deref() == Some("refused at the gate (no_wait)")),
        "{refused:?}"
    );
    let launched = watches
        .iter()
        .find(|w| w.name.as_deref() == Some("w"))
        .unwrap();
    assert_eq!(launched.called_at_ms, t0 + 25_000);
}

#[test]
fn a_relayed_spawns_receipt_settles_its_watch_with_no_stuck_notice() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let cwd = temp.path().to_string_lossy().into_owned();
    let t0 = crate::claims::now_ms();
    let launch = Launch {
        harness: "claude".into(),
        resume: None,
        // The PreToolUse hook never strips the @host half off --name.
        name: Some("w@studio64".into()),
        node: None,
        slot: None,
        provider: None,
        model: None,
        cwd: cwd.clone(),
    };
    crate::launch_record::write_record(home.root(), launch, "lead-1", Some("claude"), &cwd, t0)
        .unwrap();
    // The relay returned its receipt: the worker, if any, now runs
    // entirely on studio64, which this machine's registry and roster can
    // never see.
    settle_relayed(&home, Some("lead-1"), "w@studio64", "studio64");

    let mut sent = 0;
    let mut deliver = |_: &[String], _: &str| {
        sent += 1;
        (0, "accepted-new-turn".to_string(), String::new())
    };
    run_pass_with(&home, t0 + DEADLINE_MS + 60_000, &mut deliver, &no_roster).unwrap();
    assert_eq!(sent, 0, "a settled relay raises no stuck notice");
    let watches: Vec<Watch> = std::fs::read_dir(watch_dir(&home))
        .unwrap()
        .flatten()
        .filter_map(|e| read(&e.path()).ok().flatten())
        .collect();
    let [watch] = watches.as_slice() else {
        panic!("one watch expected, got {}", watches.len());
    };
    assert!(watch.closed);
    assert_eq!(
        watch.answered.as_deref(),
        Some("relayed to studio64; its first turn is studio64's own to judge")
    );
}

#[test]
fn a_relay_with_no_receipt_still_raises_the_stuck_notice() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let cwd = temp.path().to_string_lossy().into_owned();
    let t0 = crate::claims::now_ms();
    let launch = Launch {
        harness: "claude".into(),
        resume: None,
        name: Some("w@studio64".into()),
        node: None,
        slot: None,
        provider: None,
        model: None,
        cwd: cwd.clone(),
    };
    crate::launch_record::write_record(home.root(), launch, "lead-1", Some("claude"), &cwd, t0)
        .unwrap();
    // No settle_relayed call: the ssh hop never returned a receipt (ssh
    // refused, timed out), so the pending record stays exactly as the hook
    // wrote it, and the ordinary deadline judging still runs on it.

    let mut sent = 0;
    let mut deliver = |_: &[String], _: &str| {
        sent += 1;
        (0, "accepted-new-turn".to_string(), String::new())
    };
    run_pass_with(&home, t0 + DEADLINE_MS + 60_000, &mut deliver, &no_roster).unwrap();
    assert_eq!(sent, 1, "an unsettled relay still raises the stuck notice");
}

#[test]
fn a_pre_adopt_exit_names_the_roster_reading_and_the_logs_command() {
    let gone = pre_adopt_exit(&no_roster(), "2ee23622");
    assert!(gone.contains("holds no row"), "{gone}");
    assert!(gone.contains("claude logs 2ee23622"), "{gone}");
    let mut failed = crate::claude_roster::ClaudeAgentRow::new("2ee23622", Some("failed"));
    failed.session_id = Some("2ee23622-aaaa".into());
    let dead = pre_adopt_exit(&ClaudeAgentsSnapshot::known(vec![failed]), "2ee23622");
    assert!(dead.contains("exited in state failed"), "{dead}");
    let mut live = crate::claude_roster::ClaudeAgentRow::new("2ee23622", Some("busy"));
    live.pid = Some(7);
    let running = pre_adopt_exit(&ClaudeAgentsSnapshot::known(vec![live]), "2ee23622");
    assert!(running.contains("still running"), "{running}");
    let unread = pre_adopt_exit(&ClaudeAgentsSnapshot::unknown("daemon down"), "2ee23622");
    assert!(unread.contains("unproven"), "{unread}");
    assert!(!gone.contains(';') && !dead.contains(';') && !unread.contains(';'));
    let watch = Watch {
        name: Some("w".into()),
        launch_short_id: Some("2ee23622".into()),
        ..Default::default()
    };
    let (name, evidence) = stage(&watch, None, None, Some(&gone));
    assert_eq!(name, "adopt");
    assert!(evidence.contains("holds no row"), "{evidence}");
}

fn open_watch_callers(home: &AgentsHome) -> usize {
    crate::launch_record::records(home.root(), 0).len()
}

#[test]
fn a_refused_relay_then_a_good_one_each_close_their_own_record() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let cwd = temp.path().to_string_lossy().into_owned();
    let t0 = crate::claims::now_ms();
    unnamed_call(&home, "lead-1", &cwd, t0);
    unnamed_call(&home, "lead-1", &cwd, t0 + 37_000);
    // The refused start ran at t0+1s, while only its own record existed.
    settle_pending(
        &home,
        Some("lead-1"),
        "",
        Some(t0 + 1_000),
        "refused".into(),
    );
    assert_eq!(open_watch_callers(&home), 1);
    settle_pending(
        &home,
        Some("lead-1"),
        "",
        Some(t0 + 38_000),
        "relayed".into(),
    );
    assert_eq!(
        open_watch_callers(&home),
        0,
        "the good start closes its own"
    );
}

#[test]
fn two_parallel_relays_close_one_record_each_whatever_order_they_finish() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let cwd = temp.path().to_string_lossy().into_owned();
    let t0 = crate::claims::now_ms();
    unnamed_call(&home, "lead-1", &cwd, t0);
    unnamed_call(&home, "lead-1", &cwd, t0 + 1_000);
    // The later call finishes first: it closes the newer record, not the older.
    settle_pending(
        &home,
        Some("lead-1"),
        "",
        Some(t0 + 1_500),
        "relayed".into(),
    );
    let left = crate::launch_record::records(home.root(), 0);
    let [(_, older)] = left.as_slice() else {
        panic!("one record expected, got {}", left.len());
    };
    assert_eq!(older.launched_at_ms, t0);
    settle_pending(&home, Some("lead-1"), "", Some(t0 + 500), "relayed".into());
    assert_eq!(open_watch_callers(&home), 0);
}

#[test]
fn only_a_far_side_refusal_closes_a_relay_watch() {
    assert!(far_side_refused(2));
    assert!(far_side_refused(96));
    for unknown in [0, 1, 124, 137, 255] {
        assert!(
            !far_side_refused(unknown),
            "exit {unknown} leaves the launch unknown"
        );
    }
}
