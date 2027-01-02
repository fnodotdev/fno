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
             "created_at": "t0"},
            {"name": "lucia", "status": "live",
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "s-l", "log_path": "s-l.jsonl",
             "created_at": "t0"}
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
    let receipt = promote(&home, "lucia", &["x-own".to_string()], None, false)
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
    // The fixture config carries no lead.enabled, so the grant armed no
    // manifest; the receipt notice names the exact remedy.
    assert!(
        receipt
            .pointer("/notice")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|notice| notice.contains("fno config set lead.enabled true")),
        "{receipt}"
    );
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
             "created_at": "t0"}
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
    let err = promote(&home, "valentina", &["x-own".to_string()], None, false)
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

/// What a refused promote must leave as it was, read the same way before and
/// after the call: each row's name and role fields through `load_registry`,
/// the file names under the lead manifest folder and under `retired-leads`,
/// and every agent_role_vacated event the home's event store answers with,
/// the JSONL file as the fallback read (the emitter commits to the store,
/// never the text; promote() emits only the vacate event into this home).
/// A refused call can still import
/// the store and give a seeded row its fno_id, so the home's raw bytes are
/// not comparable; the role facts are. The success test proves each facet
/// the reader can see, one assert at a time; its manifest facet stays empty
/// because the lead loop is off in that fixture.
fn role_picture(
    home: &crate::paths::AgentsHome,
    root: &std::path::Path,
    agents: &std::path::Path,
) -> String {
    let mut picture = String::new();
    match crate::state::load_registry(&home.registry_json()) {
        Ok(reg) => {
            for row in &reg.entries {
                picture.push_str(&format!(
                    "row {} level {:?} scope {:?} grantor {:?}\n",
                    row.name, row.role_level, row.role_scope, row.role_grantor
                ));
            }
        }
        Err(e) => picture.push_str(&format!("registry unreadable: {e}\n")),
    }
    let names = |dir: &std::path::Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort();
        names
    };
    // The production chain, copied from the lead_ops callers: the manifest
    // folder is space_dir(owner_cwd)/leads. A refusal never reaches the
    // manifest arm, so this read is belt and braces.
    if let Ok(manifest) = crate::lead_state::manifest_path(&crate::paths::space_dir(root), "x-own")
    {
        if let Some(dir) = manifest.parent() {
            for name in names(dir) {
                picture.push_str(&format!("manifest/ {name}\n"));
            }
        }
    }
    for name in names(&agents.join(crate::retired_lead::DIR)) {
        picture.push_str(&format!("retired/ {name}\n"));
    }
    // The emitter commits to the event store, not to the text file, so the
    // read goes through the store query and falls back to the file, the way
    // succession_txn_tests::read_events_raw reads.
    let journal = home.events_jsonl();
    let raw = match crate::event_store::query_events(&journal, &Default::default()) {
        Ok(rows) => rows
            .iter()
            .map(|r| r.line.clone())
            .collect::<Vec<_>>()
            .join("\n"),
        Err(_) => std::fs::read_to_string(&journal).unwrap_or_default(),
    };
    for line in raw.lines() {
        // promote() emits only the vacate event into this journal; the
        // agent_promoted emissions live in run_role's CLI wrapper and the
        // user-grant path, and both write the trace events path instead.
        if line.contains("agent_role_vacated") {
            picture.push_str(&format!("event {line}\n"));
        }
    }
    picture
}

