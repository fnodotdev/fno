use super::super::correction_gate::{correction_law, CORRECTION_SUBJECT};
use super::goal_arbitration::StopDecisionEvent;
use super::*;

#[test]
fn the_correction_refusal_quotes_the_live_law_or_names_the_read() {
    let row = |ts: &str, text: &str| serde_json::json!({"subject": CORRECTION_SUBJECT, "ts": ts, "decision": text});
    let index = crate::decision_index::Index {
        rows: vec![
            row("2026-11-09T00:00:00Z", "old copy"),
            row("2026-11-10T00:00:00Z", "Fix the delivery gap."),
        ],
        damaged: 0,
    };
    let live = correction_law(Some(index));
    assert!(live.contains("Fix the delivery gap."), "{live}");
    assert!(!live.contains("old copy"), "{live}");
    assert!(!live.contains("is a product change for every fno user"));
    let unread = correction_law(None);
    assert!(
        unread.contains("fno inbox decisions user-corrections-are-product-fixes"),
        "{unread}"
    );
}

#[test]
fn promise_ending_turn_stamps_no_waiting_on_user() {
    // A delivery summary may quote a question label; the promise wins.
    assert!(!stamps_waiting_on_user(
        "shipped. open boards: q-529ff5d0 #369. <promise>MISSION COMPLETE: PR 369 green</promise>",
        &["q-529ff5d0".to_string()],
    ));
}

#[test]
fn plain_turn_naming_own_open_question_stamps() {
    assert!(stamps_waiting_on_user(
        "the board shows q-529ff5d0 still open; pick one? [y/n]",
        &["q-529ff5d0".to_string()],
    ));
}

#[test]
fn no_asker_bound_question_stamps_nothing() {
    // The asker-bound fold returned empty: another session's ask pins
    // nobody, whatever the text says.
    assert!(!stamps_waiting_on_user("q-529ff5d0 #369 stays open", &[]));
}

struct EventsPathRestore(Option<std::ffi::OsString>);

impl EventsPathRestore {
    fn clear() -> Self {
        let saved = std::env::var_os("FNO_EVENTS_PATH");
        std::env::remove_var("FNO_EVENTS_PATH");
        Self(saved)
    }
}

impl Drop for EventsPathRestore {
    fn drop(&mut self) {
        match self.0.take() {
            Some(value) => std::env::set_var("FNO_EVENTS_PATH", value),
            None => std::env::remove_var("FNO_EVENTS_PATH"),
        }
    }
}

/// Every block continues the session, so the funnel flips the row back to
/// working before the block returns: the Stop fire's done must not
/// survive the block it was refused by.
#[test]
fn a_block_reports_working_for_the_session_before_returning() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let rt = tempfile::TempDir::new().unwrap();
    let home = rt.path().join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("XDG_RUNTIME_DIR", rt.path());
    // No daemon socket under this root: the send answers DaemonNotRunning
    // and marks, which is the observable.
    let saved_agents_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &home);
    let saved_harness_name = std::env::var_os("FNO_HARNESS_NAME");
    std::env::remove_var("FNO_HARNESS_NAME");
    emit_block_for_harness("sess-leg", "keep working");
    let record = rt
        .path()
        .join(format!("fno-turn-pins-{}", unsafe { libc::geteuid() }))
        .join("state-sess-leg");
    let body = std::fs::read_to_string(record).unwrap();
    assert!(body.starts_with("working "), "{body}");
    match saved_agents_home {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match saved_harness_name {
        Some(v) => std::env::set_var("FNO_HARNESS_NAME", v),
        None => std::env::remove_var("FNO_HARNESS_NAME"),
    }
    std::env::remove_var("XDG_RUNTIME_DIR");
}

