use super::*;
use crate::claude_ask::ClaudeHome;
use crate::claude_roster::{ClaudeAgentRow, ClaudeAgentsSnapshot};
use crate::state::Registry;

const SECRET: &str = "zai-secret-token";

/// A claude home whose `claude agents --json --all` lists `shorts`: the
/// one fact the respawn arm reads. An empty listing is the unlisted case.
fn staged_home(shorts: &[&str]) -> (tempfile::TempDir, ClaudeHome) {
    let dir = tempfile::tempdir().unwrap();
    let home = ClaudeHome::at(dir.path()).with_listing(ClaudeAgentsSnapshot::known(
        shorts
            .iter()
            .map(|s| ClaudeAgentRow::new(s, Some("stopped")))
            .collect(),
    ));
    (dir, home)
}

fn row(name: &str) -> RegistryEntry {
    RegistryEntry {
        substrate: None,
        node: None,
        name: name.into(),
        short_id: String::new(),
        legacy_provider: String::new(),
        provider: None,
        model: None,
        model_basis: None,
        effort: None,
        cwd: std::env::temp_dir().to_string_lossy().to_string(),
        project_root: String::new(),
        session_id: None,
        claude_session_uuid: None,
        messaging_socket_path: None,
        codex_session_id: None,
        gemini_session_id: None,
        mcp_channel_id: None,
        host_mode: None,
        cc_session_id: None,
        status: crate::AgentStatus::Live,
        last_message_at: None,
        created_at: "2026-08-27T00:00:00Z".into(),
        pid: None,
        pid_start_time: None,
        keeper_child_pid: None,
        log_path: None,
        last_reconciled_at: None,
        inside_leg: None,
        exited_at: None,
        mux: None,
        screen_state: None,
        role_level: None,
        role_scope: None,
        role_grantor: None,
        route_settings_path: None,
        fno_id: None,
        delivery_policy: None,
        origin: None,
        spawn_trigger: None,
        spawned_by_session: None,
        spawned_by_harness: None,
        spawned_by_cwd: None,
        legacy_claude_short_id: None,
        harness: Some("claude".into()),
        harness_session_id: None,
        predecessor_session_ids: Vec::new(),
        forked_from_session_id: None,
        launch_account: None,
        related_session_id: None,
        sandbox_posture: None,
        git_grant: None,
        ..Default::default()
    }
}

fn reg(entries: Vec<RegistryEntry>) -> Registry {
    Registry {
        schema_version: crate::state::REGISTRY_SCHEMA_VERSION,
        entries,
        ..Default::default()
    }
}

fn binding_ok(id: &str) -> Result<Option<String>, String> {
    if id == "makers" {
        Ok(Some("/acct/makers/cfg".into()))
    } else {
        Err(format!("account {id:?} is not registered"))
    }
}

fn write_route(path: &std::path::Path, floor_only: bool) {
    let env = if floor_only {
        serde_json::json!({
            "ANTHROPIC_API_KEY": "",
            "ANTHROPIC_BASE_URL": "",
            "FNO_ROUTE_PROVIDER": "zai",
        })
    } else {
        serde_json::json!({
            "ANTHROPIC_BASE_URL": "https://repro.invalid/api/anthropic",
            "ANTHROPIC_AUTH_TOKEN": SECRET,
            "FNO_ROUTE_PROVIDER": "zai",
        })
    };
    std::fs::write(path, serde_json::json!({"env": env}).to_string()).unwrap();
}

/// A usable zai route file for glm-5.3-flash[1m]: what route_file_for
/// and provider_from_route_settings both search for.
fn write_glm_route(path: &std::path::Path) {
    let env = serde_json::json!({
        "ANTHROPIC_MODEL": "glm-5.3-flash[1m]",
        "ANTHROPIC_BASE_URL": "https://repro.invalid/api/anthropic",
        "ANTHROPIC_AUTH_TOKEN": SECRET,
        "FNO_ROUTE_PROVIDER": "zai",
    });
    std::fs::write(path, serde_json::json!({"env": env}).to_string()).unwrap();
}

/// Stage the saved claude job state the respawn guard reads: the
/// `respawnFlags` its state.json carries.
fn stage_job_flags(home: &std::path::Path, short: &str, flags: &[&str]) {
    let jobs = ClaudeHome::at(home).jobs_dir_for(short);
    std::fs::create_dir_all(&jobs).unwrap();
    let payload = serde_json::json!({ "state": "idle", "respawnFlags": flags });
    std::fs::write(jobs.join("state.json"), payload.to_string()).unwrap();
}

/// A state root of the test's own, so no other test's record is read.
fn own_state(
    dir: &std::path::Path,
) -> (
    crate::claims::EnvVarGuard,
    std::sync::MutexGuard<'static, ()>,
) {
    let env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let state = dir.join("state");
    let guard = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", dir_str(&state));
    (guard, env)
}

