use super::*;
use crate::claims::test_env_lock;

/// a dead cwd (getcwd errored) falls back to an existing fallback;
/// a missing fallback degrades to the temp dir instead of handing the child
/// another missing directory.
#[test]
fn lifecycle_child_cwd_falls_back_when_getcwd_fails() {
    let fallback = std::env::temp_dir().join("x8f73-fallback");
    std::fs::create_dir_all(&fallback).unwrap();
    assert_eq!(
        lifecycle_child_cwd_from(
            Err(std::io::Error::from_raw_os_error(libc::ENOENT)),
            &fallback
        ),
        fallback
    );
    std::fs::remove_dir_all(&fallback).ok();
    // The fallback itself is gone: temp dir, never a missing path.
    let missing = Path::new("/nonexistent/x8f73");
    assert_eq!(
        lifecycle_child_cwd_from(
            Err(std::io::Error::from_raw_os_error(libc::ENOENT)),
            missing
        ),
        std::env::temp_dir()
    );
}

#[test]
fn a_healed_row_without_a_harness_refuses_as_incomplete() {
    let mut row = serde_json::json!({"name": "w1", "cwd": "/tmp"});
    let err = finish_healed_row("deadbeef", &mut row).unwrap_err();
    assert!(err.contains("incomplete row"), "{err}");
    let mut ok = serde_json::json!({"name": "w1", "harness": "codex"});
    assert!(finish_healed_row("deadbeef", &mut ok).is_ok());
}

#[test]
fn healed_bare_glm_row_gets_recovered_route() {
    // AC4-EDGE: a heal of a glm-born bare row carries the recovered
    // provider, requested_model and route onto the returned row AND the
    // registry; an Anthropic-born heal writes nothing new.
    let _guard = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let routes = dir.path().join("routes");
    std::fs::create_dir_all(&routes).unwrap();
    std::fs::write(
        routes.join("zai.json"),
        serde_json::json!({"env": {
            "ANTHROPIC_MODEL": "glm-5.3-flash[1m]",
            "ANTHROPIC_BASE_URL": "https://repro.invalid/api/anthropic",
            "ANTHROPIC_AUTH_TOKEN": "secret-token",
            "FNO_ROUTE_PROVIDER": "zai",
        }})
        .to_string(),
    )
    .unwrap();
    std::env::set_var("FNO_ROUTE_SETTINGS_DIR", &routes);
    let projects = dir.path().join("projects");
    let slug = projects.join("staged-project");
    std::fs::create_dir_all(&slug).unwrap();
    let sid = "77770014-2222-3333-4444-555555555555";
    std::fs::write(
            slug.join(format!("{sid}.jsonl")),
            r#"{"type":"attachment","attachment":{"type":"model","identity":{"modelId":"glm-5.3-flash[1m]","marketingName":null}},"type":"attachment"}"#,
        )
        .unwrap();
    let reg = dir.path().join("registry.json");
    crate::state::update_registry(&reg, |r| {
        r.entries.push(crate::state::RegistryEntry {
            name: "wk-heal".into(),
            harness: Some("claude".into()),
            harness_session_id: Some(sid.into()),
            claude_session_uuid: Some(sid.into()),
            ..Default::default()
        });
    })
    .unwrap();
    let mut row = serde_json::json!({
        "name": "wk-heal",
        "cwd": dir.path().to_string_lossy(),
        "log_path": dir.path().join("log").to_string_lossy(),
        "harness": "claude",
        "claude_session_uuid": sid,
        "harness_session_id": sid,
    });
    recover_onto_healed_row(&mut row, &reg, &projects);
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    assert_eq!(row["provider"], "zai");
    assert_eq!(row["requested_model"], "glm-5.3-flash[1m]");
    assert_eq!(row["launch_account"], "default");
    let stored = crate::state::load_registry(&reg).unwrap();
    let e = stored
        .entries
        .iter()
        .find(|e| e.harness_session_id.as_deref() == Some(sid))
        .unwrap();
    assert_eq!(e.provider.as_deref(), Some("zai"));
    assert_eq!(e.requested_model.as_deref(), Some("glm-5.3-flash[1m]"));
    assert_eq!(
        e.route_settings_path.as_deref().map(str::len) > Some(0),
        true
    );

    // An Anthropic-born transcript writes nothing new onto a bare row.
    let sid2 = "77770015-2222-3333-4444-555555555555";
    std::fs::write(
            slug.join(format!("{sid2}.jsonl")),
            r#"{"type":"attachment","attachment":{"type":"model","identity":{"modelId":"claude-opus-5","marketingName":"Opus 5"}},"type":"attachment"}"#,
        )
        .unwrap();
    let reg2 = dir.path().join("registry2.json");
    crate::state::update_registry(&reg2, |r| {
        r.entries.push(crate::state::RegistryEntry {
            name: "wk-heal2".into(),
            harness: Some("claude".into()),
            harness_session_id: Some(sid2.into()),
            ..Default::default()
        });
    })
    .unwrap();
    let mut row2 = serde_json::json!({
        "name": "wk-heal2",
        "cwd": dir.path().to_string_lossy(),
        "log_path": dir.path().join("log2").to_string_lossy(),
        "harness": "claude",
        "harness_session_id": sid2,
    });
    recover_onto_healed_row(&mut row2, &reg2, &projects);
    assert!(row2.get("provider").is_none());
    assert!(row2.get("route_settings_path").is_none());
}