/// The foreign-session guard's allow journals a correlated
/// stop_decision, so a fresh successor's stops stay observable before init
/// writes the successor's own manifest.
#[test]
fn a_foreign_manifest_stop_still_journals_a_correlated_stop_decision() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_SPACES_DIR", dir.path().join("spaces"));
    std::env::set_var("GLOBAL_EVENTS_PATH", dir.path().join("global-events.jsonl"));
    let state = dir.path().join("target-state.md");
    std::fs::write(&state, "---\nharness_session_id: sess-old\n").unwrap();
    let fire = collect_fire(
        "sess-new",
        "/tmp/fno-x4847/sess-new.jsonl",
        None,
        "turn-9".to_string(),
        None,
    );
    let rc = run_owned(
        &dir.path(),
        &fire,
        "{}",
        state,
        "lead",
        dir.path().to_path_buf(),
    );
    assert_eq!(rc, 0, "the foreign manifest allows the stop unjudged");

    // Read the journal the way lead admission reads it: live text plus
    // the store, one query for the stop_decision type.
    let project = crate::paths::events_path(dir.path());
    let query = crate::event_store::EventQuery::of_types(&["stop_decision"]);
    let journal =
        crate::event_store::journal_text_checked(&project, &query).expect("journal readable");
    let row = journal
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| {
            event.get("type").and_then(Value::as_str) == Some("stop_decision")
                && event.pointer("/data/session_id").and_then(Value::as_str) == Some("sess-new")
        })
        .unwrap_or_else(|| panic!("no stop_decision for sess-new in {}", project.display()));
    assert_eq!(
        row.pointer("/data/correlation_id").and_then(Value::as_str),
        Some("stop:sess-new:turn-9")
    );
    assert_eq!(
        row.pointer("/data/class").and_then(Value::as_str),
        Some("foreign-manifest")
    );
    assert_eq!(
        row.pointer("/data/decision").and_then(Value::as_str),
        Some("allow")
    );
    std::env::remove_var("FNO_SPACES_DIR");
    std::env::remove_var("GLOBAL_EVENTS_PATH");

    // A steps-mode manifest also allows unjudged: the journal names the
    // steps-mode class, and the return lands before translate, so no
    // claim releases and no finalize runs - the run keeps its claim.
    let dir = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_SPACES_DIR", dir.path().join("spaces"));
    std::env::set_var("GLOBAL_EVENTS_PATH", dir.path().join("global-events.jsonl"));
    let state = dir.path().join("target-state.md");
    std::fs::write(
        &state,
        "---\nharness_session_id: sess-new\nturn_mode: steps\n",
    )
    .unwrap();
    let fire = collect_fire(
        "sess-new",
        "/tmp/fno-x4847/sess-new.jsonl",
        None,
        "turn-3".to_string(),
        None,
    );
    let rc = run_owned(
        &dir.path(),
        &fire,
        "{}",
        state,
        "lead",
        dir.path().to_path_buf(),
    );
    assert_eq!(rc, 0, "a steps-mode run allows its stops unjudged");
    let project = crate::paths::events_path(dir.path());
    let query = crate::event_store::EventQuery::of_types(&["stop_decision"]);
    let journal =
        crate::event_store::journal_text_checked(&project, &query).expect("journal readable");
    let row = journal
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| {
            event.get("type").and_then(Value::as_str) == Some("stop_decision")
                && event.pointer("/data/session_id").and_then(Value::as_str) == Some("sess-new")
        })
        .unwrap_or_else(|| panic!("no stop_decision for sess-new in {}", project.display()));
    assert_eq!(
        row.pointer("/data/class").and_then(Value::as_str),
        Some("steps-mode")
    );
    assert_eq!(
        row.pointer("/data/decision").and_then(Value::as_str),
        Some("allow")
    );
    std::env::remove_var("FNO_SPACES_DIR");
    std::env::remove_var("GLOBAL_EVENTS_PATH");
}

