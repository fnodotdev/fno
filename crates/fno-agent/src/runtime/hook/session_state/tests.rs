//! The session-state contracts, ported from the three shell suites the
//! entry replaces (blocked/report, markers/pin, picker): every case guards
//! the same contract here, against the implementation itself.

use super::*;
use crate::hook::adapter;
use serde_json::json;
use std::path::PathBuf;

/// The env-pinned tests share one process env with every other env-using
/// test in the binary, so they serialize on the crate's shared lock, not a
/// private one (a private lock let these mutations race hook::stop's).
fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// The wiring a row's session_state audit declares; every call site here
/// tests a supported row, so a missing wiring is the failure.
fn job(name: &str) -> crate::harness_capabilities::HookWiring {
    crate::harness_capabilities::HarnessContract::packaged()
        .unwrap()
        .hook_job(name, "session_state")
        .unwrap()
        .wiring
        .clone()
        .unwrap()
}

fn claude_job() -> crate::harness_capabilities::HookWiring {
    job("claude")
}

fn ev(event: &str, extra: serde_json::Value) -> adapter::HookEvent {
    let mut payload = json!({"session_id": "sess-1", "hook_event_name": event});
    let obj = payload.as_object_mut().unwrap();
    if let serde_json::Value::Object(extra) = extra {
        for (k, v) in extra {
            obj.insert(k, v);
        }
    }
    adapter::normalize("claude", event, &payload)
}

// --- the state decision (the blocked/report side) ---

/// The row map is the data: claude wires its four events with
/// PermissionRequest as its blocked producer, and its Notification still
/// reports blocked for the sandboxed network prompt, which fires no
/// PermissionRequest. Codex wires three plus PermissionRequest, with the
/// screen backstop kept for `request_user_input`; a goal-leg PreToolUse decides
/// working (a continuation is a user-role row, so UserPromptSubmit never
/// fires - the tool calls are the only signal).
#[test]
fn the_row_map_wires_claude_and_codex() {
    let claude = claude_job();
    assert_eq!(claude.blocked, "PermissionRequest");
    assert!(claude.screen_backstop);
    for event in ["PermissionRequest", "Notification"] {
        let parked = decide(
            &claude,
            &ev(event, json!({"tool_name": "Bash", "message": "run rm"})),
        )
        .unwrap();
        assert_eq!(
            (parked.state, parked.reason.as_str()),
            ("blocked", "run rm"),
            "{event}"
        );
    }
    for (event, word) in [
        ("UserPromptSubmit", "working"),
        ("PreToolUse", "working"),
        ("Stop", "done"),
        ("PostModelSwitch", "model"),
    ] {
        assert_eq!(claude.events.get(event).map(String::as_str), Some(word));
    }
    // An approved tool clears blocked when it ends, and an answered picker's
    // PostToolUse reads working, not asking.
    for tool in ["Bash", "AskUserQuestion"] {
        let after = decide(&claude, &ev("PostToolUse", json!({"tool_name": tool}))).unwrap();
        assert_eq!(after.state, "working", "{tool}");
    }
    let codex = job("codex");
    assert_eq!(codex.blocked, "PermissionRequest");
    assert!(codex.screen_backstop);
    assert!(crate::harness_capabilities::session_state_names_no_blocked_producer("codex"));
    assert_eq!(
        codex.events.get("PreToolUse").map(String::as_str),
        Some("working")
    );
    assert_eq!(codex.events.get("Stop").map(String::as_str), Some("done"));
    assert_eq!(codex.events.get("PostModelSwitch"), None);
    let goal = decide(
        &codex,
        &adapter::normalize(
            "codex",
            "PreToolUse",
            &json!({"session_id": "0f0e1d2c-3b4a-4958-8675-3092f4c1b2a3", "tool_name": "Bash"}),
        ),
    )
    .unwrap();
    assert_eq!(goal.state, "working");
    // An unwired event decides nothing.
    assert_eq!(decide(&claude, &ev("PreCompact", json!({}))), None);
}

