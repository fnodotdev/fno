use super::*;
use serde_json::json;

fn route_env(model: &str, provider: &str) -> Value {
    json!({
        "env": {
            "ANTHROPIC_MODEL": model,
            "FNO_ROUTE_PROVIDER": provider,
            "ANTHROPIC_BASE_URL": "https://repro.invalid/api/anthropic",
            "ANTHROPIC_AUTH_TOKEN": "secret-token",
        }
    })
}

fn seed_route_dir(tag: &str, files: &[(&str, Value)]) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "resume-rr-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    for (i, (name, payload)) in files.iter().enumerate() {
        std::fs::write(
            base.join(format!("{i:04}-{name}.json")),
            payload.to_string(),
        )
        .unwrap();
    }
    base
}

fn temp_home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "resume-rr-home-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn seed_row(reg_path: &Path, sid: &str, route_path: &str, cwd: &Path) -> Value {
    crate::state::update_registry(reg_path, |reg| {
        reg.entries.push(crate::state::RegistryEntry {
            name: "rr-test".into(),
            harness: Some("claude".into()),
            harness_session_id: Some(sid.into()),
            claude_session_uuid: Some(sid.into()),
            short_id: "77770021".into(),
            provider: Some("anthropic".into()),
            requested_model: Some("claude-haiku-5-5".into()),
            route_settings_path: Some(route_path.to_string()),
            launch_account: Some("default".into()),
            cwd: cwd.to_string_lossy().into_owned(),
            ..Default::default()
        });
    })
    .unwrap();
    let registry = crate::state::load_registry(reg_path).unwrap();
    serde_json::to_value(&registry.entries[0]).unwrap()
}

#[test]
fn reroute_restamps_the_row_and_reentry_carries_the_new_route() {
    // AC3-HP: a stopped claude row on route A and a recorded file for
    // route B; apply restamps the row, and the reentry plan takes
    // bg-resume with route B under the same session id.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = seed_route_dir(
        "ac3",
        &[
            ("old", route_env("claude-haiku-5-5", "anthropic")),
            ("new", route_env("glm-5.3-flash[1m]", "zai")),
        ],
    );
    let file = |name: &str| base.join(name).to_string_lossy().into_owned();
    let old = file("0000-old.json");
    let new = file("0001-new.json");
    std::env::set_var("FNO_ROUTE_SETTINGS_DIR", &base);
    let home_dir = temp_home("ac3");
    let saved_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home_dir);
    let saved_agents_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &home_dir);
    let reg_path = home_dir.join("registry.json");
    let sid = "77770021-2222-3333-4444-555555555555";
    let entry = seed_row(&reg_path, sid, &old, &home_dir.as_path());
    let home = crate::paths::AgentsHome::from_env();

    let updated =
        apply(&home, &entry, "zai/glm-5.3-flash[1m]").expect("a recorded route file answers");
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    assert_eq!(updated.get("provider").and_then(Value::as_str), Some("zai"));
    assert_eq!(
        updated.get("requested_model").and_then(Value::as_str),
        Some("glm-5.3-flash[1m]")
    );
    // The reused route-B file belongs to no session; the row records its
    // own twin, carrying route B's bytes.
    let twin = file(&format!("session-{sid}.json"));
    assert_eq!(
        updated.get("route_settings_path").and_then(Value::as_str),
        Some(twin.as_str())
    );
    assert_eq!(std::fs::read(&twin).unwrap(), std::fs::read(&new).unwrap());

    let plan = crate::reentry::resolve_reentry(
        &reg_path,
        "rr-test",
        crate::reentry::ReentryTransition::Resume,
        None,
        None,
    )
    .expect("the restamped row resolves");
    match &saved_home {
        Some(h) => std::env::set_var("HOME", h),
        None => std::env::remove_var("HOME"),
    }
    match &saved_agents_home {
        Some(h) => std::env::set_var("FNO_AGENT_HOME", h),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    assert_eq!(plan.mechanism, "bg-resume");
    for token in ["--bg", "--resume", sid, "--settings", twin.as_str()] {
        assert!(
            plan.argv.iter().any(|a| a == token),
            "{token} missing from {:?}",
            plan.argv
        );
    }
    std::fs::remove_dir_all(&base).ok();
    std::fs::remove_dir_all(&home_dir).ok();
}

