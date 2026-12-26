use super::*;

fn row(name: &str) -> RegistryEntry {
    RegistryEntry {
        name: name.to_string(),
        ..Default::default()
    }
}

#[test]
fn every_role_effect_keys_on_one_session_id() {
    // A fallback-id row (no harness session yet) keys on its short id for
    // the arm, the carry and the lock-time match alike.
    let mut r = row("candor");
    r.short_id = "c4nd".into();
    assert_eq!(holder_session(&r).as_deref(), Some("c4nd"));
    r.cc_session_id = Some("cc-1".into());
    assert_eq!(holder_session(&r).as_deref(), Some("cc-1"));
    r.harness_session_id = Some("hs-1".into());
    assert_eq!(holder_session(&r).as_deref(), Some("hs-1"));
}

#[test]
fn a_callers_stored_level_reaches_the_grant_check() {
    let verdict = |level: u32| {
        let mut lead = row("muriel");
        lead.role_scope = Some("alpha,beta".into());
        lead.role_level = Some(level);
        let calling = Calling::Agent(Box::new(lead), "s-1".into());
        grant_refusal(&calling, "gamma", &HashMap::new(), &[])
    };
    assert_eq!(verdict(0), None);
    assert!(verdict(1).unwrap().contains("neither contains nor equals"));
}

#[test]
fn a_holder_promote_over_own_scope_succeeds() {
    // Specimen 4 of the widened acceptance: the holder handing its own
    // scope over is a succession, not a refusal. One registry write
    // vacates the caller and stamps the target, so the scope is never
    // doubly ruled and never briefly unruled.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    // The scope resolver reads work.workspaces from the config at the
    // process cwd; the test pins its own cwd (nextest isolates per-test
    // processes, and the env lock serializes against other pins) with a
    // workspace that names the scope, so promote resolves it.
    std::fs::create_dir_all(tmp.path().join(".fno")).unwrap();
    std::fs::write(
        tmp.path().join(".fno/config.toml"),
        format!(
            "[work.workspaces.test]\nprojects = [{{ name = \"x-own\", path = \"{}\" }}]\n",
            tmp.path().display()
        ),
    )
    .unwrap();
    let prior_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(tmp.path()).unwrap();
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": [
            {"name": "valentina", "status": "live", "role_scope": "x-own", "role_level": 2,
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "s-v", "log_path": "s-v.jsonl",
             "created_at": "2026-11-11T00:00:00Z"},
            {"name": "lucia", "status": "live",
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "s-l", "log_path": "s-l.jsonl",
             "created_at": "2026-11-11T00:00:00Z"}
        ]})
        .to_string(),
    );
    let _home = crate::claims::EnvVarGuard::set(
        crate::paths::HOME_ENV,
        agents.display().to_string().as_str(),
    );
    let _hn = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "claude");
    let _hsid = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", "s-v");
    let _attest = crate::claims::EnvVarGuard::set("CLAUDE_CODE_SESSION_ID", "s-v");
    let _spid =
        crate::claims::EnvVarGuard::set("FNO_SESSION_PID", std::process::id().to_string().as_str());
    let _sharness = crate::claims::EnvVarGuard::set("FNO_SESSION_HARNESS", "claude");
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    let _table = crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno-agent org promote lucia --scope x-own",
        ),
        (ppid, 1, "claude --resume /t/lead.jsonl --name lead"),
        (1, 0, "launchd"),
    ]);
    let home = crate::paths::AgentsHome::from_env();
    let receipt = promote(&home, "lucia", &["x-own".to_string()])
        .expect("the holder hands its own scope over");
    assert_eq!(
        receipt
            .as_object()
            .and_then(|receipt| receipt
                .iter()
                .find(|(k, _)| k.as_str() == "succession_vacated"))
            .and_then(|(_, v)| v.as_str()),
        Some("valentina"),
        "{receipt}"
    );
    let rows = crate::state::load_registry(&home.registry_json()).unwrap();
    std::env::set_current_dir(prior_cwd).unwrap();
    let caller = rows.entries.iter().find(|r| r.name == "valentina").unwrap();
    assert_eq!(caller.role_level, None, "the caller is vacated");
    assert_eq!(caller.role_scope.as_deref(), None);
    let target = rows.entries.iter().find(|r| r.name == "lucia").unwrap();
    assert_eq!(target.role_level, Some(1), "{receipt}");
    assert_eq!(target.role_scope.as_deref(), Some("x-own"));
}

#[test]
fn a_session_cannot_promote_itself() {
    // A session already holding a role, naming itself as the promote
    // target and requesting the scope it already holds, is a hand-off to
    // nobody (target equals caller) and not a team-widen (no graph epic
    // here), so the widened acceptance never fires and the `self_edit`
    // guard in `promote` is the only thing standing between this call and
    // a session quietly re-granting its own role. Without that guard,
    // `denial` alone would be `None` (succession over an equal scope is
    // allowed) and the call would fall through to a silent self-restamp.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::create_dir_all(tmp.path().join(".fno")).unwrap();
    std::fs::write(
        tmp.path().join(".fno/config.toml"),
        format!(
            "[work.workspaces.test]\nprojects = [{{ name = \"x-own\", path = \"{}\" }}]\n",
            tmp.path().display()
        ),
    )
    .unwrap();
    let prior_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(tmp.path()).unwrap();
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": [
            {"name": "valentina", "status": "live", "role_scope": "x-own", "role_level": 2,
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "s-v", "log_path": "s-v.jsonl",
             "created_at": "2026-11-11T00:00:00Z"}
        ]})
        .to_string(),
    );
    let _home = crate::claims::EnvVarGuard::set(
        crate::paths::HOME_ENV,
        agents.display().to_string().as_str(),
    );
    let _hn = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "claude");
    let _hsid = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", "s-v");
    let _attest = crate::claims::EnvVarGuard::set("CLAUDE_CODE_SESSION_ID", "s-v");
    let _spid =
        crate::claims::EnvVarGuard::set("FNO_SESSION_PID", std::process::id().to_string().as_str());
    let _sharness = crate::claims::EnvVarGuard::set("FNO_SESSION_HARNESS", "claude");
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    let _table = crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno-agent org promote valentina --scope x-own",
        ),
        (ppid, 1, "claude --resume /t/lead.jsonl --name lead"),
        (1, 0, "launchd"),
    ]);
    let home = crate::paths::AgentsHome::from_env();
    let err = promote(&home, "valentina", &["x-own".to_string()])
        .expect_err("a session cannot role itself");
    std::env::set_current_dir(prior_cwd).unwrap();
    // No graph epic names "x-own" here, so `team_widen::resolve`'s own
    // epic-only gate answers first; either way the self-edit guard is what
    // routed this call there instead of the ordinary success path.
    assert!(
        err.contains("not an epic") || err.contains("self-edit"),
        "{err}"
    );
    let rows = crate::state::load_registry(&home.registry_json()).unwrap();
    let row = rows.entries.iter().find(|r| r.name == "valentina").unwrap();
    assert_eq!(
        row.role_level,
        Some(2),
        "the row is untouched by the refused call"
    );
}

#[test]
fn a_rebound_name_is_never_the_locked_row() {
    let mut expect = row("candor");
    expect.harness_session_id = Some("old".into());
    let mut rebound = row("candor");
    rebound.harness_session_id = Some("new".into());
    let mut rows = vec![rebound];
    assert!(locked(&mut rows, &expect).is_none());
    rows[0].harness_session_id = Some("old".into());
    assert!(locked(&mut rows, &expect).is_some());
}
