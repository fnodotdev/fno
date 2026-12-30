use super::*;

#[test]
fn a_one_shot_promote_refuses_before_any_read() {
    for substrate in ["headless", "cloud"] {
        let mut params = json!({"promote": ["x-1"]});
        let mut name = "w".to_string();
        assert_eq!(plan(&mut params, &mut name, substrate).unwrap_err(), 2);
    }
}

/// The env a `plan` test isolates: every ambient identity name (the
/// caller ladder reads them) plus the state roots the plan touches.
struct PlanEnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl PlanEnvGuard {
    fn take() -> Self {
        let lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<&'static str> = crate::claims::AMBIENT_IDENTITY_NAMES.to_vec();
        names.extend([
            "FNO_AGENT_HOME",
            "FNO_CONFIG",
            "FNO_HOME",
            "FNO_CLAIMS_ROOT",
            "FNO_STATE_DIR",
        ]);
        let saved = names
            .into_iter()
            .map(|var| (var, std::env::var_os(var)))
            .collect();
        Self { _lock: lock, saved }
    }

    fn clear_identity(&self) {
        for (var, _) in &self.saved {
            if crate::claims::AMBIENT_IDENTITY_NAMES.contains(var) {
                std::env::remove_var(var);
            }
        }
    }
}

impl Drop for PlanEnvGuard {
    fn drop(&mut self) {
        for (var, saved) in &self.saved {
            match saved {
                Some(v) => std::env::set_var(var, v),
                None => std::env::remove_var(var),
            }
        }
    }
}

/// The granted-row staging the caller-seam tests share: a temp agents
/// home seeded with the granted esther row (level 0 over fnh,fno,
/// session s-granted), `HOME_ENV` pinned to it. The seed guard and the
/// temp dir stay alive in the caller's bindings, and the parent pid
/// seeds the census chain.
fn granted_home_stage() -> (tempfile::TempDir, crate::claims::EnvVarGuard, u32) {
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        json!({"schema_version": 4, "agents": [
            {"name": "esther", "status": "live", "role_scope": "fnh,fno", "role_level": 0,
             "cwd": std::env::current_dir().unwrap().display().to_string(), "harness": "claude",
             "harness_session_id": "s-granted",
             "created_at": "2026-11-10T06:21:00Z"}
        ]})
        .to_string(),
    );
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    let home_root = crate::claims::EnvVarGuard::set(
        crate::paths::HOME_ENV,
        agents.display().to_string().as_str(),
    );
    (tmp, home_root, ppid)
}

/// The harness-ancestry census the granted-row caller proves: the Bash
/// tool invocation sits under the lead's claude process, under launchd.
fn granted_census_stage(ppid: u32) -> crate::claims::proof_tests::CensusGuard {
    crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno-agent spawn --role-level 0 --role-scope fnh,fno",
        ),
        (ppid, 1, "claude --resume /t/lead.jsonl --name lead"),
        (1, 0, "launchd"),
    ])
}

/// The gate sits at the client seam, before the dry-run branch and every
/// settle: a planned promotion with the loop off is exit 2 naming the exact
/// remedy, no promotion at all passes untouched, and the loop on admits the
/// promotion.
#[test]
fn lead_gate_refuses_a_planned_promotion_only_while_the_loop_is_off() {
    let _guard = PlanEnvGuard::take();
    let tmp = tempfile::tempdir().unwrap();
    let off = tmp.path().join("off.toml");
    std::fs::write(&off, "# no lead section\n").unwrap();
    let on = tmp.path().join("on.toml");
    std::fs::write(&on, "[lead]\nenabled = true\n").unwrap();
    let planned = Some(Promotion {
        ask: json!({}),
        scope: "alpha".to_string(),
        hand_off: false,
        caller_session: None,
    });
    assert_eq!(lead_gate(&None), Ok(()));
    let _off = crate::claims::EnvVarGuard::set("FNO_CONFIG", off.display().to_string().as_str());
    assert_eq!(lead_gate(&planned), Err(2));
    assert!(LEAD_DISABLED_REFUSAL.contains("fno config set lead.enabled true"));
    let _on = crate::claims::EnvVarGuard::set("FNO_CONFIG", on.display().to_string().as_str());
    assert_eq!(lead_gate(&planned), Ok(()));
}