/// A finished run's later stops are plain conversation: a completed
/// finalize whose termination releases the claim converts a no-intent
/// stop into a post-terminal allow BEFORE loop-check re-judges (the
/// quickstart's "inspect the pull request" fired the continue-block at
/// exactly this shape and the agent re-emitted its MISSION COMPLETE
/// line). No loop_check row may land: the gate never re-judged. A
/// resumable terminal (DoneAwaitingMerge) keeps gating: no post-terminal
/// row, and decide re-judges (a loop_check row lands).
#[test]
fn a_released_finalized_session_allows_later_no_intent_stops() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_SPACES_DIR", dir.path().join("spaces"));
    std::env::set_var("GLOBAL_EVENTS_PATH", dir.path().join("global-events.jsonl"));
    std::env::set_var("XDG_RUNTIME_DIR", dir.path());
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let state = repo.join("target-state.md");
    std::fs::write(
        &state,
        "---\nfno_id: fin-sess-a\nsession_id: fin-sess-a\nharness_session_id: fin-stop-a\n---\n",
    )
    .unwrap();
    let transcript = repo.join("fin-stop-a.jsonl");
    std::fs::write(
        &transcript,
        "{\"message\":{\"role\":\"assistant\",\"content\":\"here is the pull request\"}}\n",
    )
    .unwrap();
    let project_events = crate::paths::events_path(&repo);
    let global_events = dir.path().join("global-events.jsonl");
    crate::loopcheck::emit_to_both(
        &project_events,
        &global_events,
        "session_finalized",
        serde_json::json!({
            "session_id": "fin-sess-a",
            "termination_reason": "DonePRGreen",
            "ship": true
        }),
    );
    let fire = collect_fire(
        "fin-stop-a",
        &transcript.display().to_string(),
        None,
        "turn-11".to_string(),
        None,
    );
    let rc = run_owned(
        &repo,
        &fire,
        "{}",
        state.clone(),
        "target",
        repo.to_path_buf(),
    );
    assert_eq!(rc, 0, "a post-terminal stop allows");
    let query = crate::event_store::EventQuery::of_types(&["stop_decision"]);
    let journal = crate::event_store::journal_text_checked(&project_events, &query)
        .expect("journal readable");
    let post = journal
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| {
            event.get("type").and_then(Value::as_str) == Some("stop_decision")
                && event.pointer("/data/session_id").and_then(Value::as_str) == Some("fin-stop-a")
                && event.pointer("/data/class").and_then(Value::as_str) == Some("post-terminal")
        })
        .expect("post-terminal stop_decision must be journaled");
    assert_eq!(
        post.pointer("/data/decision").and_then(Value::as_str),
        Some("allow")
    );
    let lc = crate::event_store::EventQuery::of_types(&["loop_check"]);
    let lc_text =
        crate::event_store::journal_text_checked(&project_events, &lc).unwrap_or_default();
    assert!(
        lc_text.trim().is_empty(),
        "the gate must not re-judge a post-terminal fire: {lc_text}"
    );

    // The resumable-terminal counter-case keeps gating: no post-terminal
    // row, and decide re-judges the stop (a loop_check row lands).
    let dir = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_SPACES_DIR", dir.path().join("spaces"));
    std::env::set_var("GLOBAL_EVENTS_PATH", dir.path().join("global-events.jsonl"));
    std::env::set_var("XDG_RUNTIME_DIR", dir.path());
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let state = repo.join("target-state.md");
    std::fs::write(
        &state,
        "---\nfno_id: fin-sess-b\nsession_id: fin-sess-b\nharness_session_id: fin-stop-b\n---\n",
    )
    .unwrap();
    let transcript = repo.join("fin-stop-b.jsonl");
    std::fs::write(
        &transcript,
        "{\"message\":{\"role\":\"assistant\",\"content\":\"here is the pull request\"}}\n",
    )
    .unwrap();
    let project_events = crate::paths::events_path(&repo);
    let global_events = dir.path().join("global-events.jsonl");
    crate::loopcheck::emit_to_both(
        &project_events,
        &global_events,
        "session_finalized",
        serde_json::json!({
            "session_id": "fin-sess-b",
            "termination_reason": "DoneAwaitingMerge",
            "ship": false
        }),
    );
    let fire = collect_fire(
        "fin-stop-b",
        &transcript.display().to_string(),
        None,
        "turn-12".to_string(),
        None,
    );
    let _rc = run_owned(
        &repo,
        &fire,
        "{}",
        state.clone(),
        "target",
        repo.to_path_buf(),
    );
    let query = crate::event_store::EventQuery::of_types(&["stop_decision"]);
    let journal = crate::event_store::journal_text_checked(&project_events, &query)
        .expect("journal readable");
    assert!(
        !journal.lines().any(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .is_some_and(|event| {
                    event.pointer("/data/class").and_then(Value::as_str) == Some("post-terminal")
                })
        }),
        "a resumable terminal must keep gating: {journal}"
    );
    let lc = crate::event_store::EventQuery::of_types(&["loop_check"]);
    let lc_text =
        crate::event_store::journal_text_checked(&project_events, &lc).unwrap_or_default();
    assert!(
        !lc_text.trim().is_empty(),
        "the gate must re-judge a resumable-terminal fire"
    );

    std::env::remove_var("FNO_SPACES_DIR");
    std::env::remove_var("GLOBAL_EVENTS_PATH");
    std::env::remove_var("XDG_RUNTIME_DIR");
}