#[test]
fn a_listed_job_is_cleared_so_the_new_route_continues_the_same_session() {
    let dir = tempfile::tempdir().unwrap();
    let session = "9dd72851-aab5-4517-9cbc-a1f2e62017f4";
    let mut job = crate::claude_roster::ClaudeAgentRow::new("436aaa74", Some("blocked"));
    job.session_id = Some(session.into());
    let home = crate::claude_ask::ClaudeHome::at(dir.path())
        .with_listing(crate::claude_roster::ClaudeAgentsSnapshot::known(vec![job]));
    let (short, listing) = home.resolve_job(session, "9dd72851", None);
    assert_eq!(short, "436aaa74");
    assert_eq!(job_clearing(&listing, false), (true, true));
    assert!(home.resolve_job(session, &short, None).1.is_running());
    let (short, listing) = home.resolve_job("different-session", "9dd72851", None);
    assert_eq!(short, "9dd72851");
    assert_eq!(job_clearing(&listing, false), (false, false));

    // A listed claude job answers a flagged bg-resume with a COPY in any
    // state, so the re-route removes it; a job still running (a 429
    // stall reads blocked) stops first. An unlisted session stops only
    // when a live argv holds it, and an unread listing clears nothing.
    let listed = |state: &str| JobListing::Listed(Some(state.to_string()));
    assert_eq!(job_clearing(&listed("blocked"), false), (true, true));
    assert_eq!(job_clearing(&listed("working"), false), (true, true));
    assert_eq!(job_clearing(&listed("stopped"), false), (false, true));
    assert_eq!(job_clearing(&JobListing::Unlisted, true), (true, false));
    assert_eq!(job_clearing(&JobListing::Unlisted, false), (false, false));
    assert_eq!(job_clearing(&JobListing::Unread, false), (false, false));
}

#[test]
fn config_dir_conflict_names_the_dir_and_lets_matching_roots_pass() {
    // AC4-ERR: the transcript lives under a different config dir than the
    // account reads; the refusal names CLAUDE_CONFIG_DIR. Same dir: none.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home_dir = temp_home("ac4");
    let saved_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home_dir);
    let slug = home_dir.join(".claude").join("projects").join("slug-proj");
    std::fs::create_dir_all(&slug).unwrap();
    let sid = "77770022-2222-3333-4444-555555555555";
    std::fs::write(slug.join(format!("{sid}.jsonl")), "{}").unwrap();
    let shared = shared_config_dir();
    let elsewhere = home_dir.join("iso-config");

    let refusal = config_dir_conflict(sid, &elsewhere)
        .expect("a transcript under the shared root conflicts with another dir");
    assert!(refusal.contains("CLAUDE_CONFIG_DIR"), "{refusal}");
    assert!(config_dir_conflict(sid, &shared).is_none());
    match &saved_home {
        Some(h) => std::env::set_var("HOME", h),
        None => std::env::remove_var("HOME"),
    }
    std::fs::remove_dir_all(&home_dir).ok();
}

#[test]
fn reroute_refuses_an_unresolvable_route_before_touching_anything() {
    // AC5-ERR: a route no recorded file serves and no lane resolves
    // refuses naming the route, and the row keeps its recorded route.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = seed_route_dir(
        "ac5",
        &[("old", route_env("claude-haiku-5-5", "anthropic"))],
    );
    let old = base.join("0000-old.json").to_string_lossy().into_owned();
    std::env::set_var("FNO_ROUTE_SETTINGS_DIR", &base);
    let home_dir = temp_home("ac5");
    let saved_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home_dir);
    let saved_agents_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &home_dir);
    let reg_path = home_dir.join("registry.json");
    let sid = "77770023-2222-3333-4444-555555555555";
    let entry = seed_row(&reg_path, sid, &old, &home_dir.as_path());
    let home = crate::paths::AgentsHome::from_env();

    let err =
        apply(&home, &entry, "no-such-lane-x/glm-9").expect_err("an unresolvable route refuses");
    match &saved_home {
        Some(h) => std::env::set_var("HOME", h),
        None => std::env::remove_var("HOME"),
    }
    match &saved_agents_home {
        Some(h) => std::env::set_var("FNO_AGENT_HOME", h),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    assert!(err.contains("no-such-lane-x"), "{err}");
    let loaded = crate::state::load_registry(&reg_path).unwrap();
    let row = &loaded.entries[0];
    assert_eq!(row.provider.as_deref(), Some("anthropic"));
    assert_eq!(row.route_settings_path.as_deref(), Some(old.as_str()));
    assert_eq!(row.requested_model.as_deref(), Some("claude-haiku-5-5"));
    std::fs::remove_dir_all(&base).ok();
    std::fs::remove_dir_all(&home_dir).ok();
}