/// The bare command (`spawn --promote <scope> --hand-off`, no `--name`)
/// draws the successor's name at plan. The seam mints no name for a
/// hand-off, so the settle draw is the only name source; an empty one
/// reached the launch lane as the "agent name must not be empty"
/// refusal instead of drawing.
#[test]
fn a_bare_hand_off_draws_the_successor_name_at_plan() {
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    crate::registry_store::seed_raw(
        &agents.join("registry.json"),
        json!({"schema_version": 4, "agents": [
            {"name": "kara", "status": "live", "role_scope": "alpha", "role_level": 2,
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "hand-off-uuid-1",
             "created_at": "2026-11-06T00:00:00Z"}
        ]})
        .to_string(),
    );
    std::fs::write(
        tmp.path().join("config.toml"),
        "[[work.workspaces.main.projects]]\nname = \"alpha\"\npath = \"/repo/alpha\"\n",
    )
    .unwrap();
    std::env::set_var(crate::paths::HOME_ENV, &agents);
    std::env::set_var("FNO_CONFIG", tmp.path().join("config.toml"));
    std::env::set_var("FNO_HOME", tmp.path());
    std::env::set_var("FNO_CLAIMS_ROOT", tmp.path().join("claims"));
    std::env::set_var("FNO_STATE_DIR", tmp.path().join("state"));
    std::env::set_var("FNO_HARNESS_NAME", "claude");
    std::env::set_var("FNO_HARNESS_SESSION_ID", "hand-off-uuid-1");
    std::env::set_var("CLAUDE_CODE_SESSION_ID", "hand-off-uuid-1");

    // The freshness gate reads the canon doc at the resolved handoffs dir.
    // No journal beats exist in the temp env, so the term start falls back
    // to today 00:00Z, and a today-dated entry passes.
    let doc_dir = crate::paths_cli::handoffs_dir(&std::env::current_dir().unwrap());
    std::fs::create_dir_all(&doc_dir).unwrap();
    let today = chrono::Utc::now().date_naive();
    std::fs::write(
        doc_dir.join("canon-role-alpha.md"),
        format!(
            "## Merge order and why\n<!-- fno:session -->\n- {today} 12:00Z: handed the fleet to kara; parked the open threads.\n<!-- /fno:session -->\n"
        ),
    )
    .unwrap();

    // The exact params the client parse yields for the bare argv.
    let mut params = json!({"promote": ["alpha"], "hand_off": true});
    let mut name = String::new();
    let promotion = plan(&mut params, &mut name, "bg");

    match promotion {
        Ok(Some(promotion)) => {
            assert!(
                crate::team_names::valid_person_name(&name),
                "the plan drew {name:?}, not a person name"
            );
            assert_eq!(
                params["name"],
                json!(name),
                "the launch params carry the draw"
            );
            assert_eq!(
                promotion.ask["plan"]["outcome"].as_str(),
                Some("succeeded"),
                "a holder handing off its own scope settles as a succession"
            );
        }
        Ok(None) => panic!("the bare hand-off planned nothing: {:?}", params),
        Err(code) => panic!("the bare hand-off refused with exit {code}"),
    }
}

/// A rehearsal and a successor that never comes up both leave the three
/// stores as they were: the name claims, the name history and the roles.
#[test]
fn a_hand_off_that_never_completes_changes_nothing() {
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    let registry = agents.join("registry.json");
    let holder = json!({"name": "kara", "status": "live", "role_scope": "alpha", "role_level": 2,
        "cwd": tmp.path().display().to_string(), "harness": "claude",
        "harness_session_id": "hand-off-uuid-1", "created_at": "2026-11-06T00:00:00Z"});
    crate::registry_store::seed_raw(
        &registry,
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": [holder.clone()]}).to_string(),
    );
    std::fs::write(
        tmp.path().join("config.toml"),
        "[[work.workspaces.main.projects]]\nname = \"alpha\"\npath = \"/repo/alpha\"\n",
    )
    .unwrap();
    std::env::set_var(crate::paths::HOME_ENV, &agents);
    std::env::set_var("FNO_CONFIG", tmp.path().join("config.toml"));
    std::env::set_var("FNO_HOME", tmp.path());
    std::env::set_var("FNO_CLAIMS_ROOT", tmp.path().join("claims"));
    std::env::set_var("FNO_STATE_DIR", tmp.path().join("state"));
    std::env::set_var("FNO_HARNESS_NAME", "claude");
    std::env::set_var("FNO_HARNESS_SESSION_ID", "hand-off-uuid-1");
    std::env::set_var("CLAUDE_CODE_SESSION_ID", "hand-off-uuid-1");
    let doc_dir = crate::paths_cli::handoffs_dir(&std::env::current_dir().unwrap());
    std::fs::create_dir_all(&doc_dir).unwrap();
    let today = chrono::Utc::now().date_naive();
    std::fs::write(
        doc_dir.join("canon-role-alpha.md"),
        format!(
            "## Merge order and why\n<!-- fno:session -->\n- {today} 12:00Z: handed the fleet to kara; parked the open threads.\n<!-- /fno:session -->\n"
        ),
    )
    .unwrap();

    let claims = |root: &std::path::Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let names_store = agents.join("team_names.json");
    let history_before = std::fs::read(&names_store).ok();
    let claims_before = claims(&tmp.path().join("claims"));
    let rows = |path: &std::path::Path| {
        serde_json::to_value(crate::state::load_registry(path).unwrap().entries).unwrap()
    };
    let registry_before = rows(&registry);

    let mut params = json!({"promote": ["alpha"], "hand_off": true, "dry_run": true});
    let mut name = String::new();
    let promotion = plan(&mut params, &mut name, "bg")
        .unwrap_or_else(|code| panic!("the dry-run hand-off refused with exit {code}"))
        .expect("the dry-run hand-off planned nothing");
    assert_eq!(
        promotion
            .ask
            .pointer("/plan/outcome")
            .and_then(Value::as_str),
        Some("succeeded")
    );
    assert_eq!(name, "", "a dry run draws no name");
    assert_eq!(claims(&tmp.path().join("claims")), claims_before);
    assert_eq!(std::fs::read(&names_store).ok(), history_before);
    assert_eq!(rows(&registry), registry_before);

    // The launched successor never names a session, and the lane stamped
    // the role at mint.
    let successor = json!({"name": "zed", "status": "live", "role_scope": "alpha", "role_level": 2,
        "short_id": "abcd1234", "cwd": tmp.path().display().to_string(), "harness": "claude",
        "created_at": "2026-11-06T00:01:00Z"});
    crate::registry_store::seed_raw(
        &registry,
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": [holder, successor]}).to_string(),
    );
    assert_eq!(
        settle_within(Some(&promotion), 0, "zed", std::time::Duration::ZERO),
        0
    );
    let reg = crate::state::load_registry(&registry).unwrap();
    assert_eq!(
        reg.find("kara").unwrap().role_scope.as_deref(),
        Some("alpha"),
        "the predecessor keeps the role"
    );
    assert_eq!(reg.find("zed").unwrap().role_scope, None);
    assert_eq!(reg.find("zed").unwrap().role_level, None);
    assert_eq!(std::fs::read(&names_store).ok(), history_before);
}