/// The shell contract, native now: an unset env is resolved from
/// The shell contract, native now: an unset env is resolved from
/// config and set in place; a session preset survives untouched; a
/// foreign-repo owner cwd earns no export at all. The env pin holds the
/// same lock the other env-pinning suites hold.
#[test]
fn export_session_build_dir_sets_unset_and_honors_preset() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved = std::env::var_os("CARGO_BUILD_BUILD_DIR");
    let dir = std::env::temp_dir().join(format!("stop-gate-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(dir.join(".cargo")).unwrap();
    std::fs::write(
        dir.join(".cargo/config.toml"),
        b"[build]\nrustc-wrapper = \"scripts/lib/cargo-rustc-wrapper.sh\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("scripts/lib")).unwrap();
    std::fs::write(
        dir.join("scripts/lib/cargo-rustc-wrapper.sh"),
        b"#!/bin/sh\n",
    )
    .unwrap();

    std::env::remove_var("CARGO_BUILD_BUILD_DIR");
    export_session_build_dir("target", &dir);
    let set = std::env::var_os("CARGO_BUILD_BUILD_DIR");
    assert!(
        set.as_deref()
            .map(|v| v.to_string_lossy().ends_with("/{workspace-path-hash}"))
            == Some(true),
        "unset + driver target must resolve and export: {set:?}"
    );

    std::env::set_var("CARGO_BUILD_BUILD_DIR", "/tmp/session-own-base/hash");
    export_session_build_dir("target", &dir);
    assert_eq!(
        std::env::var_os("CARGO_BUILD_BUILD_DIR").as_deref(),
        Some(std::ffi::OsStr::new("/tmp/session-own-base/hash")),
        "a session preset must survive untouched"
    );

    std::env::remove_var("CARGO_BUILD_BUILD_DIR");
    export_session_build_dir("other", &dir);
    assert_eq!(
        std::env::var_os("CARGO_BUILD_BUILD_DIR"),
        None,
        "non-target drivers get no build-dir export"
    );

    // A foreign owner cwd earns no export: the fill gate sees no wrapper
    // naming config, so a target run inside another repo's dir leaves
    // the env exactly as it found it.
    let foreign = std::env::temp_dir().join(format!("stop-gate-export-fn-{}", std::process::id()));
    std::fs::create_dir_all(&foreign).unwrap();
    std::env::remove_var("CARGO_BUILD_BUILD_DIR");
    export_session_build_dir("target", &foreign);
    assert_eq!(
        std::env::var_os("CARGO_BUILD_BUILD_DIR"),
        None,
        "a foreign owner cwd must earn no build-dir export"
    );

    match saved {
        Some(v) => std::env::set_var("CARGO_BUILD_BUILD_DIR", v),
        None => std::env::remove_var("CARGO_BUILD_BUILD_DIR"),
    }
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&foreign).ok();
}

fn fire_with_goal(goal: Value) -> Fire {
    collect_fire(
        "session-full",
        "/tmp/rollout-session-full.jsonl",
        None,
        "turn-42".to_string(),
        Some(goal),
    )
}

#[test]
fn active_verified_goal_is_the_single_continuation_owner() {
    let fire = fire_with_goal(serde_json::json!({
        "objective": "finish the target",
        "status": "active",
        "continuation_owner": "target:node-42"
    }));
    let manifest = "fno_id: node-42\n";
    assert_eq!(
        arbitrate_continuation("target", &fire, manifest),
        GoalArbitration::Delegated
    );
    // With no goal truth at all the loop check keeps ownership.
    let bare = collect_fire(
        "session-full",
        "/tmp/rollout-session-full.jsonl",
        None,
        "turn-42".to_string(),
        None,
    );
    assert_eq!(
        arbitrate_continuation("target", &bare, "fno_id: node-42\n"),
        GoalArbitration::None
    );
    // A Claude `/goal` lives in the transcript: an unmet latest row owns
    // continuation, a met one (achieved or manually cleared) does not.
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("t.jsonl");
    let row = |met: bool| {
        format!(
                "{{\"type\":\"attachment\",\"attachment\":{{\"type\":\"goal_status\",\"met\":{met},\"condition\":\"ship x\"}}}}\n"
            )
    };
    let claude = || {
        collect_fire(
            "s",
            &transcript.display().to_string(),
            None,
            String::new(),
            None,
        )
    };
    std::fs::write(&transcript, row(false)).unwrap();
    assert_eq!(
        arbitrate_continuation("target", &claude(), "fno_id: node-42\n"),
        GoalArbitration::Delegated
    );
    std::fs::write(&transcript, row(false) + &row(true)).unwrap();
    assert_eq!(
        arbitrate_continuation("target", &claude(), "fno_id: node-42\n"),
        GoalArbitration::None
    );
}

#[test]
fn goal_owner_conflicts_and_spellings_arbitrate_honestly() {
    // A goal with no continuation_owner is a named refusal, not a guess.
    let fire = fire_with_goal(serde_json::json!({
        "objective": "finish the target",
        "status": "active"
    }));
    let refusal = arbitrate_continuation("target", &fire, "fno_id: node-42\n");
    assert!(
        matches!(refusal, GoalArbitration::Refusal(reason) if reason.contains("missing continuation owner"))
    );
    let fire = fire_with_goal(serde_json::json!({
        "objective": "finish the target",
        "status": "active",
        "continuation_owner": "target:other"
    }));
    let refusal = arbitrate_continuation("target", &fire, "fno_id: node-42\n");
    assert!(
        matches!(refusal, GoalArbitration::Refusal(reason) if reason.contains("conflicting goal truth"))
    );
    // A live codex goal keeps the objective and owner strings it was
    // created with: the lead spelling delegates, the pre-rename one
    // still delegates, a foreign scope and a non-deriving owner refuse.
    let manifest = "driver: lead\nscope: fno\nnode_id: x-aaaa\n";
    let truth = |objective: &str, owner: &str| {
        Some(super::goal_arbitration::GoalTruth {
            objective: objective.to_string(),
            status: "active".to_string(),
            continuation_owner: owner.to_string(),
        })
    };
    let arbitrate = |goal| super::goal_arbitration::arbitrate_goal_truth("lead", manifest, goal);
    assert!(matches!(
        arbitrate(truth("$fno:lead fno", "lead:fno")),
        GoalArbitration::Delegated
    ));
    assert!(matches!(
        arbitrate(truth("$fno:lead fno", "lead:fno")),
        GoalArbitration::Delegated
    ));
    assert!(matches!(
        arbitrate(truth("$fno:lead other", "lead:fno")),
        GoalArbitration::Refusal(_)
    ));
    assert!(matches!(
        arbitrate(truth("$fno:lead fno", "target:x-aaaa")),
        GoalArbitration::Refusal(_)
    ));
}

#[test]
fn stop_decision_event_serializes_the_full_correlation_contract() {
    let fire = fire_with_goal(serde_json::json!({
        "objective": "finish the target",
        "status": "active",
        "continuation_owner": "target:node-42"
    }));
    let event = StopDecisionEvent {
        session_id: fire.session_id.clone(),
        raw_identity_candidates: fire.resolve_ids.clone(),
        turn_id: fire.turn_id.clone(),
        manifest: "/work/.fno/target-state.md".to_string(),
        scope: "scope-42".to_string(),
        node_id: "node-42".to_string(),
        driver: "target".to_string(),
        continuation_owner: "goal".to_string(),
        decision: "allow".to_string(),
        class: "delegated-to-goal".to_string(),
        correlation_id: "stop:session-full:turn-42".to_string(),
        harness_output_contract: "empty".to_string(),
    };
    let value = serde_json::to_value(event).unwrap();
    for field in [
        "session_id",
        "raw_identity_candidates",
        "turn_id",
        "manifest",
        "scope",
        "node_id",
        "driver",
        "continuation_owner",
        "decision",
        "class",
        "correlation_id",
        "harness_output_contract",
    ] {
        assert!(value.get(field).is_some(), "missing event field {field}");
    }
    assert_eq!(value["turn_id"], "turn-42");
    assert_eq!(value["class"], "delegated-to-goal");
}

/// A non-delivery terminal still reaches finalize: the shell hook this
/// handler replaced finalized every terminal, and the DoneDelivery-only
/// branch silenced the DonePRGreen plan stamp, the postmortem and the
/// auto-merge arm fleet-wide. The journal must hold the finalize event,
/// and a finalize failure on this path stays non-blocking (exit 0).
#[test]
fn a_non_delivery_terminal_reaches_finalize_and_allows() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _events = EventsPathRestore::clear();
    let home = std::env::temp_dir().join(format!("stop-fin-home-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".fno")).unwrap();
    let saved_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home);
    // The test already holds the env lock; declare() would take it a
    // second time and self-deadlock the non-reentrant mutex (CI parity
    // hang, 5 runs). declare_held exists for exactly this caller.
    let _root = crate::paths::DeclaredRoot::declare_held("stop-finalize-terminal");
    let repo = _root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let manifest = repo.join("target-state.md");
    std::fs::write(
            &manifest,
            "---\nsession_id: fin-stop-sess\nharness_session_id: fin-stop-sess\ncreated_at: 2026-09-30T00:00:00Z\n---\n",
        )
        .unwrap();
    let transcript = repo.join("transcript.jsonl");
    std::fs::write(
        &transcript,
        "{\"message\":{\"role\":\"assistant\",\"content\":\"done\"}}\n",
    )
    .unwrap();

    let fire = collect_fire(
        "fin-stop-sess",
        &transcript.display().to_string(),
        None,
        String::new(),
        None,
    );
    let decision = r#"{"decision":"allow","termination_reason":"DonePRGreen","message":""}"#;
    let manifest_body = std::fs::read_to_string(&manifest).unwrap();
    let rc = translate(
        &repo,
        decision,
        "target",
        &manifest,
        &repo,
        &fire,
        &manifest_body,
        "goal",
    );
    assert_eq!(
        rc, 0,
        "a finalize failure on a non-delivery terminal is non-blocking"
    );

    let events_file = crate::paths::events_path(&repo);
    let text = crate::event_store::journal_text(&events_file, &[]);
    let saw = text.lines().any(|l| {
        serde_json::from_str::<serde_json::Value>(l)
            .ok()
            .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_string))
            .is_some_and(|t| t == "session_finalized" || t == "session_finalize_failed")
    });
    assert!(saw, "journal must hold a finalize event; journal: {text}");
    // A goal-owned terminal finalizes too, and its row names the goal.
    let owners: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v.pointer("/type").and_then(Value::as_str) == Some("stop_decision"))
        .filter_map(|v| v.pointer("/data/continuation_owner").cloned())
        .collect();
    assert_eq!(owners, vec![Value::from("goal")], "journal: {text}");
    match saved_home {
        Some(h) => std::env::set_var("HOME", h),
        None => std::env::remove_var("HOME"),
    }
}