/// A transcript of `sid` whose turns ran on `modes`, in that order.
fn stage_modes(home: &std::path::Path, sid: &str, modes: &[&str]) {
    let project = ClaudeHome::at(home).projects_dir().join("staged-modes");
    std::fs::create_dir_all(&project).unwrap();
    let lines: String = modes
        .iter()
        .map(|mode| format!("{{\"type\":\"user\",\"permissionMode\":\"{mode}\"}}\n"))
        .collect();
    std::fs::write(project.join(format!("{sid}.jsonl")), lines).unwrap();
}

/// A glm-born transcript for `sid` under a projects base, as the birth
/// pin this whole feature reads.
fn stage_glm_birth_transcript(projects: &std::path::Path, sid: &str) -> std::path::PathBuf {
    let slug = projects.join("staged-project");
    std::fs::create_dir_all(&slug).unwrap();
    let path = slug.join(format!("{sid}.jsonl"));
    std::fs::write(
            &path,
            r#"{"type":"attachment","attachment":{"type":"model","identity":{"modelId":"glm-5.3-flash[1m]","marketingName":null}},"type":"attachment"}
{"type":"permission-mode","permissionMode":"auto"}"#,
        )
        .unwrap();
    path
}

fn dir_str(p: &std::path::Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn route_rows() {
    let dir = std::env::temp_dir().join("reentry-test-route-a.json");
    write_route(&dir, false);
    let mut e = row("glm");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.short_id = "aaaaaaaa".into();
    e.provider = Some("zai".into());
    e.launch_account = Some("makers".into());
    e.route_settings_path = Some(dir.to_string_lossy().to_string());
    e.cwd = std::env::temp_dir().to_string_lossy().to_string();

    let (tmp, home) = staged_home(&["aaaaaaaa"]);
    // The saved launch still carries the row's route, so the respawn
    // guard lets `claude respawn` replay it (AC5-HP's healthy half).
    stage_job_flags(
        tmp.path(),
        "aaaaaaaa",
        &["--settings", &dir.to_string_lossy()],
    );
    let mut aliased = e.clone();
    let plan = resolve_reentry_with(
        &reg(vec![e]),
        "glm",
        ReentryTransition::Resume,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap();
    assert!(plan.resolved);
    assert_eq!(plan.mechanism, "respawn");
    assert_eq!(plan.claude_config_dir.as_deref(), Some("/acct/makers/cfg"));
    let want_path = dir.to_string_lossy().to_string();
    assert_eq!(
        plan.route_settings_path.as_deref(),
        Some(want_path.as_str())
    );
    // Respawn argv stays bare: `claude respawn` restarts the job from its
    // own saved launch and IGNORES extra arguments (measured warning), so
    // the recorded route rides the job state, not this argv. The route
    // file is still recorded on the plan for consumers that need it.
    assert_eq!(
        plan.argv,
        vec![
            "claude".to_string(),
            "respawn".to_string(),
            "aaaaaaaa".to_string()
        ]
    );
    assert_eq!(
        plan.route_settings_path.as_deref(),
        Some(dir.to_string_lossy().to_string()).as_deref()
    );
    assert_eq!(
        plan.env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some("/acct/makers/cfg")
    );

    // The saved launch names a different file with the same bytes (a lane
    // alias beside its hashed source): still the row's route, so respawn
    // keeps the id. A path-string compare sent this to `--bg --resume`.
    let alias = std::env::temp_dir().join("reentry-test-route-a-alias.json");
    std::fs::copy(&dir, &alias).unwrap();
    aliased.route_settings_path = Some(alias.to_string_lossy().to_string());
    let plan = resolve_reentry_with(
        &reg(vec![aliased.clone()]),
        "glm",
        ReentryTransition::Resume,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap();
    assert_eq!(plan.mechanism, "respawn");

    // A real route change on a session a live process still holds would
    // fork it under a new id, so the resume refuses instead.
    let changed = std::fs::read_to_string(&dir)
        .unwrap()
        .replace("repro.invalid", "other.invalid");
    std::fs::write(&alias, changed).unwrap();
    let live_home = home
        .clone()
        .with_live_sessions(vec!["aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into()]);
    let err = resolve_reentry_with(
        &reg(vec![aliased]),
        "glm",
        ReentryTransition::Resume,
        None,
        &binding_ok,
        &live_home,
        None,
    )
    .unwrap_err();
    assert!(err.contains("would start a copy"), "{err}");
    std::fs::remove_file(&alias).ok();

    // The ATTACH arm is a fresh interactive launch: there the recorded
    // route DOES ride the argv as --settings.
    let mut e2 = row("glm");
    e2.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e2.short_id = "aaaaaaaa".into();
    e2.provider = Some("zai".into());
    e2.launch_account = Some("makers".into());
    e2.route_settings_path = Some(dir.to_string_lossy().to_string());
    e2.cwd = std::env::temp_dir().to_string_lossy().to_string();
    let attach = resolve_reentry_with(
        &reg(vec![e2]),
        "glm",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap();
    assert_eq!(
        attach.argv,
        vec![
            "claude".to_string(),
            "attach".to_string(),
            "aaaaaaaa".to_string(),
            "--settings".to_string(),
            dir.to_string_lossy().to_string(),
        ]
    );
    // Secrets never cross the boundary: the token lives in the 0600 file
    // the plan only NAMES.
    let json = serde_json::to_string(&plan).unwrap();
    assert!(!json.contains(SECRET));

    let (_tmp, home) = staged_home(&[]);
    let dir = std::env::temp_dir().join("reentry-test-route-b.json");
    write_route(&dir, false);
    let mut e = row("glm");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.provider = Some("zai".into());
    e.route_settings_path = Some(dir.to_string_lossy().to_string());
    e.cwd = std::env::temp_dir().to_string_lossy().to_string();
    let err = resolve_reentry_with(
        &reg(vec![e]),
        "glm",
        ReentryTransition::Resume,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap_err();
    assert!(err.contains("no launch account"), "{err}");

    // The same row the test above refuses on RESUME. An attach starts no
    // process, so the namespace it would have guessed is never applied.
    let (_tmp, home) = staged_home(&[]);
    let dir = std::env::temp_dir().join("reentry-test-route-attach.json");
    write_route(&dir, false);
    let mut e = row("glm");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.provider = Some("zai".into());
    e.route_settings_path = Some(dir.to_string_lossy().to_string());
    e.cwd = std::env::temp_dir().to_string_lossy().to_string();
    let plan = resolve_reentry_with(
        &reg(vec![e]),
        "glm",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap();
    assert_eq!(plan.mechanism, "attach");
    assert!(
        !plan.env.contains_key("CLAUDE_CONFIG_DIR"),
        "{:?}",
        plan.env
    );

    let (_tmp, home) = staged_home(&[]);
    let mut e = row("glm");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.short_id = "aaaaaaaa".into();
    e.provider = Some("zai".into());
    e.launch_account = Some("makers".into());
    e.route_settings_path = Some("/nonexistent/route-settings/gone.json".into());
    e.cwd = std::env::temp_dir().to_string_lossy().to_string();
    let err = resolve_reentry_with(
        &reg(vec![e]),
        "glm",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap_err();
    assert!(err.contains("unreadable"), "{err}");

    let (_tmp, home) = staged_home(&[]);
    let dir = std::env::temp_dir().join("reentry-test-floor.json");
    write_route(&dir, true);
    let mut e = row("glm");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.short_id = "aaaaaaaa".into();
    e.launch_account = Some("makers".into());
    e.route_settings_path = Some(dir.to_string_lossy().to_string());
    e.cwd = std::env::temp_dir().to_string_lossy().to_string();
    let err = resolve_reentry_with(
        &reg(vec![e]),
        "glm",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap_err();
    assert!(err.contains("scrub floor"), "{err}");
}

#[test]
fn refusal_rows() {
    let (_tmp, home) = staged_home(&[]);
    let mut e = row("dead");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.short_id = "aaaaaaaa".into();
    e.launch_account = Some("default".into());
    e.cwd = "/no/such/dir/anywhere".into();
    let err = resolve_reentry_with(
        &reg(vec![e]),
        "dead",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap_err();
    assert!(err.contains("unreachable"), "{err}");

    let (_tmp, home) = staged_home(&[]);
    let mut e = row("blank");
    e.launch_account = Some("default".into());
    let err = resolve_reentry_with(
        &reg(vec![e]),
        "blank",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap_err();
    assert!(err.contains("no harness session id"), "{err}");

    let (_tmp, home) = staged_home(&[]);
    let mut e = row("orphan");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.short_id = "aaaaaaaa".into();
    e.launch_account = Some("removed-acct".into());
    let err = resolve_reentry_with(
        &reg(vec![e]),
        "orphan",
        ReentryTransition::Resume,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap_err();
    assert!(
        err.contains("removed-acct") && err.contains("no longer resolves"),
        "{err}"
    );

    // the operator's blocked portal press. The row's pinned
    // account no longer resolves, but the job is running and the attach
    // reaches it by transport id. The plan carries no namespace and keeps
    // the recorded id as billing provenance.
    let (_tmp, home) = staged_home(&[]);
    let mut e = row("lead-119e-reaper");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.short_id = "aaaaaaaa".into();
    e.launch_account = Some("removed-acct".into());
    let plan = resolve_reentry_with(
        &reg(vec![e]),
        "lead-119e-reaper",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap();
    assert_eq!(plan.mechanism, "attach");
    assert_eq!(plan.launch_account, "removed-acct");
    assert!(
        !plan.env.contains_key("CLAUDE_CONFIG_DIR"),
        "{:?}",
        plan.env
    );

    // The positive control for the two tests above: scoping the REFUSAL
    // must not delete the BINDING. A resolvable account still names its
    // namespace on attach, so a job under a non-default root is reachable.
    let (_tmp, home) = staged_home(&[]);
    let mut e = row("pinned");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.short_id = "aaaaaaaa".into();
    e.launch_account = Some("makers".into());
    let plan = resolve_reentry_with(
        &reg(vec![e]),
        "pinned",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap();
    assert_eq!(
        plan.env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some("/acct/makers/cfg")
    );

    let (_tmp, home) = staged_home(&[]);
    // The binding resolves the id but carries no config dir: an api-key
    // lane whose credential the secret-free plan never carries. Launching
    // bare would silently drop the account's key - refuse instead.
    let api_key_lane = |id: &str| -> Result<Option<String>, String> {
        if id == "keyacct" {
            Ok(None)
        } else {
            Err(format!("account {id:?} is not registered"))
        }
    };
    let mut e = row("keyed");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.short_id = "aaaaaaaa".into();
    e.launch_account = Some("keyacct".into());
    let err = resolve_reentry_with(
        &reg(vec![e]),
        "keyed",
        ReentryTransition::Resume,
        None,
        &api_key_lane,
        &home,
        None,
    )
    .unwrap_err();
    assert!(
        err.contains("api-key lane") && err.contains("keyacct"),
        "{err}"
    );

    let (_tmp, home) = staged_home(&["aaaaaaaa"]);
    // --cwd re-homes a row whose recorded worktree is gone: the operator's
    // live replacement outranks the recorded dir for the check and the plan.
    let mut e = row("moved");
    e.harness_session_id = Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into());
    e.short_id = "aaaaaaaa".into();
    e.launch_account = Some("default".into());
    e.cwd = "/no/such/dir/anywhere".into();
    let live = std::env::temp_dir().to_string_lossy().to_string();
    let plan = resolve_reentry_with(
        &reg(vec![e]),
        "moved",
        ReentryTransition::Resume,
        None,
        &binding_ok,
        &home,
        Some(&live),
    )
    .unwrap();
    assert_eq!(plan.cwd, live);

    let (_tmp, home) = staged_home(&[]);
    let e1 = row("dup");
    let e2 = row("dup");
    let err = resolve_reentry_with(
        &reg(vec![e1, e2]),
        "dup",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap_err();
    assert!(err.contains("ambiguous"), "{err}");

    let err = resolve_reentry_with(
        &reg(vec![row("other")]),
        "ghost",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap_err();
    assert!(err.contains("no registry row"), "{err}");

    let (_tmp, home) = staged_home(&[]);
    let mut e = row("cx");
    e.harness = Some("codex".into());
    let err = resolve_reentry_with(
        &reg(vec![e]),
        "cx",
        ReentryTransition::Attach,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap_err();
    assert!(err.contains("claude-only"), "{err}");
}

fn revive_with(listing: ClaudeAgentsSnapshot) -> Result<ReentryPlan, String> {
    revive_with_row(listing, |_| {})
}

fn revive_with_row(
    listing: ClaudeAgentsSnapshot,
    tune: impl FnOnce(&mut RegistryEntry),
) -> Result<ReentryPlan, String> {
    revive_witnessed(listing, tune, vec![])
}

fn revive_witnessed(
    listing: ClaudeAgentsSnapshot,
    tune: impl FnOnce(&mut RegistryEntry),
    live_sessions: Vec<String>,
) -> Result<ReentryPlan, String> {
    let mut e = row("tapped");
    e.harness_session_id = Some("9a1b2c3d-eeee-ffff-0000-111122223333".into());
    e.short_id = "9a1b2c3d".into();
    e.launch_account = Some("default".into());
    tune(&mut e);
    let dir = tempfile::tempdir().unwrap();
    let _state = own_state(dir.path());
    stage_modes(
        dir.path(),
        "9a1b2c3d-eeee-ffff-0000-111122223333",
        &["auto"],
    );
    let home = ClaudeHome::at(dir.path())
        .with_listing(listing)
        .with_live_sessions(live_sessions);
    resolve_reentry_with(
        &reg(vec![e]),
        "tapped",
        ReentryTransition::Revive,
        None,
        &binding_ok,
        &home,
        None,
    )
}

fn revive_plan(state: Option<&str>) -> ReentryPlan {
    let rows = state
        .map(|s| ClaudeAgentRow::new("9a1b2c3d", Some(s)))
        .into_iter()
        .collect();
    revive_with(ClaudeAgentsSnapshot::known(rows)).unwrap()
}

/// The ids of a row become parts of file paths and of the command in a refusal.
/// A row whose ids point elsewhere starts nothing and none of it is printed. A
/// saved job that names another session says nothing about this one.
#[test]
fn a_row_starts_only_with_the_files_of_its_own_session() {
    let session = "9a1b2c3d-eeee-ffff-0000-111122223333";
    let bypass = "bypassPermissions";
    let flags = ["--permission-mode", bypass];
    for (id, short, want) in [
        ("../../../forged", "9a1b2c3d", "not a UUID"),
        (session, "../../forged", "not 8 hex digits"),
        (session, "aaaa0000", "does not start"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let _state = own_state(dir.path());
        stage_modes(dir.path(), id, &["auto", bypass]);
        stage_job_flags(dir.path(), short, &flags);
        let job = ClaudeHome::at(dir.path())
            .jobs_dir_for(short)
            .join("state.json");
        let of_another = serde_json::json!({
            "sessionId": "aaaa0000-eeee-ffff-0000-111122223333",
            "respawnFlags": flags,
        });
        std::fs::write(job, of_another.to_string()).unwrap();
        let home = ClaudeHome::at(dir.path())
            .with_listing(ClaudeAgentsSnapshot::known(vec![]))
            .with_live_sessions(vec![]);
        let mut entry = row("pointed");
        entry.harness_session_id = Some(id.into());
        entry.short_id = short.into();
        entry.launch_account = Some("default".into());
        let why = resolve_reentry_with(
            &reg(vec![entry]),
            "pointed",
            ReentryTransition::Resume,
            None,
            &binding_ok,
            &home,
            None,
        )
        .unwrap_err();
        assert!(why.contains(want), "{why}");
        assert!(!why.contains("forged"), "{why}");
    }
}

/// The mode is the last one in the transcript, never the row's. The widest one
/// also needs the start behind it. Without a mode nothing starts.
#[test]
fn a_resume_has_the_mode_of_its_session() {
    let session = "9a1b2c3d-eeee-ffff-0000-111122223333";
    let (auto, bypass) = ("auto", "bypassPermissions");
    let plan_for = |modes: &[&str], job: &[&str], listed: bool| {
        let dir = tempfile::tempdir().unwrap();
        let _state = own_state(dir.path());
        stage_modes(dir.path(), session, modes);
        stage_job_flags(dir.path(), "9a1b2c3d", job);
        let rows = listed.then(|| ClaudeAgentRow::new("9a1b2c3d", Some("done")));
        let home = ClaudeHome::at(dir.path())
            .with_listing(ClaudeAgentsSnapshot::known(rows.into_iter().collect()))
            .with_live_sessions(vec![]);
        let mut entry = row("moded");
        entry.harness_session_id = Some(session.into());
        entry.short_id = "9a1b2c3d".into();
        entry.launch_account = Some("default".into());
        entry.requested_permission_mode = Some(bypass.into());
        let resume = ReentryTransition::Resume;
        resolve_reentry_with(
            &reg(vec![entry]),
            "moded",
            resume,
            None,
            &binding_ok,
            &home,
            None,
        )
    };
    let flag = "--permission-mode";
    let mode_of = |argv: &[String]| {
        let at = argv.iter().position(|token| token == flag)?;
        argv.get(at + 1).cloned()
    };
    for (modes, job, want) in [
        (vec![auto], vec![], Some(auto)),
        (vec![bypass, auto], vec![], Some(auto)),
        (vec![auto, "plan"], vec![], Some(auto)),
        (vec![bypass], vec![], Some(bypass)),
        (vec![bypass], vec!["--name", "moded"], Some(bypass)),
        (vec![auto, bypass], vec![flag, bypass], Some(bypass)),
        (vec![auto, bypass], vec![], None),
        (vec!["plan", bypass], vec![], None),
        (vec![bypass], vec![flag, auto], None),
        (vec!["plan"], vec![], None),
        (vec![], vec![], None),
    ] {
        let plan = plan_for(&modes, &job, false);
        let case = format!("{modes:?} {job:?}");
        match want {
            Some(want) => {
                let plan = plan.unwrap();
                assert_eq!(plan.mechanism, "bg-resume", "{case}");
                assert_eq!(mode_of(&plan.argv).as_deref(), Some(want), "{case}");
            }
            None => {
                let why = plan.unwrap_err();
                assert!(why.contains("does not start"), "{case}: {why}");
                assert!(
                    why.contains(&format!("--resume {session}")),
                    "{case}: {why}"
                );
            }
        }
    }

    // Respawn replays the saved launch and ignores extra arguments. A door that
    // builds its own launch beside the plan still names the mode.
    let respawn = plan_for(&[auto], &[], true).unwrap();
    assert_eq!(respawn.mechanism, "respawn");
    assert_eq!(mode_of(&respawn.argv), None);
    let mut door = vec!["claude".to_string(), "--resume".to_string()];
    respawn.carry_pins(&mut door);
    assert_eq!(mode_of(&door).as_deref(), Some(auto));
}

#[test]
fn a_tap_attaches_by_the_listed_job_after_a_session_change() {
    let session = "9dd72851-aab5-4517-9cbc-a1f2e62017f4";
    for state in ["working", "stopped"] {
        let mut job = ClaudeAgentRow::new("436aaa74", Some(state));
        job.session_id = Some(session.into());
        let mut entry = row("arlo");
        entry.harness_session_id = Some(session.into());
        entry.short_id = "9dd72851".into();
        let dir = tempfile::tempdir().unwrap();
        let home = ClaudeHome::at(dir.path())
            .with_listing(ClaudeAgentsSnapshot::known(vec![job]))
            .with_live_sessions(vec![]);
        let plan = resolve_reentry_with(
            &reg(vec![entry]),
            "arlo",
            ReentryTransition::Revive,
            None,
            &binding_ok,
            &home,
            None,
        )
        .unwrap();
        if state == "working" {
            assert_eq!(plan.argv, vec!["claude", "attach", "436aaa74"]);
        } else {
            assert_eq!(plan.mechanism, "respawn");
            assert_eq!(plan.argv.last().unwrap(), "436aaa74");
        }
    }

    // fno's rows decide an unread listing. A finished row resumes, and
    // the old unconditional refusal survives only for a row fno cannot
    // decide - a bg resume of a session that is in fact live still
    // starts a copy the pane never stops.
    let err = revive_with(ClaudeAgentsSnapshot::unknown("timed out")).unwrap_err();
    assert!(err.contains("could not be read"), "{err}");

    // AC3: a finished row (terminal status) and an unread listing take
    // the resume plan the unlisted-job arm already builds, no vendor
    // answer needed.
    let plan = revive_with_row(ClaudeAgentsSnapshot::unknown("timed out"), |e| {
        e.status = crate::AgentStatus::Exited;
    })
    .unwrap();
    assert_eq!(plan.transition, "resume");
    assert_eq!(plan.mechanism, "bg-resume");
    assert_eq!(plan.argv.get(2).map(String::as_str), Some(REVIVE_SCRIPT));

    // A crash leaves a working report and a gone pid on a pane row. It never
    // plans an attach; the live-process gate answers instead.
    let crashed = revive_with_row(ClaudeAgentsSnapshot::unknown("timed out"), |e| {
        e.mux = serde_json::from_value(serde_json::json!({"session": "main", "pane_id": 1})).ok();
        e.pid = Some(i32::MAX as u32);
        e.inside_leg = serde_json::from_value(
            serde_json::json!({"state": "working", "seq": 1, "received_at": "t"}),
        )
        .ok();
        assert!(e.mux.is_some() && e.inside_leg.is_some());
    });
    match crashed {
        Ok(plan) => assert_eq!(plan.transition, "resume"),
        Err(why) => assert!(why.contains("may still be running"), "{why}"),
    }

    // The sweep marks a crashed row exited, and it still owes the holder
    // check. A stop command's own stop does not.
    let mut swept = row("t-swept");
    swept.mux = serde_json::from_value(serde_json::json!({"session": "main", "pane_id": 1})).ok();
    swept.pid = Some(i32::MAX as u32);
    crate::liveness_sweep::apply_reconcile_change(
        &mut swept,
        Some(crate::AgentStatus::Exited),
        Some("dead"),
        "t",
    );
    assert!(swept.pid.is_none());
    assert!(crate::session_holder::resume_needs_holder_check(&swept));
    swept.stop = Some(crate::state::StopRecord {
        by: "stop-command".into(),
        at: "t".into(),
        reason: None,
    });
    assert!(!crate::session_holder::resume_needs_holder_check(&swept));

    // AC1: a gone registry pid is stale after a resume, so a live argv
    // naming the session attaches it - even when the listing is unread.
    let live = vec!["9a1b2c3d-eeee-ffff-0000-111122223333".to_string()];
    let plan = revive_witnessed(
        ClaudeAgentsSnapshot::unknown("timed out"),
        |e| e.status = crate::AgentStatus::Exited,
        live.clone(),
    )
    .unwrap();
    assert_eq!(plan.transition, "attach");
    assert_eq!(plan.argv, vec!["claude", "attach", "9a1b2c3d"]);

    // AC2: the witness decides before the vendor listing is consulted,
    // so a listing that would time out never blocks the attach.
    let plan = revive_witnessed(ClaudeAgentsSnapshot::unknown("timed out"), |_| {}, live).unwrap();
    assert_eq!(plan.transition, "attach");

    for running in ["working", "blocked", "idle"] {
        let plan = revive_plan(Some(running));
        assert_eq!(plan.transition, "attach", "{running}");
        assert_eq!(plan.argv, vec!["claude", "attach", "9a1b2c3d"], "{running}");
    }

    for dead in ["stopped", "failed", "done"] {
        let plan = revive_plan(Some(dead));
        assert_eq!(plan.transition, "revive", "{dead}");
        assert_eq!(plan.mechanism, "respawn", "{dead}");
        assert_eq!(
            plan.argv,
            vec![
                "sh",
                "-c",
                REVIVE_SCRIPT,
                "9a1b2c3d",
                "claude",
                "respawn",
                "9a1b2c3d",
            ],
            "{dead}"
        );
    }

    let plan = revive_plan(None);
    assert_eq!(plan.mechanism, "bg-resume");
    assert_eq!(
        &plan.argv[..7],
        &[
            "sh",
            "-c",
            REVIVE_SCRIPT,
            "9a1b2c3d",
            "claude",
            "--bg",
            "--resume",
        ]
    );
    assert_eq!(plan.argv[7], "9a1b2c3d-eeee-ffff-0000-111122223333");

    // The revival NAME is the row's own, whatever its status or harness:
    // an orphaned claude row and a codex row both wake under the name the
    // board and mail already know; only a uuid that never named a row
    // falls back to the wake- alias.
    let mut orphaned = row("t-claude-glm");
    orphaned.status = crate::AgentStatus::Orphaned;
    orphaned.harness_session_id = Some("9df7d6a9-dee8-4823-9c49-ce174840e15d".into());
    let mut codex = row("t-codex-worker");
    codex.harness = Some("codex".into());
    codex.status = crate::AgentStatus::Exited;
    codex.harness_session_id = Some("aaaabbbb-cccc-dddd-eeee-ffff00001111".into());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.json");
    let uuid = "12345678-cccc-dddd-eeee-ffff00001111";
    crate::wake_name::record_at(
        &dir.path().join("wake_names.json"),
        uuid,
        &crate::wake_name::Carried::named("t-recorded"),
        1,
    )
    .unwrap();
    let mut short = row("12345678");
    short.harness_session_id = Some(uuid.into());
    assert_eq!(
        wake_spawn_name(&reg(vec![short]), &path, uuid),
        "t-recorded"
    );
    let named = reg(vec![orphaned, codex]);
    let reg_path = std::path::Path::new("/nonexistent/fno/wake-test/registry.json");
    assert_eq!(
        wake_spawn_name(&named, reg_path, "9df7d6a9-dee8-4823-9c49-ce174840e15d"),
        "t-claude-glm"
    );
    assert_eq!(
        wake_spawn_name(&named, reg_path, "aaaabbbb-cccc-dddd-eeee-ffff00001111"),
        "t-codex-worker"
    );
    assert_eq!(
        wake_spawn_name(&named, reg_path, "00000000-0000-0000-0000-000000000000"),
        "wake-00000000"
    );
}

#[test]
fn bare_glm_row_without_usable_route_refuses_with_recipe() {
    // AC3-ERR: the same bare row over only a sandboxed zai route file:
    // the resolver refuses naming the spawn --resume override, and no
    // argv is built.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let routes = std::env::temp_dir().join(format!(
        "reentry-sand-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&routes).unwrap();
    let mut sand = serde_json::json!({
        "env": {
            "ANTHROPIC_MODEL": "glm-5.3-flash[1m]",
            "ANTHROPIC_BASE_URL": "https://repro.invalid/api/anthropic",
            "ANTHROPIC_AUTH_TOKEN": SECRET,
            "FNO_ROUTE_PROVIDER": "zai",
        }
    });
    sand["sandbox"] = serde_json::json!({"workspace": "/w"});
    std::fs::write(routes.join("zai.json"), sand.to_string()).unwrap();
    std::env::set_var("FNO_ROUTE_SETTINGS_DIR", &routes);
    let mut e = row("bare-glm");
    e.harness_session_id = Some("77770008-2222-3333-4444-555555555555".into());
    e.short_id = "77770008".into();
    e.cwd = std::env::temp_dir().to_string_lossy().to_string();

    let (tmp, home) = staged_home(&["77770008"]);
    stage_job_flags(tmp.path(), "77770008", &["--model", "claude-opus-5-5"]);
    stage_glm_birth_transcript(&home.projects_dir(), "77770008-2222-3333-4444-555555555555");
    let err = resolve_reentry_with(
        &reg(vec![e]),
        "bare-glm",
        ReentryTransition::Resume,
        None,
        &binding_ok,
        &home,
        None,
    )
    .unwrap_err();
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    std::fs::remove_dir_all(&routes).ok();
    assert!(err.contains("this resume restores no route"), "{err}");
    assert!(err.contains("fno agent spawn --account <id>"), "{err}");
}

#[test]
fn resolve_reentry_persists_recovered_route_on_the_row() {
    // AC4-HP: the registry-writing wrapper records the recovered route
    // on the row found by session id; `model` stays untouched.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join("reentry-test-recover-route.json");
    write_glm_route(&dir);
    std::env::set_var("FNO_ROUTE_SETTINGS_DIR", std::env::temp_dir());
    let home_dir = std::env::temp_dir().join(format!(
        "reentry-persist-home-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&home_dir).unwrap();
    stage_glm_birth_transcript(
        &ClaudeHome::at(&home_dir).projects_dir(),
        "77770012-2222-3333-4444-555555555555",
    );
    let mut e = row("bare-glm");
    e.harness_session_id = Some("77770012-2222-3333-4444-555555555555".into());
    e.short_id = "77770012".into();
    e.cwd = std::env::temp_dir().to_string_lossy().to_string();
    let reg_path = home_dir.join("registry.json");
    crate::state::update_registry(&reg_path, |r| {
        r.entries.push(e);
    })
    .unwrap();
    let saved_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home_dir);
    let plan = resolve_reentry(
        &reg_path,
        "bare-glm",
        ReentryTransition::Resume,
        None,
        None,
        None,
    );
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    match &saved_home {
        Some(h) => std::env::set_var("HOME", h),
        None => std::env::remove_var("HOME"),
    }
    let plan = plan.unwrap();
    assert_eq!(plan.mechanism, "bg-resume");
    let loaded = crate::state::load_registry(&reg_path).unwrap();
    let stored = loaded
        .entries
        .iter()
        .find(|x| x.harness_session_id.as_deref() == Some("77770012-2222-3333-4444-555555555555"))
        .unwrap();
    assert_eq!(stored.provider.as_deref(), Some("zai"));
    assert_eq!(stored.requested_model.as_deref(), Some("glm-5.3-flash[1m]"));
    assert_eq!(stored.launch_account.as_deref(), Some("default"));
    assert_eq!(stored.route_settings_path.as_deref(), Some(dir_str(&dir)));
    assert_eq!(stored.model, None);
    std::fs::remove_dir_all(&home_dir).ok();
}

/// One transcript for `sid` under the project dir that stands for `folder`,
/// whose cwd records read `cwds` oldest first.
fn stage_cwds(home: &ClaudeHome, folder: &std::path::Path, sid: &str, cwds: &[&std::path::Path]) {
    let project = home
        .projects_dir()
        .join(crate::claude_ask::claude_cwd_slug(folder));
    std::fs::create_dir_all(&project).unwrap();
    let lines: String = cwds
        .iter()
        .map(|cwd| {
            format!(
                "{{\"type\":\"user\",\"cwd\":{:?}}}\n",
                cwd.to_str().unwrap()
            )
        })
        .collect();
    std::fs::write(project.join(format!("{sid}.jsonl")), lines).unwrap();
}

#[test]
fn resume_cwd_rows() {
    const SID: &str = "11111111-2222-4333-8444-555555555555";
    let base = tempfile::tempdir().unwrap();
    let root = base.path().canonicalize().unwrap();
    let live = root.join("live-tree");
    let other = root.join("other-tree");
    let recorded = root.join("canonical");
    let gone = root.join("gone-tree");
    for dir in [&live, &other, &recorded] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let home = |name: &str| ClaudeHome::at(&root.join(name));

    let h = home("h1");
    stage_cwds(&h, &live, SID, &[&live]);
    let got = choose_resume_cwd(&h, recorded.to_str().unwrap(), SID);
    assert_eq!(got.path, live);
    assert!(got.line.contains(live.to_str().unwrap()));

    let h = home("h2");
    stage_cwds(&h, &gone, SID, &[&other, &gone]);
    let got = choose_resume_cwd(&h, recorded.to_str().unwrap(), SID);
    assert_eq!(got.path, recorded);
    assert!(got.line.contains(&format!(
        "{} is gone; resuming in {}",
        gone.display(),
        recorded.display()
    )));

    let h = home("h3");
    std::fs::create_dir_all(live.join(".git")).unwrap();
    let sub = live.join("removed").join("deep");
    stage_cwds(&h, &sub, SID, &[&sub]);
    let got = choose_resume_cwd(&h, recorded.to_str().unwrap(), SID);
    assert_eq!(got.path, live);
}