/// Pin the census chain the ambient walk reads, starting at this test
/// process's real ppid, and clear the tty override on drop. The guards
/// live in `claims::proof_tests` so the two test surfaces share one
/// census pin and one tty seam.
#[test]
fn a_markerless_caller_without_proof_is_not_human() {
    // AC3-ERR: no identity markers, a harness ancestor in the pinned
    // census and no tty. The grant door refuses with the unproven text
    // and grants nothing.
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let _pid = crate::claims::EnvVarGuard::unset("FNO_SESSION_PID");
    let _harness = crate::claims::EnvVarGuard::unset("FNO_SESSION_HARNESS");
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    let _table = crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno-agent org promote w --scope e-1",
        ),
        (ppid, 1, "claude --resume /t/session.jsonl --name lead"),
        (1, 0, "launchd"),
    ]);
    let _tty = {
        crate::claims::set_test_stdin_tty(Some(false));
        crate::claims::proof_tests::TtyGuard
    };
    let home = crate::paths::AgentsHome::from_env();
    let calling = calling_row(&home);
    let Calling::Unproven(reason) = &calling else {
        panic!("the markerless caller read {calling:?}, not Unproven");
    };
    assert_eq!(*reason, "a harness process is in this call's ancestry");
    let (payload, _sid) = caller(&home);
    let denial = crate::territory::role_grant_kind(&json!({
        "op": "check", "requested": "e-1", "caller": payload,
        "allow_terminal_recovery": false, "allow_succession": true,
        "stray_agent_self": "", "projects": {}, "entries": [],
    }));
    let text = denial
        .unwrap()
        .get("refusal")
        .and_then(Value::as_str)
        .expect("the unproven caller must be refused")
        .to_string();
    assert!(
        text.starts_with("cannot verify the grantor's authority"),
        "{text}"
    );
    assert!(text.contains("not read as an attended human"), "{text}");
    assert!(text.contains("no session identity resolved"), "{text}");
}

#[test]
fn a_proved_markerless_caller_still_reads_human() {
    // AC4-HP: no identity markers, no harness ancestor, tty override set.
    // The same grant reads as human and the door grants as today.
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let _pid = crate::claims::EnvVarGuard::unset("FNO_SESSION_PID");
    let _harness = crate::claims::EnvVarGuard::unset("FNO_SESSION_HARNESS");
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    let _table = crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno-agent org promote w --scope e-1",
        ),
        (ppid, 1, "-zsh"),
        (1, 0, "launchd"),
    ]);
    let _tty = {
        crate::claims::set_test_stdin_tty(Some(true));
        crate::claims::proof_tests::TtyGuard
    };
    let home = crate::paths::AgentsHome::from_env();
    let calling = calling_row(&home);
    assert!(matches!(calling, Calling::Human));
    let (payload, _sid) = caller(&home);
    let denial = crate::territory::role_grant_kind(&json!({
        "op": "check", "requested": "e-1", "caller": payload,
        "allow_terminal_recovery": false, "allow_succession": true,
        "stray_agent_self": "", "projects": {}, "entries": [],
    }));
    let answer = denial.unwrap();
    assert!(
        answer.get("refusal").is_none_or(Value::is_null),
        "a proved human grants: {:?}",
        answer.get("refusal")
    );
}

/// A claude transcript under a temp HOME, newest row last: each entry is
/// the text of one `type:"user"` row.
fn write_composer_transcript(home: &std::path::Path, sid: &str, rows: &[serde_json::Value]) {
    let dir = home.join(".claude").join("projects").join("proj-a");
    std::fs::create_dir_all(&dir).unwrap();
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    std::fs::write(dir.join(format!("{sid}.jsonl")), body).unwrap();
}

fn composer_user_row(text: &str) -> serde_json::Value {
    json!({
        "type": "user",
        "message": {"role": "user", "content": text},
        "timestamp": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    })
}