/// The correction gate (law d-2d9ee096): a session holding one
/// undispositioned user correction refuses to stop and names the turn and
/// the three disposition commands; after `fno inbox user ack` writes
/// the ledger row, the same stop passes.
#[test]
fn an_undispositioned_correction_blocks_the_stop_until_acked() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::TempDir::new().unwrap();
    let capture = dir.path().join("operator-capture");
    std::fs::create_dir_all(&capture).unwrap();
    std::env::set_var("FNO_OPERATOR_CAPTURE_DIR", &capture);
    std::env::set_var("FNO_AGENT_HOME", dir.path().join("home"));
    let home = crate::paths::AgentsHome::from_env();

    // A managed project: `chosen` answers On, so the gate blocks on any
    // undispositioned correction, not only one about fno itself.
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(
        dir.path().join(".fno").join("config.toml"),
        "[project]\nid = \"demo\"\n",
    )
    .unwrap();

    // One queued user turn that reads as a correction.
    let transcript = dir.path().join("sess-gate.jsonl");
    let row = serde_json::json!({
        "type": "user",
        "uuid": "u-corr-1",
        "timestamp": "2026-09-06T21:00:00.000Z",
        "message": {"role": "user", "content": "no, use the other branch"}
    });
    std::fs::write(&transcript, format!("{row}\n")).unwrap();

    let fire = collect_fire(
        "sess-gate",
        &transcript.display().to_string(),
        None,
        "turn-1".to_string(),
        None,
    );
    // fno has no part in this session yet: the gate opens no transcript and
    // keeps none of the person's words.
    assert!(correction_gate(dir.path(), &fire).is_none());
    assert_eq!(std::fs::read_dir(&capture).unwrap().count(), 0);
    crate::join_marker::write_marker(home.root(), "claude", "sess-gate", "spawn").unwrap();
    let blocked = correction_gate(dir.path(), &fire).expect("the gate must refuse");
    assert!(blocked.contains("u-corr-1"), "message: {blocked}");
    assert!(blocked.contains("correct"), "message: {blocked}");
    assert!(
        blocked.contains("fno backlog idea --source-kind operator_request"),
        "message: {blocked}"
    );
    assert!(
        blocked.contains("fno backlog capture add"),
        "message: {blocked}"
    );
    assert!(
        blocked.contains("fno inbox decisions set"),
        "message: {blocked}"
    );
    assert!(
        blocked.contains("fno inbox user ack u-corr-1"),
        "message: {blocked}"
    );

    // The ack the refusal names clears the gate: the same stop passes.
    crate::operator_turns::ack_turn(
        &home,
        &capture,
        "sess-gate",
        "u-corr-1",
        "nothing",
        "chatter, no product change",
    )
    .expect("the ack write lands");
    assert!(
        correction_gate(dir.path(), &fire).is_none(),
        "the acked turn must not block the next stop"
    );

    std::env::remove_var("FNO_OPERATOR_CAPTURE_DIR");
    std::env::remove_var("FNO_AGENT_HOME");
}

