use super::*;

/// The walk passes over a lane the spawn gate would refuse, and only that
/// lane. zcode declares no loop extension, codex closes its own loop.
#[test]
fn a_lane_that_cannot_close_the_loop_is_named_for_looping_commands_only() {
    assert!(lane_cannot_loop("zcode", "target"));
    assert!(!lane_cannot_loop("zcode", "think"));
    assert!(!lane_cannot_loop("codex", "target"));
    assert!(!lane_cannot_loop("opencode", "target"));
    assert!(!lane_cannot_loop("no-such-harness", "target"));
}

#[test]
fn capabilities_json_carries_the_header_and_the_harness_table() {
    let out = capabilities_json("codex").expect("codex is a declared harness");
    assert_eq!(out["harness"], "codex");
    assert!(out["map_version"].is_u64());
    // AC2-HP: the four fields the agent scripts read survive the port.
    assert_eq!(out["command_surface"], "codex-skill");
    assert!(out["keeper"].is_null());
    assert_eq!(
        out["resume_strategy"]["forms"]["interactive_attach"]["tokens"],
        serde_json::json!(["codex", "resume", "{session_id}", "--remote", "unix://"])
    );
}

#[test]
fn capabilities_unknown_harness_names_the_name_and_the_declared_list() {
    let err = capabilities_json("nosuch").unwrap_err();
    assert!(err.contains("nosuch"));
    assert!(err.contains("claude"));
    assert!(err.contains("knows:"));
}

#[test]
fn target_family_answers_family_then_other_and_always_exits_zero() {
    // AC3-HP: a /target-family message reads family; prose reads other.
    let family = run_target_family(&["--message".to_string(), "/fno:target x-1".to_string()]);
    assert_eq!(family, 0);
    let other = run_target_family(&["--message".to_string(), "hello".to_string()]);
    assert_eq!(other, 0);
    assert!(is_target_family("/fno:target x-1"));
    assert!(!is_target_family("hello"));
}

#[test]
fn grok_native_with_an_absent_probe_refuses_and_names_the_fix() {
    let refusal = loop_gate_refusal("grok", "native", "", "/fno:target x-1", || {
        Some(Err("absent: no enabled fno plugin with hooks".to_string()))
    })
    .expect("an absent plugin must refuse");
    assert!(refusal.contains("grok"));
    assert!(refusal.contains("fno config plugin install grok"));
    assert!(refusal.contains("absent"));
    assert!(refusal.contains("never stop"));
}

#[test]
fn a_native_row_with_a_reachable_probe_admits() {
    // claude carries a native row in the packaged table, so the native
    // arm's readiness legs admit; the probe passing is the row-agnostic
    // half of the contract (grok's row will consume it when its hooks
    // are proven on the wire).
    assert_eq!(
        loop_gate_refusal("claude", "native", "", "/fno:target x-1", || Some(Ok(()))),
        None
    );
}

#[test]
fn pi_with_a_failing_probe_refuses_naming_the_setup_fix() {
    let refusal = loop_gate_refusal(
        "pi",
        "extension",
        "cli/src/fno/setup/assets/pi/footnote.ts",
        "/fno:target x-1",
        || {
            Some(Err(
                "pi extension /p/footnote.ts is absent or stale".to_string()
            ))
        },
    )
    .expect("a missing pi extension must refuse");
    assert!(refusal.contains("fno config plugin install pi"));
    assert!(refusal.contains("pi extension /p/footnote.ts is absent or stale"));
}

#[test]
fn an_extension_row_with_an_empty_artifact_names_the_unwritten_extension() {
    let refusal = loop_gate_refusal("cursor-agent", "extension", "", "/fno:target x-1", || {
        panic!("no probe runs for an empty artifact")
    })
    .expect("an unwritten extension must refuse");
    assert!(refusal.contains("has not written yet"));
}