/// omp parks blocked on tool_approval_requested (pushed as Notification) and
/// reads working again at tool_approval_resolved (pushed as PostToolUse); pi
/// has no approval event, so its row stays unwired for blocked.
#[test]
fn omp_blocks_on_its_approval_event_and_pi_does_not() {
    let omp = job("omp");
    assert_eq!(omp.blocked, "Notification");
    let parked = decide(
        &omp,
        &adapter::normalize(
            "omp",
            "Notification",
            &json!({"session_id": "s", "tool_name": "bash", "message": "approval requested: bash"}),
        ),
    )
    .unwrap();
    assert_eq!(
        (parked.state, parked.reason.as_str()),
        ("blocked", "approval requested: bash")
    );
    let resolved = decide(&omp, &ev("PostToolUse", json!({"tool_name": "bash"}))).unwrap();
    assert_eq!(resolved.state, "working");
    assert!(crate::harness_capabilities::session_state_names_no_blocked_producer("pi"));
}

// --- the transition gate (the 120 s record) ---

fn runtime_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fno-ss-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

// --- the marker identity gate (ancestry verdict + v1 first-writer fallback) ---

fn set_pane_env(pane: &str, epoch: &str, server: &str, rt: &std::path::Path) {
    std::env::set_var("FNO_PANE", pane);
    std::env::set_var("FNO_PANE_EPOCH", epoch);
    std::env::set_var("FNO_SERVER", server);
    std::env::set_var("XDG_RUNTIME_DIR", rt);
}

fn clear_pane_env() {
    for k in [
        "FNO_PANE",
        "FNO_PANE_EPOCH",
        "FNO_SERVER",
        "FNO_SESSION",
        "XDG_RUNTIME_DIR",
    ] {
        std::env::remove_var(k);
    }
}

/// mT9: a path-traversal FNO_SESSION is sanitized so the pin (and the gate
/// record) never escapes the rendezvous dir.
#[test]
fn a_traversal_server_name_stays_in_the_pin_dir() {
    let _g = env_lock();
    let rt = runtime_dir("traversal");
    set_pane_env("9", "9000", "", &rt);
    // An empty census sends the gate to the v1 latch, whose sanitization
    // this test pins; the ancestry path needs a census to answer at all.
    crate::spawn_context::set_test_ancestry_table(Some(std::collections::BTreeMap::new()));
    std::env::remove_var("FNO_SERVER");
    std::env::set_var("FNO_SESSION", "../../escape");
    assert!(is_pane_host("h"));
    let escaped = std::fs::read_dir(&rt)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("escape-")
                || n.contains("-escape")
                || n.contains("fno-turn-pins-") && n.contains("..")
        });
    assert!(!escaped, "a pin escaped the rendezvous dir: {escaped}");
    crate::spawn_context::set_test_ancestry_table(None);
    clear_pane_env();
    let _ = std::fs::remove_dir_all(&rt);
}

// --- the stop gate's block report ---

/// A blocked stop reports working for the session and marks the gate record,
/// so the leg's first PreToolUse working fire collapses as the duplicate it
/// is. A footnote-harness session stays out of the row's way (the shim's one
/// policy line), and an empty id reports nothing.
#[test]
fn the_stop_gate_block_report_sends_working_and_marks_the_record() {
    let _g = env_lock();
    let rt = runtime_dir("stopgate-report");
    let home = rt.join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("XDG_RUNTIME_DIR", &rt);
    // No daemon socket under this root: the send answers DaemonNotRunning,
    // which the fire-and-forget contract treats as delivered and marks.
    let saved_agents_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &home);
    let saved_harness_name = std::env::var_os("FNO_HARNESS_NAME");
    std::env::remove_var("FNO_HARNESS_NAME");
    report_working("sess-blocked");
    let record =
        std::fs::read_to_string(runtime_pin_dir().unwrap().join("state-sess-blocked")).unwrap();
    assert!(record.starts_with("working "), "{record}");
    std::env::set_var("FNO_HARNESS_NAME", "footnote");
    report_working("sess-footnote");
    assert!(!runtime_pin_dir()
        .unwrap()
        .join("state-sess-footnote")
        .exists());
    report_working("");
    match saved_agents_home {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match saved_harness_name {
        Some(v) => std::env::set_var("FNO_HARNESS_NAME", v),
        None => std::env::remove_var("FNO_HARNESS_NAME"),
    }
    std::env::remove_var("XDG_RUNTIME_DIR");
    let _ = std::fs::remove_dir_all(&rt);
}