/// A request-shaped turn blocks with the same refusal; questions,
/// approvals and machine envelopes never trip the gate.
#[test]
fn the_gate_reads_requests_and_leaves_questions_and_approvals_alone() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::TempDir::new().unwrap();
    let capture = dir.path().join("operator-capture");
    std::fs::create_dir_all(&capture).unwrap();
    std::env::set_var("FNO_OPERATOR_CAPTURE_DIR", &capture);
    std::env::set_var("FNO_AGENT_HOME", dir.path().join("home"));
    let home = crate::paths::AgentsHome::from_env();

    // A managed project: `chosen` answers On, so the gate blocks on any
    // undispositioned correction or request, not only one about fno itself.
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(
        dir.path().join(".fno").join("config.toml"),
        "[project]\nid = \"demo\"\n",
    )
    .unwrap();

    // A request: the motivating shape the corpus rule missed.
    let transcript = dir.path().join("sess-req.jsonl");
    let rows = [serde_json::json!({
        "type": "user",
        "uuid": "u-req-1",
        "timestamp": "2026-09-06T21:00:00.000Z",
        "message": {"role": "user",
            "content": "stop reporting perceived GitHub rate limits; GraphQL and the App exist"}
    })];
    let body = rows
        .iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&transcript, body).unwrap();
    let fire = collect_fire(
        "sess-req",
        &transcript.display().to_string(),
        None,
        "turn-1".to_string(),
        None,
    );
    for sid in ["sess-req", "sess-chatter"] {
        crate::join_marker::write_marker(home.root(), "claude", sid, "spawn").unwrap();
    }
    let blocked = correction_gate(dir.path(), &fire).expect("a request must refuse");
    assert!(blocked.contains("u-req-1"), "message: {blocked}");
    assert!(blocked.contains("request"), "message: {blocked}");
    crate::operator_turns::ack_turn(&home, &capture, "sess-req", "u-req-1", "nothing", "").unwrap();
    assert!(correction_gate(dir.path(), &fire).is_none());

    // A question and an approval queue as user turns but read as neither
    // a correction nor a request, so the gate stays shut for them.
    let transcript = dir.path().join("sess-chatter.jsonl");
    let rows = [
        serde_json::json!({
            "type": "user", "uuid": "u-q-1",
            "timestamp": "2026-09-06T21:00:00.000Z",
            "message": {"role": "user", "content": "status on your nodes?"}
        }),
        serde_json::json!({
            "type": "user", "uuid": "u-ok-1",
            "timestamp": "2026-09-06T21:05:00.000Z",
            "message": {"role": "user", "content": "looks good, ship it"}
        }),
    ];
    let body = rows
        .iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&transcript, body).unwrap();
    let fire = collect_fire(
        "sess-chatter",
        &transcript.display().to_string(),
        None,
        "turn-1".to_string(),
        None,
    );
    assert!(
        correction_gate(dir.path(), &fire).is_none(),
        "chatter must not refuse the stop"
    );

    std::env::remove_var("FNO_OPERATOR_CAPTURE_DIR");
    std::env::remove_var("FNO_AGENT_HOME");
}