#[test]
fn a_composer_bash_input_grant_reads_as_the_human() {
    // AC5-HP: the newest real user row is a `<bash-input>` naming this
    // command, so calling_row reads the registered harness session as
    // the human grantor (law d-c26f392e).
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        json!({"schema_version": 4, "agents": [
            {"name": "carla", "status": "live", "role_scope": "alpha", "role_level": 1,
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "composer-sid",
             "created_at": "2026-11-06T00:00:00Z"}
        ]})
        .to_string(),
    );
    let _home_root = crate::claims::EnvVarGuard::set(
        crate::paths::HOME_ENV,
        agents.display().to_string().as_str(),
    );
    let _home = crate::claims::EnvVarGuard::set("HOME", tmp.path().display().to_string().as_str());
    let _harness = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "claude");
    let _sid_var = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", "composer-sid");
    // The identity ladder corroborates a Complete stamp through the
    // attester marker and the ambient walk's stamp pair; a test process
    // has no claude ancestor, so the test stamps both halves itself.
    let _attest = crate::claims::EnvVarGuard::set("CLAUDE_CODE_SESSION_ID", "composer-sid");
    let _walk_pid =
        crate::claims::EnvVarGuard::set("FNO_SESSION_PID", std::process::id().to_string().as_str());
    let _walk_harness = crate::claims::EnvVarGuard::set("FNO_SESSION_HARNESS", "claude");
    let _argv = set_test_grant_argv(Some(vec![
        "agent".into(),
        "hq".into(),
        "promote".into(),
        "w".into(),
        "--scope".into(),
        "e-1".into(),
    ]));
    write_composer_transcript(
        tmp.path(),
        "composer-sid",
        &[
            composer_user_row("status on your nodes?"),
            composer_user_row("<bash-input>fno agent hq promote w --scope e-1</bash-input>"),
        ],
    );
    let home = crate::paths::AgentsHome::from_env();
    let calling = calling_row(&home);
    assert!(matches!(calling, Calling::Human), "{calling:?}");
    // The proof binds to the operator's immediate action: the same rows
    // with a stamp outside the window keep the session's Agent answer.
    write_composer_transcript(
        tmp.path(),
        "composer-sid",
        &[composer_user_row("status on your nodes?"), {
            let mut row =
                composer_user_row("<bash-input>fno agent hq promote w --scope e-1</bash-input>");
            *row.get_mut("timestamp")
                .expect("the fixture row carries a timestamp") = json!("2020-01-01T00:00:00Z");
            row
        }],
    );
    let calling = calling_row(&home);
    assert!(
        matches!(calling, Calling::Agent(_, _)),
        "a stale input row read {calling:?}, not Agent"
    );
}

#[test]
fn a_raw_role_pair_refuses_an_unproven_caller() {
    // The raw --role-level/--role-scope pair rides the same grant check
    // the promote door runs: census pins a harness ancestor, the tty is
    // absent, so the caller is unproven and the gate refuses before any
    // launch or row write.
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let _pid = crate::claims::EnvVarGuard::unset("FNO_SESSION_PID");
    let _harness = crate::claims::EnvVarGuard::unset("FNO_SESSION_HARNESS");
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    let _table = crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno-agent spawn --role-level 0 --role-scope e-1",
        ),
        (ppid, 1, "claude --resume /t/session.jsonl --name lead"),
        (1, 0, "launchd"),
    ]);
    let _tty = {
        crate::claims::set_test_stdin_tty(Some(false));
        crate::claims::proof_tests::TtyGuard
    };
    let params = json!({"role_level": json!(0), "role_scope": json!("e-1")});
    let err = raw_role_pair_gate(&params).expect_err("the unproven caller must refuse");
    assert_eq!(err, 2);
}

#[test]
fn a_proved_human_raw_pair_gates_through() {
    // No identity markers, no harness ancestor, tty present: the same
    // attended-shell proof the promote door admits, so the operator door
    // stays open on the raw pair.
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let _pid = crate::claims::EnvVarGuard::unset("FNO_SESSION_PID");
    let _harness = crate::claims::EnvVarGuard::unset("FNO_SESSION_HARNESS");
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    let _table = crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno-agent spawn --role-level 0 --role-scope e-1",
        ),
        (ppid, 1, "-zsh"),
        (1, 0, "launchd"),
    ]);
    let _tty = {
        crate::claims::set_test_stdin_tty(Some(true));
        crate::claims::proof_tests::TtyGuard
    };
    let params = json!({"role_level": json!(0), "role_scope": json!("e-1")});
    raw_role_pair_gate(&params).expect("a proved human grants the raw pair");
}