#[test]
fn a_user_hands_a_role_to_a_live_session() {
    // AC1: the attended user moves a live holder's scope to another live,
    // registered session in one write. The vacated holder gets the
    // retired-lead marker and the receipt line that says to mail it.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    // The scope resolver reads work.workspaces from the config at the
    // process cwd; the test pins its own cwd (the env lock serializes
    // against other pins) with a workspace that names the scope, so promote
    // resolves it.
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
             "created_at": "t0"},
            {"name": "lucia", "status": "live",
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "s-l", "log_path": "s-l.jsonl",
             "created_at": "t0"}
        ]})
        .to_string(),
    );
    let _home = crate::claims::EnvVarGuard::set(
        crate::paths::HOME_ENV,
        agents.display().to_string().as_str(),
    );
    let _machine_home = crate::claims::EnvVarGuard::set("HOME", tmp.path().to_str().unwrap());
    let _scrub: Vec<_> = crate::claims::AMBIENT_IDENTITY_NAMES
        .iter()
        .copied()
        .chain(["FNO_SESSION_PID", "FNO_SESSION_HARNESS"])
        .map(crate::claims::EnvVarGuard::unset)
        .collect();
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    let _table = crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno-agent hq promote lucia --scope x-own --hand-off-from valentina",
        ),
        (ppid, 1, "-zsh"),
        (1, 0, "launchd"),
    ]);
    let _tty = {
        crate::claims::set_test_stdin_tty(Some(true));
        crate::claims::proof_tests::TtyGuard
    };
    let home = crate::paths::AgentsHome::from_env();
    let receipt = promote(
        &home,
        "lucia",
        &["x-own".to_string()],
        Some("valentina"),
        false,
    )
    .expect("the user hands a live holder's scope to a live session");
    std::env::set_current_dir(prior_cwd).unwrap();
    assert_eq!(
        receipt.get("succession_vacated").and_then(Value::as_str),
        Some("valentina"),
        "{receipt}"
    );
    assert!(
        receipt
            .get("mail_holder")
            .and_then(Value::as_str)
            .is_some_and(|line| line.contains("valentina") && line.contains("lucia")),
        "{receipt}"
    );
    let rows = crate::state::load_registry(&home.registry_json()).unwrap();
    let holder = rows.entries.iter().find(|r| r.name == "valentina").unwrap();
    assert_eq!(holder.role_level, None, "the named holder vacates");
    assert_eq!(holder.role_scope.as_deref(), None);
    let target = rows.entries.iter().find(|r| r.name == "lucia").unwrap();
    assert_eq!(target.role_level, Some(1), "{receipt}");
    assert_eq!(target.role_scope.as_deref(), Some("x-own"));
    let marker = agents.join(crate::retired_lead::DIR).join("s-v.json");
    assert!(
        marker.exists(),
        "the vacated holder gets the retired-lead marker"
    );
    // Blindness proof, facet by facet: the same reader that pins the
    // refusals DOES see a good hand-off. The vacate event reaches the
    // store it queries (promote() emits no agent_promoted; that event
    // belongs to the role CLI wrapper and the user-grant path), and the
    // old holder gets its retired-lead line. The manifest facet stays
    // empty in this fixture: config.lead.enabled is unset and
    // lead_loop_enabled defaults false, so arm_manifest answers None and
    // arms nothing.
    let after = role_picture(&home, tmp.path(), &agents);
    assert!(after.contains("agent_role_vacated"), "{after}");
    assert!(after.contains("retired/ s-v.json"), "{after}");
}

#[test]
fn a_refused_hand_off_changes_nothing() {
    // AC2: one table, five refusals - a misnamed holder, a target with no
    // session, a caller on the holder's own rung, a target whose own role
    // the caller does not outrank, and a caller that itself holds the
    // granted scope. Each refusal must leave the throwaway home's role
    // picture identical.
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
    let _home_env = crate::claims::EnvVarGuard::set(
        crate::paths::HOME_ENV,
        agents.display().to_string().as_str(),
    );
    let _machine_home = crate::claims::EnvVarGuard::set("HOME", tmp.path().to_str().unwrap());
    let _scrub: Vec<_> = crate::claims::AMBIENT_IDENTITY_NAMES
        .iter()
        .copied()
        .chain(["FNO_SESSION_PID", "FNO_SESSION_HARNESS"])
        .map(crate::claims::EnvVarGuard::unset)
        .collect();
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    // Cases a and b call as the attended user: a tty, and no harness in the
    // ancestor census.
    let _human = crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno-agent hq promote lucia --scope x-own",
        ),
        (ppid, 1, "-zsh"),
        (1, 0, "launchd"),
    ]);
    let _tty = {
        crate::claims::set_test_stdin_tty(Some(true));
        crate::claims::proof_tests::TtyGuard
    };
    let home = crate::paths::AgentsHome::from_env();
    // Case a: the holder name names no live row. Refused at the pre-lock
    // holder resolution, before any writer runs.
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": [
            {"name": "valentina", "status": "live", "role_scope": "x-own", "role_level": 2,
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "s-v", "log_path": "s-v.jsonl", "created_at": "t0"},
            {"name": "lucia", "status": "live",
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "s-l", "log_path": "s-l.jsonl", "created_at": "t0"}
        ]})
        .to_string(),
    );
    let before = role_picture(&home, tmp.path(), &agents);
    let err = promote(&home, "lucia", &["x-own".to_string()], Some("ghost"), false)
        .expect_err("a holder that names no live row is refused");
    assert!(err.contains("--hand-off-from"), "{err}");
    assert_eq!(
        role_picture(&home, tmp.path(), &agents),
        before,
        "case a changed nothing"
    );
    // Case b: the target names a live row that stores no session id, so the
    // hand-off target check refuses before the holder work starts.
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": [
            {"name": "valentina", "status": "live", "role_scope": "x-own", "role_level": 2,
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "s-v", "log_path": "s-v.jsonl", "created_at": "t0"},
            {"name": "nadia", "status": "live",
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "log_path": "n.jsonl", "created_at": "t0"}
        ]})
        .to_string(),
    );
    let before = role_picture(&home, tmp.path(), &agents);
    let err = promote(
        &home,
        "nadia",
        &["x-own".to_string()],
        Some("valentina"),
        false,
    )
    .expect_err("a target with no session id is refused");
    assert!(err.contains("hand-off target must be live"), "{err}");
    assert_eq!(
        role_picture(&home, tmp.path(), &agents),
        before,
        "case b changed nothing"
    );
    agent_refusal_cases(&home, tmp.path(), &agents, ppid);
    std::env::set_current_dir(prior_cwd).unwrap();
}