/// Outside a tracked project and outside a governed session, the gate
/// blocks only on a queued turn that reads as a correction of fno itself,
/// and that refusal drops the order to file a node (AC3-ERR, AC3-UI).
#[test]
fn an_untracked_project_blocks_only_on_a_turn_about_fno() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::TempDir::new().unwrap();
    let capture = dir.path().join("operator-capture");
    std::fs::create_dir_all(&capture).unwrap();
    std::env::set_var("FNO_OPERATOR_CAPTURE_DIR", &capture);
    std::env::set_var("FNO_AGENT_HOME", dir.path().join("home"));

    let home = crate::paths::AgentsHome::from_env();
    let write_turn = |name: &str, uuid: &str, text: &str| -> PathBuf {
        let sid = name.trim_end_matches(".jsonl");
        crate::join_marker::write_marker(home.root(), "claude", sid, "spawn").unwrap();
        let transcript = dir.path().join(name);
        let row = serde_json::json!({
            "type": "user",
            "uuid": uuid,
            "timestamp": "2026-09-06T21:00:00.000Z",
            "message": {"role": "user", "content": text}
        });
        std::fs::write(&transcript, format!("{row}\n")).unwrap();
        transcript
    };

    // An ordinary request, no project chosen: the gate stays silent.
    let transcript = write_turn(
        "sess-plain.jsonl",
        "u-plain-1",
        "Fix the rounding in total() and add a test.",
    );
    let fire = collect_fire(
        "sess-plain",
        &transcript.display().to_string(),
        None,
        "turn-1".to_string(),
        None,
    );
    assert!(
        correction_gate(dir.path(), &fire).is_none(),
        "an ordinary request stays silent outside a tracked project"
    );

    // Turns that name fno but never as a correction of fno itself.
    for (name, uuid, text) in [
        (
            "sess-mail.jsonl",
            "u-mail-1",
            "Use fno mail to tell r2d2 the build is green.",
        ),
        ("sess-readme.jsonl", "u-readme-1", "Add fno to the README."),
        (
            "sess-footnote.jsonl",
            "u-footnote-1",
            "Add a footnote to the report.",
        ),
    ] {
        let transcript = write_turn(name, uuid, text);
        let fire = collect_fire(
            name.trim_end_matches(".jsonl"),
            &transcript.display().to_string(),
            None,
            "turn-1".to_string(),
            None,
        );
        assert!(
            correction_gate(dir.path(), &fire).is_none(),
            "{text:?} must not read as a correction of fno itself"
        );
    }

    // A turn that reads as a correction of fno itself still blocks, and the
    // refusal offers the three exits instead of ordering a filing.
    let transcript = write_turn(
        "sess-about-fno.jsonl",
        "u-fno-1",
        "No, fno should never file a node without asking.",
    );
    let fire = collect_fire(
        "sess-about-fno",
        &transcript.display().to_string(),
        None,
        "turn-1".to_string(),
        None,
    );
    let blocked = correction_gate(dir.path(), &fire).expect("a correction of fno still blocks");
    assert!(blocked.contains("u-fno-1"), "message: {blocked}");
    assert!(!blocked.contains("fno backlog idea"), "message: {blocked}");
    assert!(blocked.contains("--outcome nothing"), "message: {blocked}");
    assert!(
        blocked.contains("fno inbox decisions set"),
        "message: {blocked}"
    );

    std::env::remove_var("FNO_OPERATOR_CAPTURE_DIR");
    std::env::remove_var("FNO_AGENT_HOME");
}

#[test]
fn detect_harness_prefers_codex_when_a_claude_shell_env_var_rides_along() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _codex = crate::claims::EnvVarGuard::set("CODEX_THREAD_ID", "codex-thread-1");
    // A codex process started from inside a claude shell inherits this one
    // too: both markers present, no claude transcript to corroborate it.
    let _claude = crate::claims::EnvVarGuard::set("CLAUDE_CODE_SESSION_ID", "claude-sess-1");
    let _gemini = crate::claims::EnvVarGuard::unset("GEMINI_SESSION_ID");
    let _fno_harness = crate::claims::EnvVarGuard::unset("FNO_HARNESS");
    assert_eq!(
        detect_harness("", false),
        Some("codex".to_string()),
        "codex's own thread id must settle it, not read as two disagreeing markers"
    );
}