#[test]
fn a_granted_row_resolves_a_session_env_caller_under_harness_ancestry() {
    // The node's acceptance, verbatim: inside a lead session, the gates
    // resolve the session id the role grant names, driven by a
    // harness-ancestry call with the session env set. The full spawn
    // stamp rides the Bash tool env, the census pins a claude ancestor,
    // and the registry row grants that session level 0.
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let (_tmp, _home_root, ppid) = granted_home_stage();
    let _self = crate::claims::EnvVarGuard::set("FNO_AGENT_SELF", "esther");
    let _session = crate::claims::EnvVarGuard::set("FNO_AGENT_SESSION", "s-granted");
    let _agent_harness = crate::claims::EnvVarGuard::set("FNO_AGENT_HARNESS", "claude");
    let _hn = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "claude");
    let _hsid = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", "s-granted");
    // The harness's own attester marker rides the Bash tool env in
    // production (claude exports CLAUDE_CODE_SESSION_ID); the Complete
    // fno stamp alone refuses fail-closed, and that is the bystander
    // contract the next test pins.
    let _attest = crate::claims::EnvVarGuard::set("CLAUDE_CODE_SESSION_ID", "s-granted");
    let _spid =
        crate::claims::EnvVarGuard::set("FNO_SESSION_PID", std::process::id().to_string().as_str());
    let _sharness = crate::claims::EnvVarGuard::set("FNO_SESSION_HARNESS", "claude");
    let _census = granted_census_stage(ppid);
    let home = crate::paths::AgentsHome::from_env();
    let calling = calling_row(&home);
    let Calling::Agent(row, sid) = &calling else {
        panic!("a session-env granted caller read {calling:?}, not Agent");
    };
    assert_eq!(row.role_level, Some(0), "{calling:?}");
    assert_eq!(sid, "s-granted");
    // The gate stamps a raw pair onto ANOTHER row, so the request names
    // a scope the caller contains, never its own (that is the transfer
    // refusal the sibling test pins). The grant check also validates the
    // request against the project map, which the test supplies.
    let params = json!({"role_level": json!(0), "role_scope": json!("fno")});
    let projects: std::collections::HashMap<String, String> = [("fnh", "fnh"), ("fno", "fno")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let raw = raw_role_pair_checked(&calling, &params, &[], &projects);
    assert!(
        raw.is_none(),
        "the granted lead passes the raw pair gate: {raw:?}"
    );
}

#[test]
fn a_markerless_claude_caller_stays_unproven_beside_a_live_row() {
    // The bystander rule holds: a markerless claude process shares its
    // cwd and its project with live neighbour rows, so the cwd-keyed
    // adoption refuses claude rows no marker names. The census proving
    // the harness family does not lift that guard - several live claude
    // sessions can serve one project, and adopting the only row would
    // sign the neighbour's mail. The unproven refusal stays verbatim.
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let (_tmp, _home_root, ppid) = granted_home_stage();
    let _pid = crate::claims::EnvVarGuard::unset("FNO_SESSION_PID");
    let _walk_harness = crate::claims::EnvVarGuard::unset("FNO_SESSION_HARNESS");
    let _census = granted_census_stage(ppid);
    let home = crate::paths::AgentsHome::from_env();
    let calling = calling_row(&home);
    match &calling {
        Calling::Unproven(reason) => {
            assert_eq!(
                *reason, "a harness process is in this call's ancestry",
                "{calling:?}"
            );
        }
        other => panic!("a markerless caller read {other:?}, not Unproven"),
    }
}

#[test]
fn a_resolved_holder_hands_off_its_own_scope() {
    // Specimens 2 and 3 of the widened acceptance: once the caller is
    // resolved (the env-set contract above), the hand-off door's grant
    // arms hold. A same-scope promote with succession intent is
    // admitted, an L0 grants over a lower scope, and the same
    // same-scope promote without succession intent still refuses as a
    // transfer.
    let holder = crate::state::RegistryEntry {
        name: "tania".into(),
        role_scope: Some("x-1,x-2".into()),
        role_level: Some(2),
        ..Default::default()
    };
    let projects: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let grant = |succession: bool| {
        crate::territory::role_grant_kind(&json!({
            "op": "check", "requested": "x-1,x-2",
            "caller": agent_caller(&holder, "s-t"),
            "allow_succession": succession,
            "projects": projects, "entries": Vec::<serde_json::Value>::new(),
        }))
        .expect("the grant check answers")
        .as_object()
        .and_then(|answer| answer.iter().find(|(k, _)| k.as_str() == "refusal"))
        .and_then(|(_, v)| v.as_str())
        .map(str::to_string)
    };
    assert!(
        grant(true).is_none(),
        "hand-off admits its own scope: {:?}",
        grant(true)
    );
    let transfer = grant(false).expect("no succession intent is a transfer refusal");
    assert!(transfer.contains("transfer, not a grant"), "{transfer}");
    let l0 = crate::state::RegistryEntry {
        name: "atticus".into(),
        role_scope: Some("fnh,fno".into()),
        role_level: Some(0),
        ..Default::default()
    };
    let lower = crate::territory::role_grant_kind(&json!({
        "op": "check", "requested": "x-9",
        "caller": agent_caller(&l0, "s-a"),
        "allow_succession": false,
        "projects": projects, "entries": Vec::<serde_json::Value>::new(),
    }))
    .expect("the grant check answers")
    .as_object()
    .and_then(|answer| answer.iter().find(|(k, _)| k.as_str() == "refusal"))
    .and_then(|(_, v)| v.as_str())
    .map(str::to_string);
    assert!(lower.is_none(), "an L0 grants a lower scope: {lower:?}");
}

