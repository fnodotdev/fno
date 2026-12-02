use super::*;

#[test]
fn attended_composer_never_pasted() {
    // The operator watched a check-in type `/rename valentina` into their
    // live composer, detached, while the beat printed not-confirmed. An
    // attended session now reads the titled line in the beat; the paste
    // fires only when the harness marks the session unattended, and the
    // registry label never moves.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        serde_json::json!({"schema_version": 4, "agents": [
            {"name": "valentina", "status": "live", "role_scope": "fno",
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "s-granted", "harness_title": "old title",
             "created_at": "2026-11-10T06:21:00Z"}
        ]})
        .to_string(),
    );
    let _home = crate::claims::EnvVarGuard::set(
        crate::paths::HOME_ENV,
        agents.display().to_string().as_str(),
    );
    let _attend = crate::claims::EnvVarGuard::unset("CLAUDE_CODE_SESSION_ATTENDED");
    let _hn = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "claude");
    let _hsid = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", "s-granted");
    let _attest = crate::claims::EnvVarGuard::set("CLAUDE_CODE_SESSION_ID", "s-granted");
    let line = rename_harness_title_for_team("fno").expect("the attended arm answers");
    assert_eq!(
        line.as_deref(),
        Some("this session is now titled valentina"),
        "{line:?}"
    );
}
