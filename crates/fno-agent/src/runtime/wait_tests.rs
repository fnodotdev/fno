use super::*;
use serde_json::{json, Value};

/// Deserialize a `RegistryEntry` from the minimal wire shape plus overrides.
/// Building via serde (not the struct literal) keeps the fixture robust to
/// the row's many daemon-set fields and exercises the real read path.
fn entry(overrides: Value) -> RegistryEntry {
    let mut base = json!({
        "name": "a",
        "provider": "claude",
        "cwd": "/tmp",
        "created_at": "2026-01-01T00:00:00Z",
        "status": "live",
    });
    if let (Value::Object(b), Value::Object(o)) = (&mut base, overrides) {
        b.extend(o);
    }
    serde_json::from_value(base).expect("fixture deserializes")
}

// Keep the measured row inside its TTL while remaining independent of the
// wall clock used by this test.
fn live_leg(state: &str) -> Value {
    json!({
        "state": state,
        "seq": 1,
        "received_at": "2026-01-01T00:00:00Z",
        "ttl_ms": 4_000_000_000_000u64
    })
}

fn truth_probe(state: &str) -> crate::truth_probe::TruthProbe {
    crate::truth_probe::TruthProbe {
        state: state.into(),
        reachability: Some("reachable".into()),
        basis: Some("transcript".into()),
        last_activity_age_s: Some(1.0),
        last_activity_basis: None,
        last_event_at: None,
        last_message: None,
        observed_model: Value::Null,
        provider_refusal: None,
        harness_title: None,
    }
}

const NOW: u64 = 1_800_000_000; // well past any fixture stamp

#[test]
fn live_hook_maps_state_to_badge() {
    assert_eq!(
        effective_state(&entry(json!({"inside_leg": live_leg("working")})), NOW),
        (EffState::Working, "hook")
    );
    assert_eq!(
        effective_state(&entry(json!({"inside_leg": live_leg("blocked")})), NOW),
        (EffState::Blocked, "hook")
    );
    assert_eq!(
        effective_state(&entry(json!({"inside_leg": live_leg("done")})), NOW),
        (EffState::Done, "hook")
    );
}

#[test]
fn lapsed_hook_is_idle_liveness_not_screen() {
    // A hook-capable row whose report aged out drops to liveness-only; it
    // must NOT fall through to a screen verdict (per-capability arbitration).
    let e = entry(json!({
        "inside_leg": {"state": "working", "seq": 1,
                       "received_at": "2020-01-01T00:00:00Z", "ttl_ms": 1000},
        "screen_state": {"state": "blocked", "rule": "r", "seq": 1,
                         "at": "2026-01-01T00:00:00Z"},
    }));
    assert_eq!(effective_state(&e, NOW), (EffState::Idle, "liveness"));
}

// The daemon exposes the same parked-screen override as the mux.
#[test]
fn parked_prompts_override_working_hook_reports() {
    for harness in ["claude", "opencode", "codex", "agy", "pi"] {
        let e = entry(json!({
            // `harness`, not `provider`: harness_name() reads harness then
            // legacy_provider, and from_value skips the load-time backfill.
            "harness": harness,
            "inside_leg": live_leg("working"),
            "screen_state": {"state": "blocked", "rule": "question_prompt",
                             "seq": 1, "at": "2026-01-01T00:00:00Z"},
        }));
        assert_eq!(effective_state(&e, NOW), (EffState::Blocked, "screen"));
    }
}

#[test]
fn parse_target_rejects_non_targets() {
    assert_eq!(parse_target("idle"), Some(EffState::Idle));
    assert_eq!(parse_target("blocked"), Some(EffState::Blocked));
    assert_eq!(parse_target("done"), Some(EffState::Done));
    assert_eq!(parse_target("working"), None); // transient, not a goal
    assert_eq!(parse_target("bogus"), None);
}

#[tokio::test]
async fn live_claude_hook_done_with_done_truth_succeeds() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let home = AgentsHome::at(dir.path());
    state::update_registry(&home.registry_json(), |registry| {
        registry.entries.push(entry(json!({
            "harness": "claude",
            "harness_session_id": "claude-session",
            "inside_leg": live_leg("done"),
        })));
    })
    .expect("registry fixture writes");

    let args = vec![
        "--agent".to_string(),
        "a".to_string(),
        "--state".to_string(),
        "done".to_string(),
        "--timeout-ms".to_string(),
        "50".to_string(),
        "--json".to_string(),
    ];
    let probes = std::sync::atomic::AtomicUsize::new(0);
    let result = run_wait_with_probe(&args, &home, |handle| {
        assert_eq!(handle, "claude-session");
        probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(truth_probe("done"))
    })
    .await;
    assert_eq!(result, 0);
    assert_eq!(probes.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn timed_truth_probe_receives_only_remaining_wait_budget() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let home = AgentsHome::at(dir.path());
    state::update_registry(&home.registry_json(), |registry| {
        registry.entries.push(entry(json!({
            "harness": "claude",
            "harness_session_id": "claude-session",
            "inside_leg": live_leg("done"),
        })));
    })
    .expect("registry fixture writes");

    let args = vec![
        "--agent".to_string(),
        "a".to_string(),
        "--state".to_string(),
        "done".to_string(),
        "--timeout-ms".to_string(),
        "50".to_string(),
    ];
    let observed_budget = std::sync::Mutex::new(None);
    let result = run_wait_with_timed_probe(&args, &home, |_handle, timeout| {
        *observed_budget.lock().expect("budget lock") = Some(timeout);
        None
    })
    .await;
    assert_eq!(result, WAIT_TIMEOUT_EXIT);
    assert!(
        observed_budget
            .lock()
            .expect("budget lock")
            .expect("probe was called")
            <= Duration::from_millis(50)
    );
}

#[tokio::test]
async fn live_claude_hook_done_requires_done_transcript_state() {
    for transcript_state in ["working", "watching", "your-move", "stalled", "unknown", ""] {
        let dir = tempfile::tempdir().expect("tmpdir");
        let home = AgentsHome::at(dir.path());
        state::update_registry(&home.registry_json(), |registry| {
            registry.entries.push(entry(json!({
                "harness": "claude",
                "harness_session_id": "claude-session",
                "inside_leg": live_leg("done"),
            })));
        })
        .expect("registry fixture writes");

        let args = vec![
            "--agent".to_string(),
            "a".to_string(),
            "--state".to_string(),
            "done".to_string(),
            "--timeout-ms".to_string(),
            "50".to_string(),
        ];
        let result =
            run_wait_with_probe(&args, &home, |_handle| Some(truth_probe(transcript_state))).await;
        assert_eq!(
            result, WAIT_TIMEOUT_EXIT,
            "transcript state {transcript_state:?}"
        );
    }
}

#[tokio::test]
async fn live_claude_hook_done_probe_failure_stays_pending() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let home = AgentsHome::at(dir.path());
    state::update_registry(&home.registry_json(), |registry| {
        registry.entries.push(entry(json!({
            "harness": "claude",
            "harness_session_id": "claude-session",
            "inside_leg": live_leg("done"),
        })));
    })
    .expect("registry fixture writes");

    let args = vec![
        "--agent".to_string(),
        "a".to_string(),
        "--state".to_string(),
        "done".to_string(),
        "--timeout-ms".to_string(),
        "50".to_string(),
    ];
    let result = run_wait_with_probe(&args, &home, |_handle| None).await;
    assert_eq!(result, WAIT_TIMEOUT_EXIT);
}