#[test]
fn a_level_1_agent_cannot_stamp_a_level_0_row() {
    // A contained scope passes the grant check, but the raw pair is the
    // only caller-chosen level: a level 1 agent row cannot mint the
    // superuser level 0 row even over its own scope. The arm runs before
    // the check, so the refusal names the level, not the scope.
    let lead = crate::state::RegistryEntry {
        name: "lead-a".into(),
        role_scope: Some("alpha".into()),
        role_level: Some(1),
        ..Default::default()
    };
    let calling = Calling::Agent(Box::new(lead), "s-1".into());
    let params = json!({"role_level": json!(0), "role_scope": json!("alpha")});
    let err = raw_role_pair_checked(&calling, &params, &[], &std::collections::HashMap::new())
        .expect("a sub-level agent cannot mint a level 0 row");
    assert!(err.contains("level 0 grantor row"), "{err}");
    // The same caller at its own delegation level is a plain grant: the
    // level arm does not fire, the check's same-scope refusal does.
    let delegated = json!({"role_level": json!(2), "role_scope": json!("alpha")});
    let transfer =
        raw_role_pair_checked(&calling, &delegated, &[], &std::collections::HashMap::new())
            .expect("same-scope is a transfer, refused by the check");
    assert!(transfer.contains("transfer, not a grant"), "{transfer}");
}

#[test]
fn a_prose_turn_keeps_the_agent_answer() {
    // AC6-ERR: the newest real user row is prose, so the composer proof
    // holds nothing and the registered session keeps its Agent answer.
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    crate::registry_store::seed_raw(
        agents.join("registry.json"),
        json!({"schema_version": 4, "agents": [
            {"name": "carla", "status": "live", "role_scope": "alpha", "role_level": 1,
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": "composer-sid",
             "created_at": "2026-11-06T00:00:00Z"}
        ]})
        .to_string(),
    );
    let _home_root = crate::claims::EnvVarGuard::set(
        crate::paths::HOME_ENV,
        agents.display().to_string().as_str(),
    );
    let _home = crate::claims::EnvVarGuard::set("HOME", tmp.path().display().to_string().as_str());
    let _harness = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "claude");
    let _sid_var = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", "composer-sid");
    let _attest = crate::claims::EnvVarGuard::set("CLAUDE_CODE_SESSION_ID", "composer-sid");
    let _walk_pid =
        crate::claims::EnvVarGuard::set("FNO_SESSION_PID", std::process::id().to_string().as_str());
    let _walk_harness = crate::claims::EnvVarGuard::set("FNO_SESSION_HARNESS", "claude");
    let _argv = set_test_grant_argv(Some(vec![
        "agent".into(),
        "hq".into(),
        "promote".into(),
        "w".into(),
        "--scope".into(),
        "e-1".into(),
    ]));
    // Newest real row is prose; an older row carries the matching input.
    write_composer_transcript(
        tmp.path(),
        "composer-sid",
        &[
            composer_user_row("<bash-input>fno agent hq promote w --scope e-1</bash-input>"),
            composer_user_row("status on your nodes?"),
        ],
    );
    let home = crate::paths::AgentsHome::from_env();
    let calling = calling_row(&home);
    let Calling::Agent(row, _) = &calling else {
        panic!("prose under the composer proof read {calling:?}, not Agent");
    };
    // The row survives untouched: the agent check (role, status) decides.
    assert_eq!(row.name, "carla");
}

#[test]
fn a_stray_codex_companion_var_keeps_the_claude_session_an_agent() {
    // A claude lead's Bash env carries inherited codex companion names
    // (whoami warns "lineage, not identity"). They must not turn the
    // registered claude session into Unproven at the promote door.
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let (_tmp, _home_root, _ppid) = granted_home_stage();
    let _hn = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "claude");
    let _hsid = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", "s-granted");
    let _attest = crate::claims::EnvVarGuard::set("CLAUDE_CODE_SESSION_ID", "s-granted");
    let _spid =
        crate::claims::EnvVarGuard::set("FNO_SESSION_PID", std::process::id().to_string().as_str());
    let _sharness = crate::claims::EnvVarGuard::set("FNO_SESSION_HARNESS", "claude");
    let _stray_sid = crate::claims::EnvVarGuard::set("CODEX_COMPANION_SESSION_ID", "stray-codex");
    let _stray_path =
        crate::claims::EnvVarGuard::set("CODEX_COMPANION_TRANSCRIPT_PATH", "/tmp/stray.jsonl");
    let home = crate::paths::AgentsHome::from_env();
    let calling = calling_row(&home);
    assert!(
        matches!(calling, Calling::Agent(_, _)),
        "a stray codex companion var read {calling:?}, not Agent"
    );
}

#[test]
fn a_hand_off_refuses_stale_entry() {
    // A dated entry predating this session's term start refuses and names
    // the doc, the section to write and the stale entry it found.
    let doc = std::path::Path::new("/tmp/canon-role-alpha.md");
    let text = "## Session\n<!-- fno:session -->\n- 2026-12-13 12:4xZ: move the fleet to m5max\n<!-- /fno:session -->\n";
    let term = chrono::NaiveDate::from_ymd_opt(2026, 12, 14)
        .unwrap()
        .and_hms_opt(0, 0, 1)
        .unwrap()
        .and_utc()
        .timestamp_millis();
    let err = hand_off_gate_checked(doc, Some(text), term, term + 3_600_000).unwrap();
    assert!(err.contains("canon-role-alpha.md"), "{err}");
    assert!(err.contains("Session"), "{err}");
    assert!(err.contains("2026-12-13"), "{err}");
}