/// A session nobody pointed at fno leaves no transition record and sends no
/// report. The same fire from a joined session, or a spawned worker, reports.
#[test]
fn a_session_outside_fno_reports_nothing_until_it_joins() {
    let _g = env_lock();
    let rt = runtime_dir("foreign-session");
    let home = rt.join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("XDG_RUNTIME_DIR", &rt);
    let saved_agents_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &home);
    let saved_self = std::env::var_os("FNO_AGENT_SELF");
    std::env::remove_var("FNO_AGENT_SELF");
    let saved_harness_name = std::env::var_os("FNO_HARNESS_NAME");
    std::env::remove_var("FNO_HARNESS_NAME");
    let record = |sid: &str| runtime_pin_dir().unwrap().join(format!("state-{sid}"));
    let fire = |sid: &str| {
        process(
            "claude",
            "PermissionRequest",
            &json!({"session_id": sid, "hook_event_name": "PermissionRequest"}),
        )
    };

    fire("sess-foreign");
    assert!(
        !record("sess-foreign").exists(),
        "an unjoined session reported"
    );

    crate::join_marker::write_marker(&home, "claude", "sess-joined", "command").unwrap();
    fire("sess-joined");
    assert!(
        record("sess-joined").exists(),
        "a joined session did not report"
    );

    std::env::set_var("FNO_AGENT_SELF", "worker-1");
    fire("sess-worker");
    assert!(
        record("sess-worker").exists(),
        "a spawned worker did not report"
    );

    for (key, saved) in [
        ("FNO_AGENT_HOME", saved_agents_home),
        ("FNO_AGENT_SELF", saved_self),
        ("FNO_HARNESS_NAME", saved_harness_name),
    ] {
        match saved {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
    std::env::remove_var("XDG_RUNTIME_DIR");
    let _ = std::fs::remove_dir_all(&rt);
}

/// The turn end on a harness with no `hook stop` (pi here; agy, opencode and
/// omp share the door) shortens a live conversation hold to the grace, the
/// same point a claude Stop does. A working fire leaves it alone.
#[test]
fn a_done_fire_shortens_the_conversation_hold_to_the_grace() {
    const SID: &str = "dddddddd-1111-2222-3333-444455556666";
    crate::mail_hold::tests::with_hold_env(|dir| {
        let saved: Vec<_> = ["XDG_RUNTIME_DIR", "FNO_PANE"]
            .iter()
            .map(|k| (*k, std::env::var_os(k)))
            .collect();
        std::env::set_var("XDG_RUNTIME_DIR", dir);
        std::env::remove_var("FNO_PANE");
        crate::mail_hold::tests::write_registry(
            dir,
            json!([crate::mail_hold::tests::registry_row("worker", SID)]),
        );
        crate::mail_hold::arm_conversation(SID);
        // The conversation hold's end, or None when no conversation hold is live.
        #[derive(serde::Deserialize)]
        struct Status {
            conversation: bool,
            clock_until: Option<String>,
        }
        let until = || {
            let status: Status =
                serde_json::from_value(crate::mail_hold::self_status(SID).ok()?).ok()?;
            status.conversation.then_some(())?;
            chrono::DateTime::parse_from_rfc3339(&status.clock_until?).ok()
        };
        let armed = until();
        let payload = json!({"session_id": SID});
        process("pi", "PreToolUse", &payload);
        let after_working = until();
        process("pi", "Stop", &payload);
        let after_done = until();
        let grace = chrono::Utc::now() + chrono::Duration::seconds(crate::mail_hold::GRACE_S + 1);
        // Restore before asserting, so a failed assert cannot leak the env.
        for (k, v) in saved {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        assert!(armed.is_some(), "the arm writes a conversation hold");
        assert_eq!(
            after_working, armed,
            "a working fire never shortens the hold"
        );
        assert!(
            after_done.is_some_and(|t| t <= grace),
            "the turn end shortens the hold to the grace: {after_done:?}"
        );
    });
}
