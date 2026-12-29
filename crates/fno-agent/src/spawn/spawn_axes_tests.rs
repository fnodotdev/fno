use super::*;
use serde_json::json;

fn decide_map(payload: Value) -> Map<String, Value> {
    decide(&payload)
        .as_object()
        .cloned()
        .expect("decision is an object")
}

#[test]
fn fleet_pane_mode_answers_explicit_config_builtin_or_none() {
    let cfg = || Some("default".to_string());
    // An explicit ask wins; the config read never fires.
    assert_eq!(
        fleet_pane_mode_decided(Some(" plan "), Some("u"), cfg),
        Some("plan".to_string())
    );
    // A fleet spawn (fno_id present) rides the operator default...
    assert_eq!(
        fleet_pane_mode_decided(None, Some("u"), cfg),
        Some("default".to_string())
    );
    // ...else fno's builtin unattended answer.
    assert_eq!(
        fleet_pane_mode_decided(None, Some("u"), || None),
        Some(crate::backlog::advance_dispatch::SPAWN_PERMISSION_BUILTIN.to_string())
    );
    // Bare footnote sends no fno_id: no mode, the user's settings decide.
    assert_eq!(fleet_pane_mode_decided(None, None, cfg), None);
    assert_eq!(fleet_pane_mode_decided(None, Some(""), cfg), None);
}

#[test]
fn reentry_mechanism_answers_the_plan_mechanism() {
    // AC6-HP (Rust half): the field answers the resolver's mechanism, or
    // a refusal shaped so Python's respawn_ok can only say false.
    let _root = crate::paths::DeclaredRoot::declare("reentry_mechanism_decide");
    let refused = reentry_mechanism_decide(&json!({"name": "no-such-row"}));
    assert!(refused.get("refused").is_some(), "{refused}");
    assert!(refused.get("mechanism").is_none());
    // An unnamed row refuses the same shape - never a mechanism.
    let unnamed = reentry_mechanism_decide(&json!({}));
    assert!(unnamed.get("refused").is_some(), "{unnamed}");

    let home = crate::paths::AgentsHome::from_env();
    std::fs::create_dir_all(home.root()).unwrap();
    let uuid = "12345678-cccc-dddd-eeee-ffff00001111";
    crate::wake_name::record_at(
        &home.root().join("wake_names.json"),
        uuid,
        &crate::wake_name::Carried::named("t-recorded"),
        1,
    )
    .unwrap();
    crate::state::update_registry(&home.registry_json(), |registry| {
        registry.entries.push(crate::state::RegistryEntry {
            name: "12345678".into(),
            harness: Some("claude".into()),
            harness_session_id: Some(uuid.into()),
            ..Default::default()
        });
    })
    .unwrap();
    let wake = wake_name_decide(&json!({"session_id": uuid}));
    assert_eq!(
        wake.pointer("/name").and_then(Value::as_str),
        Some("t-recorded")
    );
}

#[test]
fn route_skips_with_the_grid_reason_before_the_model_read() {
    let out = decide_map(json!({
        "route": {"value": "zai/glm", "rung": "agents.defaults"},
        "grid_candidate_present": true,
        "slot_chain": ["slot skip agents.profiles.target.lanes[0] capacity=low"],
    }));
    assert_eq!(out["inject"], json!([]));
    let msg = out["messages"][0].as_str().unwrap();
    assert!(msg.starts_with("fno agent spawn: route skipped (the capacity grid chose a lane ("));
    assert_eq!(
        out["suppressed"][0][3],
        "the capacity grid chose a lane (slot skip agents.profiles.target.lanes[0] capacity=low)"
    );
}

#[test]
fn claude_account_injects_and_non_claude_skips_by_name() {
    let out = decide_map(json!({
        "account": {"value": "readyrule", "rung": "agents.defaults"},
        "prov": "claude",
    }));
    assert_eq!(out["inject"], json!([["--account", "readyrule"]]));
    let out = decide_map(json!({
        "account": {"value": "readyrule", "rung": "agents.defaults"},
        "prov": "codex",
    }));
    assert_eq!(out["inject"], json!([]));
    assert!(out["messages"][0].as_str().unwrap().starts_with(
        "fno agent spawn: account skipped (accounts are claude-only, resolved provider 'codex')"
    ));
}

