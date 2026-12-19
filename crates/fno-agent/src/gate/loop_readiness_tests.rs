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
    let linked = stop_leg_from_events(&events, "claude", "new-2", &["old-1".to_string()]);
    assert!(linked.state.is_ready());
    let unlinked = stop_leg_from_events(&events, "claude", "new-2", &[]);
    assert_eq!(unlinked.state, LegState::Blocked);
    let reason = unlinked.reason.as_deref().unwrap_or_default();
    assert!(reason.contains("session-hook-unobserved"));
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
