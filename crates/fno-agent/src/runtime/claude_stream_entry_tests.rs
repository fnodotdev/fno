use super::*;

/// The moved stream-lane worker argv: selector + claim pair present, the
/// child argv follows `--`, the resume target is the FULL uuid.
#[test]
fn claude_stream_worker_args_carry_stream_flags_and_child_argv() {
    let child = crate::provider::claude_stream_json_resume_argv("U-9");
    let args = claude_stream_worker_args(
        "sw9",
        std::path::Path::new("/home/agents"),
        std::path::Path::new("/work"),
        "U-9",
        "stream:sw9",
        &child,
    );
    assert!(args.contains(&"--stream".to_string()));
    assert_eq!(
        args.iter()
            .position(|a| a == "--session-uuid")
            .map(|i| &args[i + 1]),
        Some(&"U-9".to_string())
    );
    assert_eq!(
        args.iter()
            .position(|a| a == "--holder")
            .map(|i| &args[i + 1]),
        Some(&"stream:sw9".to_string())
    );
    let sep = args
        .iter()
        .position(|a| a == "--")
        .expect("missing -- separator");
    assert_eq!(&args[sep + 1..], child.as_slice());
    assert_eq!(child[0], "claude");
    assert!(child.contains(&"--resume".to_string()) && child.contains(&"U-9".to_string()));
}

fn claude_row(name: &str, uuid: &str) -> RegistryEntry {
    RegistryEntry {
        harness: Some("claude".into()),
        name: name.into(),
        short_id: "sw000".into(),
        claude_session_uuid: Some(uuid.into()),
        host_mode: Some(crate::state::HOST_MODE_INTERACTIVE.into()),
        status: AgentStatus::Exited,
        created_at: "2026-09-21T00:00:00Z".into(),
        cwd: "/tmp".into(),
        project_root: "/tmp".into(),
        ..Default::default()
    }
}

fn hermetic_routes_and_projects(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let base = std::env::temp_dir().join(format!(
        "cse-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let routes = base.join("routes");
    let projects = base.join("projects").join("-tmp-proj");
    std::fs::create_dir_all(&routes).unwrap();
    std::fs::create_dir_all(&projects).unwrap();
    (routes, projects)
}

#[test]
fn routed_row_refuses_naming_the_resume_door() {
    let mut reg = Registry::default();
    reg.entries.push(claude_row("first", "uuid-routed-1"));
    reg.entries[0].route_settings_path = Some("/tmp/x20ac-route.json".into());
    let err = stream_child_argv("uuid-routed-1", &reg).unwrap_err();
    assert!(err.contains("recorded route"), "{err}");
    assert!(err.contains("fno agent session resume first"), "{err}");
}

#[test]
fn unrouted_row_pins_the_recorded_model() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (routes, _projects) = hermetic_routes_and_projects("unrouted-row");
    std::env::set_var("FNO_ROUTE_SETTINGS_DIR", &routes);
    let mut reg = Registry::default();
    let mut row = claude_row("opus", "uuid-opus-1");
    row.requested_model = Some("claude-opus-5".into());
    reg.entries.push(row);

    let argv = stream_child_argv("uuid-opus-1", &reg).unwrap();
    let base = crate::provider::claude_stream_json_resume_argv("uuid-opus-1");
    assert_eq!(
        argv,
        [base, vec!["--model".into(), "claude-opus-5".into()]].concat()
    );
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    std::fs::remove_dir_all(routes.parent().unwrap()).ok();
}

#[test]
fn rowless_glm_transcript_refuses_with_the_route_remedy() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (routes, projects) = hermetic_routes_and_projects("rowless-glm");
    std::fs::write(
        routes.join("zai-glm.json"),
        r#"{"env": {"ANTHROPIC_MODEL": "glm-5.3-flash[1m]", "FNO_ROUTE_PROVIDER": "zai"}}"#,
    )
    .unwrap();
    std::fs::write(
            projects.join("a1b2c3d4-1111-4111-8111-111111111111.jsonl"),
            r#"{"type":"attachment","attachment":{"type":"model","identity":{"modelId":"glm-5.3-flash[1m]","marketingName":null}}}"#,
        )
        .unwrap();
    std::env::set_var("FNO_ROUTE_SETTINGS_DIR", &routes);
    std::env::set_var(
        crate::claude_drive::PROJECTS_DIR_ENV,
        projects.parent().unwrap(),
    );

    let reg = Registry::default();
    let err = stream_child_argv("a1b2c3d4-1111-4111-8111-111111111111", &reg).unwrap_err();
    assert!(
        err.contains("seed a new session on a lane that names zai"),
        "{err}"
    );
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    std::env::remove_var(crate::claude_drive::PROJECTS_DIR_ENV);
    std::fs::remove_dir_all(routes.parent().unwrap()).ok();
}
