use super::*;

#[test]
fn a_leg_refuses_without_becoming_false_health() {
    let snapshot = measure(
        ReadinessLeg::unreadable("probe failed"),
        ReadinessLeg::ready(),
        ReadinessLeg::ready(),
        ReadinessLeg::ready(),
        "lead:x-0000",
    );
    let refusal = admit(snapshot).unwrap_err();
    assert!(refusal.contains("machine"));
    assert!(refusal.contains("probe failed"));

    // A restarted session passes the stop leg only through the
    // predecessor ids its own row records.
    let events = [
            r#"{"type":"context_snapshot","data":{"harness":"claude","session_id":"old-1","entry_state":"startup","measurement_complete":true}}"#,
            r#"{"type":"stop_decision","data":{"session_id":"old-1","correlation_id":"stop:old-1:1"}}"#,
        ]
        .join("\n");
    let first_turn = stop_leg_from_events(events.lines().next().unwrap(), "claude", "old-1", &[]);
    assert_eq!(first_turn.state, LegState::Blocked);
    assert!(first_turn
        .reason
        .as_deref()
        .unwrap()
        .contains("End this turn, then run `fno agent hq init` again"));
    let linked = stop_leg_from_events(&events, "claude", "new-2", &["old-1".to_string()]);
    assert!(linked.state.is_ready());
    let unlinked = stop_leg_from_events(&events, "claude", "new-2", &[]);
    assert_eq!(unlinked.state, LegState::Blocked);
    let reason = unlinked.reason.as_deref().unwrap_or_default();
    assert!(reason.contains("session-hook-unobserved"));
}

#[test]
fn ambient_session_marker_prefers_canonical_then_legacy_then_nothing() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _legacy = crate::claims::EnvVarGuard::set("CLAUDE_SESSION_ID", "legacy-sid");
    let _canon = crate::claims::EnvVarGuard::set("CLAUDE_CODE_SESSION_ID", "canon-sid");
    assert_eq!(
        ambient_session_marker("claude").as_deref(),
        Some("canon-sid"),
        "the canonical var must win over the legacy one"
    );

    let _canon = crate::claims::EnvVarGuard::unset("CLAUDE_CODE_SESSION_ID");
    assert_eq!(
        ambient_session_marker("claude").as_deref(),
        Some("legacy-sid"),
        "the legacy var must still resolve once the canonical one is unset"
    );

    let _legacy = crate::claims::EnvVarGuard::unset("CLAUDE_SESSION_ID");
    assert_eq!(
        ambient_session_marker("claude"),
        None,
        "neither var set must resolve nothing, not a stale value"
    );
}

#[test]
fn codex_machine_leg_requires_the_enabled_footnote_plugin() {
    let enabled = codex_machine_leg_from_plugin_list(
        r#"{"installed":[{"pluginId":"fno@fno","installed":true,"enabled":true}]}"#,
    );
    assert!(enabled.state.is_ready());
    let legacy = codex_machine_leg_from_plugin_list(
        r#"{"installed":[{"pluginId":"fno@footnote","installed":true,"enabled":true}]}"#,
    );
    assert!(legacy.state.is_ready());

    let missing = codex_machine_leg_from_plugin_list(r#"{"installed":[]}"#);
    assert_eq!(missing.state, LegState::Blocked);
    let reason = missing.reason.as_deref().unwrap_or_default();
    assert!(reason.contains("plugin-missing"));
    assert!(reason.contains("fno config plugin install codex"));
}

#[test]
fn codex_plugin_list_is_scoped_to_marketplace() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let bin = crate::write_exec_stub(
        dir.path(),
        "codex",
        r##"#!/bin/sh
case "$*" in *"-m fno"*) ;; *) exit 1 ;; esac
printf '%s\n' '{"installed":[{"pluginId":"fno@fno","installed":true,"enabled":true}]}'
"##,
    );
    let _codex = crate::claims::EnvVarGuard::set("FNO_CODEX_BIN", bin.to_str().unwrap());
    let leg = codex_machine_leg();
    assert_eq!(leg.state, LegState::Ready, "{leg:?}");

    let legacy_dir = tempfile::tempdir().unwrap();
    let legacy_bin = crate::write_exec_stub(
        legacy_dir.path(),
        "codex",
        r##"#!/bin/sh
case "$*" in
  *"-m fno"*) printf '%s\n' '{"installed":[]}' ;;
  *"-m footnote"*) printf '%s\n' '{"installed":[{"pluginId":"fno@footnote","installed":true,"enabled":true}]}' ;;
  *) exit 1 ;;
esac
"##,
    );
    let _legacy = crate::claims::EnvVarGuard::set("FNO_CODEX_BIN", legacy_bin.to_str().unwrap());
    let leg = codex_machine_leg();
    assert_eq!(leg.state, LegState::Ready, "{leg:?}");
}
