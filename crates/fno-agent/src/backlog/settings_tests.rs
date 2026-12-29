use super::*;

#[test]
fn the_state_dir_carrier_outranks_config_and_home() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", "/pinned-state");

    assert_eq!(state_dir(), Some(PathBuf::from("/pinned-state")));

    match prior {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
}

#[test]
fn detect_matches_the_normalized_work_map_path() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("settings.yaml");
    std::fs::write(
        &cfg,
        "work:\n  projects:\n    my-proj:\n      path: /repo/my-proj\n",
    )
    .unwrap();
    let prior = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", &cfg);

    // The dot-dot walk normalizes back to the mapped path.
    assert_eq!(
        detect_project(Some("/repo/my-proj/./x/..")).as_deref(),
        Some("my-proj")
    );
    assert_eq!(detect_project(Some("/elsewhere")), None);

    match prior {
        Some(v) => std::env::set_var("FNO_CONFIG", v),
        None => std::env::remove_var("FNO_CONFIG"),
    }
}

#[test]
fn missing_config_yields_the_documented_default() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.toml");
    assert_eq!(resolved_node_id_prefix_over(&[missing]).as_deref(), Ok("x"));
    assert_eq!(resolved_node_id_prefix_over(&[]).as_deref(), Ok("x"));
}

#[test]
fn unreadable_config_names_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("broken.toml");
    std::fs::write(&cfg, "backlog.id_prefix = [ not toml").unwrap();
    let err = resolved_node_id_prefix_over(&[cfg]).unwrap_err();
    assert!(err.0.contains("broken.toml"), "{err}");
}

#[test]
fn a_non_string_prefix_value_refuses_instead_of_defaulting() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("wrong-type.toml");
    std::fs::write(&cfg, "backlog.id_prefix = 123\n").unwrap();
    assert!(resolved_node_id_prefix_over(&[cfg]).is_err());
}

#[test]
fn normalized_prefix_strips_the_trailing_dash() {
    let dir = tempfile::tempdir().unwrap();
    let dashed = dir.path().join("dashed.toml");
    std::fs::write(&dashed, "backlog.id_prefix = \"x-\"\n").unwrap();
    assert_eq!(resolved_node_id_prefix_over(&[dashed]).as_deref(), Ok("x"));
    let plain = dir.path().join("plain.toml");
    std::fs::write(&plain, "backlog.id_prefix = \"x\"\n").unwrap();
    assert_eq!(resolved_node_id_prefix_over(&[plain]).as_deref(), Ok("x"));
    let upper = dir.path().join("upper.toml");
    std::fs::write(&upper, "backlog.id_prefix = \"X-\"\n").unwrap();
    assert!(resolved_node_id_prefix_over(&[upper]).is_err());
}

#[test]
fn the_walk_takes_the_first_candidate_carrying_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.yaml");
    std::fs::write(&first, "backlog:\n  id_prefix: t-\n").unwrap();
    let second = dir.path().join("second.toml");
    std::fs::write(&second, "backlog.id_prefix = \"q\"\n").unwrap();
    assert_eq!(
        resolved_node_id_prefix_over(&[first, second]).as_deref(),
        Ok("t")
    );
}

#[test]
fn daemon_project_root_accepts_a_project_without_eval_bank_and_falls_back_home() {
    let project = tempfile::tempdir().unwrap();
    let home = std::path::PathBuf::from("/home/fallback");
    assert_eq!(
        super::daemon_project_root_from(vec![project.path().to_path_buf()], home.clone()),
        project.path()
    );
    assert!(!project.path().join("evals/bank").exists());
    assert_eq!(super::daemon_project_root_from(vec![], home.clone()), home);
}