#[test]
fn a_hand_off_allows_fresh_entry() {
    // A same-day entry with the writer's masked minutes reads at day
    // granularity and passes; a precise same-day entry passes on its
    // instant; an undated prose bullet is never refused on.
    let doc = std::path::Path::new("/tmp/canon-role-alpha.md");
    let term = chrono::NaiveDate::from_ymd_opt(2026, 12, 14)
        .unwrap()
        .and_hms_opt(8, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_millis();
    let text = "## Session\n<!-- fno:session -->\n- 2026-12-14 09:30:00Z: decided the wave split and lifted D3863\n- 2026-12-14 12:4xZ: masked minutes read at day granularity\n- Installed fno-agent and pinned the release tags\n<!-- /fno:session -->\n";
    assert!(
        hand_off_gate_checked(doc, Some(text), term, term + 3_600_000).is_none(),
        "a same-day entry written now must pass"
    );
}

/// The hand-off stage the derivation tests share: a temp agents home with
/// `holder` live on `scope`, a config naming the workspace, and the state
/// roots pinned under it. The caller's own identity env stays the test's
/// to set, under the `PlanEnvGuard` it already took.
fn hand_off_home_stage(scope: &str, holder: &str, holder_session: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    crate::registry_store::seed_raw(
        &agents.join("registry.json"),
        json!({"schema_version": 4, "agents": [
            {"name": holder, "status": "live", "role_scope": scope, "role_level": 2,
             "cwd": tmp.path().display().to_string(), "harness": "claude",
             "harness_session_id": holder_session,
             "created_at": "2026-11-06T00:00:00Z"}
        ]})
        .to_string(),
    );
    // The freshness gate runs inside plan() before the derive: seed a canon
    // doc with a today-dated entry (the gate's last term-start rung is today
    // 00:00Z) and pin `paths.handoffs_dir` so the read never hits a real vault.
    let handoffs = tmp.path().join("handoffs");
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    std::fs::create_dir_all(&handoffs).unwrap();
    std::fs::write(
        handoffs.join(format!("seeded-role-{scope}.md")),
        format!(
            "## Session\n<!-- fno:session -->\n- {today} 09:00Z: seeded canon entry for the shared hand-off stage\n<!-- /fno:session -->\n"
        ),
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("config.toml"),
        format!(
            "[[work.workspaces.main.projects]]\nname = \"{scope}\"\npath = \"/repo/{scope}\"\n\n[paths]\nhandoffs_dir = \"{}\"\n",
            handoffs.display()
        ),
    )
    .unwrap();
    std::env::set_var(crate::paths::HOME_ENV, &agents);
    std::env::set_var("FNO_CONFIG", tmp.path().join("config.toml"));
    std::env::set_var("FNO_HOME", tmp.path());
    std::env::set_var("FNO_CLAIMS_ROOT", tmp.path().join("claims"));
    std::env::set_var("FNO_STATE_DIR", tmp.path().join("state"));
    tmp
}

/// The caller env of a same-scope hand-off: this test process reads as the
/// live holder row through the claude identity markers.
fn holder_caller_env(session: &str) {
    std::env::set_var("FNO_HARNESS_NAME", "claude");
    std::env::set_var("FNO_HARNESS_SESSION_ID", session);
    std::env::set_var("CLAUDE_CODE_SESSION_ID", session);
}

#[test]
fn a_hand_off_promote_derives_the_successor_portal_placement() {
    // AC1-HP: the bare hand-off on the thread lane derives the successor's
    // placement: split right of the vacating holder's cell, marked so a
    // refused view demotes instead of failing the succession.
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let _tmp = hand_off_home_stage("alpha", "kara", "hand-off-uuid-1");
    holder_caller_env("hand-off-uuid-1");

    let mut params = json!({"promote": ["alpha"], "hand_off": true});
    let mut name = String::new();
    match plan(&mut params, &mut name, "bg") {
        Ok(Some(_)) => {}
        other => panic!("the hand-off did not plan: {other:?}"),
    }
    assert_eq!(
        params.get("split"),
        Some(&json!("right")),
        "the successor splits right"
    );
    assert_eq!(
        params.get("from"),
        Some(&json!("kara")),
        "the anchor names the vacating holder"
    );
    assert_eq!(
        params.get("hand_off_placement"),
        Some(&json!(true)),
        "the derived placement is marked"
    );
    assert!(
        params.get("portal").is_none(),
        "the derive invents no typed portal index"
    );
    assert_eq!(
        params.get("portal_new"),
        Some(&json!(true)),
        "the derive carries its own portal word: admit already ran"
    );
}

#[test]
fn a_hand_off_refuses_missing_doc() {
    // A missing or blank canon doc refuses on every blank-text arm.
    let doc = std::path::Path::new("/tmp/canon-role-gone.md");
    for text in [None, Some(""), Some("   \n")] {
        let err = hand_off_gate_checked(doc, text, 0, 0).unwrap();
        assert!(err.contains("canon-role-gone.md"), "{err}");
    }
}

#[test]
fn a_typed_placement_or_pane_lane_hand_off_derives_nothing() {
    // AC2-EDGE: the derive stays in its lane. A typed placement wins
    // untouched, and a pane-lane hand-off derives nothing (the pane hosts
    // its own geometry). A plain spawn never reaches the derive: its guard
    // reads `hand_off` first.
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let _tmp = hand_off_home_stage("alpha", "kara", "hand-off-uuid-1");
    holder_caller_env("hand-off-uuid-1");

    let rows = [
        (
            json!({"promote": ["alpha"], "hand_off": true, "split": "down"}),
            "bg",
            String::new(),
            "typed split",
        ),
        (
            json!({"promote": ["alpha"], "hand_off": true, "from": "magnus"}),
            "bg",
            String::new(),
            "typed from",
        ),
        (
            json!({"promote": ["alpha"], "hand_off": true}),
            "pane",
            String::new(),
            "pane lane",
        ),
    ];
    for (mut params, substrate, mut name, why) in rows {
        let planned = plan(&mut params, &mut name, substrate);
        let case = format!("{why}: {params}");
        match planned {
            Ok(Some(_)) => {}
            other => panic!("{case}: the promote did not plan: {other:?}"),
        }
        assert!(
            params.get("hand_off_placement").is_none(),
            "{case}: the derived marker landed"
        );
        assert!(
            params.get("portal_new").is_none(),
            "{case}: the derive asked for a portal"
        );
        if why == "typed split" {
            assert_eq!(
                params.get("split"),
                Some(&json!("down")),
                "{case}: the typed split was clobbered"
            );
            assert!(
                params.get("from").is_none(),
                "{case}: the typed split grew an anchor"
            );
        } else if why == "typed from" {
            assert_eq!(
                params.get("from"),
                Some(&json!("magnus")),
                "{case}: the typed from was clobbered"
            );
            assert!(
                params.get("split").is_none(),
                "{case}: the typed from grew a split"
            );
        } else {
            assert!(
                params.get("split").is_none() && params.get("from").is_none(),
                "{case}: a placement was derived"
            );
        }
    }
}

#[test]
fn a_hand_off_refuses_placeholder_only_block() {
    // Every session block still the writer's placeholder: the gate refuses
    // and names the doc and the placeholder section to fill.
    let doc = std::path::Path::new("/tmp/canon-role-alpha.md");
    let placeholder = "_Merge order and the reason for it. Nothing external knows this. The session fills it at full context._";
    let text = format!(
        "## Merge order and why\n<!-- fno:session -->\n{placeholder}\n<!-- /fno:session -->\n"
    );
    let err = hand_off_gate_checked(doc, Some(&text), 0, 0).unwrap();
    assert!(err.contains("canon-role-alpha.md"), "{err}");
    assert!(err.contains("Merge order"), "{err}");
}

#[test]
fn an_operator_driven_hand_off_derives_from_the_vacating_holder() {
    // The operator-driven succession: a human caller hands a scope to a
    // fresh spawn, so the derive reads the settle's first holder (the row
    // vacating the scope), never a caller name (which is none here).
    let guard = PlanEnvGuard::take();
    guard.clear_identity();
    let _tmp = hand_off_home_stage("alpha", "kara", "holder-uuid-1");
    // No identity markers, no harness ancestor, a tty: the caller reads
    // as the proved human the succession door grants.
    let _pid = crate::claims::EnvVarGuard::unset("FNO_SESSION_PID");
    let _harness = crate::claims::EnvVarGuard::unset("FNO_SESSION_HARNESS");
    let ppid: u32 = unsafe { libc::getppid() } as u32;
    let _table = crate::claims::proof_tests::CensusGuard::chain(&[
        (
            std::process::id(),
            ppid,
            "fno agent spawn --promote alpha --hand-off",
        ),
        (ppid, 1, "-zsh"),
        (1, 0, "launchd"),
    ]);
    let _tty = {
        crate::claims::set_test_stdin_tty(Some(true));
        crate::claims::proof_tests::TtyGuard
    };

    let mut params = json!({"promote": ["alpha"], "hand_off": true});
    let mut name = String::new();
    match plan(&mut params, &mut name, "bg") {
        Ok(Some(_)) => {}
        other => panic!("the operator-driven hand-off did not plan: {other:?}"),
    }
    assert_eq!(params.get("split"), Some(&json!("right")));
    assert_eq!(
        params.get("from"),
        Some(&json!("kara")),
        "the anchor names the vacating holder row"
    );
    assert_eq!(params.get("portal_new"), Some(&json!(true)));
    assert_eq!(params.get("hand_off_placement"), Some(&json!(true)));
}

/// A `--spawned-by` word never outranks the captured caller as grantor.
#[test]
fn a_named_parent_grants_only_when_no_caller_was_captured() {
    assert_eq!(
        grantor(Some("s-caller"), Some("s-named-higher")),
        "s-caller"
    );
    assert_eq!(grantor(None, Some("s-named")), "s-named");
    assert_eq!(grantor(None, None), "human");
}