#[test]
fn monitor_seam_refuses_with_the_python_golden_lines() {
    // Byte-for-byte the resolve_spawn_gates receipts (spawn_defaults.py),
    // in its order: value, pane-only, claude-only.
    match monitor_seam(Some("grumpy"), "claude", "pane") {
        MonitorSeam::Refuse(line) => {
            assert_eq!(line, "--monitor must be 'happy' (got 'grumpy')")
        }
        _ => panic!("expected Refuse"),
    }
    match monitor_seam(Some("happy"), "claude", "thread") {
        MonitorSeam::Refuse(line) => assert_eq!(line, MONITOR_PANE_GOLDEN),
        _ => panic!("expected Refuse"),
    }
    match monitor_seam(Some("happy"), "codex", "pane") {
        MonitorSeam::Refuse(line) => assert_eq!(
            line,
            "--monitor happy requires the claude harness; got harness 'codex'"
        ),
        _ => panic!("expected Refuse"),
    }
    assert!(matches!(
        monitor_seam(Some("happy"), "claude", "pane"),
        MonitorSeam::Launch
    ));
    assert!(matches!(
        monitor_seam(None, "codex", "thread"),
        MonitorSeam::None
    ));
}

#[test]
fn output_format_seam_admits_only_claude_headless_json() {
    // The PR-watch shape (pr_watch/_dispatch.py) is the one admitted
    // argv; every other combination refuses with the agents/cli.py line.
    assert_eq!(
        output_format_seam(Some("json"), "claude", "headless").expect("admitted"),
        Some("json".to_string())
    );
    for (provider, substrate, value) in [
        ("claude", "headless", "text"),
        ("codex", "headless", "json"),
        ("claude", "thread", "json"),
        ("claude", "pane", "json"),
    ] {
        let err = output_format_seam(Some(value), provider, substrate)
            .expect_err("the non-PR-watch shape refuses");
        assert_eq!(err, OUTPUT_FORMAT_GOLDEN);
    }
    assert_eq!(output_format_seam(None, "codex", "thread"), Ok(None));
}

#[test]
fn insert_spawn_flag_parses_and_stores_both_flags() {
    // The typed parse beside insert_role_flag: value flags refuse a
    // missing value and store under the params keys the seam verdicts
    // read.
    let mut it = ["json".to_string()].into_iter();
    let mut params = Map::new();
    insert_spawn_flag("--output-format", &mut it, &mut params).expect("parses");
    assert_eq!(params["output_format"], json!("json"));
    let err = insert_spawn_flag(
        "--output-format",
        &mut Vec::<String>::new().into_iter(),
        &mut params,
    )
    .expect_err("a valueless flag refuses");
    assert!(err.contains("needs a value"), "{err}");
    let mut it = ["happy".to_string()].into_iter();
    insert_spawn_flag("--monitor", &mut it, &mut params).expect("parses");
    assert_eq!(params["monitor"], json!("happy"));
}

#[test]
fn monitor_and_zai_goldens_match_the_python_door() {
    // The five pinned constants (plan change 1): agents/cli.py:1559 and
    // resolve_spawn_gates' three lines, plus the zai line cli.py pins for
    // the pane lane this door never sees.
    assert_eq!(
        OUTPUT_FORMAT_GOLDEN,
        "--output-format supports only 'json' on claude headless spawns"
    );
    assert_eq!(
        MONITOR_PANE_GOLDEN,
        "--monitor happy needs --as pane; thread and headless workers do not pass \
             the happy launcher seam"
    );
    assert_eq!(
        MONITOR_CLAUDE_GOLDEN,
        "--monitor happy requires the claude harness; got harness "
    );
    assert_eq!(
        MONITOR_ZAI_GOLDEN,
        "--monitor happy currently supports only the zai provider"
    );
}