/// Cases c and d call as the seeded valentina row itself: the identity vars
/// pin the session to s-v, the census carries a claude ancestor, and the
/// seeded rungs make the caller a peer of the holder. Each refusal must
/// leave the main test's home role picture identical.
fn agent_refusal_cases(
    home: &crate::paths::AgentsHome,
    root: &std::path::Path,
    agents: &std::path::Path,
    ppid: u32,
) {
    let _harness = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "claude");
    let _sid = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", "s-v");
    let _attest = crate::claims::EnvVarGuard::set("CLAUDE_CODE_SESSION_ID", "s-v");
    let _spid =
        crate::claims::EnvVarGuard::set("FNO_SESSION_PID", std::process::id().to_string().as_str());
    let _sharness = crate::claims::EnvVarGuard::set("FNO_SESSION_HARNESS", "claude");
    let space = root.display().to_string();
    let _agent = crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno-agent hq promote lucia --scope x-own --hand-off-from muriel",
        ),
        (ppid, 1, "claude --resume /t/lead.jsonl --name lead"),
        (1, 0, "launchd"),
    ]);
    // Case c: the caller sits on the holder's own rung, so may_vacate
    // refuses before the target work starts.
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": [
            {"name": "valentina", "status": "live", "role_scope": "x-own,z", "role_level": 2,
             "role_grantor": "valentina", "cwd": space, "harness": "claude",
             "harness_session_id": "s-v", "log_path": "s-v.jsonl", "created_at": "t0"},
            {"name": "muriel", "status": "live", "role_scope": "x-own", "role_level": 2,
             "role_grantor": "valentina", "cwd": space, "harness": "claude",
             "harness_session_id": "s-m", "log_path": "s-m.jsonl", "created_at": "t0"},
            {"name": "lucia", "status": "live",
             "cwd": space, "harness": "claude",
             "harness_session_id": "s-l", "log_path": "s-l.jsonl", "created_at": "t0"}
        ]})
        .to_string(),
    );
    let before = role_picture(home, root, agents);
    let err = promote(home, "lucia", &["x-own".to_string()], Some("muriel"), false)
        .expect_err("a peer caller cannot take a peer holder's role");
    assert!(err.contains("never from a peer"), "{err}");
    assert_eq!(
        role_picture(home, root, agents),
        before,
        "case c changed nothing"
    );
    // Case d: the target lucia already holds y-other at the caller's own
    // rung, so the re-scope check names it and refuses before the holder
    // work arms anything.
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": [
            {"name": "valentina", "status": "live", "role_scope": "x-own,z", "role_level": 2,
             "role_grantor": "valentina", "cwd": space, "harness": "claude",
             "harness_session_id": "s-v", "log_path": "s-v.jsonl", "created_at": "t0"},
            {"name": "muriel", "status": "live", "role_scope": "x-own", "role_level": 3,
             "role_grantor": "valentina", "cwd": space, "harness": "claude",
             "harness_session_id": "s-m", "log_path": "s-m.jsonl", "created_at": "t0"},
            {"name": "lucia", "status": "live", "role_scope": "y-other", "role_level": 2,
             "role_grantor": "valentina", "cwd": space, "harness": "claude",
             "harness_session_id": "s-l", "log_path": "s-l.jsonl", "created_at": "t0"}
        ]})
        .to_string(),
    );
    let before = role_picture(home, root, agents);
    let err = promote(home, "lucia", &["x-own".to_string()], Some("muriel"), false)
        .expect_err("the caller does not outrank the target's own role");
    assert!(err.contains("y-other"), "{err}");
    assert_eq!(
        role_picture(home, root, agents),
        before,
        "case d changed nothing"
    );
    // Case e: the caller itself holds the granted territory, so naming a
    // different holder would leave the caller ruling the scope it just
    // handed off. The combination refuses and nothing is armed.
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": [
            {"name": "valentina", "status": "live", "role_scope": "x-own", "role_level": 1,
             "role_grantor": "human", "cwd": space, "harness": "claude",
             "harness_session_id": "s-v", "log_path": "s-v.jsonl", "created_at": "t0"},
            {"name": "muriel", "status": "live", "role_scope": "x-own", "role_level": 2,
             "role_grantor": "valentina", "cwd": space, "harness": "claude",
             "harness_session_id": "s-m", "log_path": "s-m.jsonl", "created_at": "t0"},
            {"name": "lucia", "status": "live",
             "cwd": space, "harness": "claude",
             "harness_session_id": "s-l", "log_path": "s-l.jsonl", "created_at": "t0"}
        ]})
        .to_string(),
    );
    let before = role_picture(home, root, agents);
    let err = promote(home, "lucia", &["x-own".to_string()], Some("muriel"), false)
        .expect_err("a caller holding the granted scope cannot name a different holder");
    assert!(err.contains("still holds"), "{err}");
    assert_eq!(
        role_picture(home, root, agents),
        before,
        "case e changed nothing"
    );
}
