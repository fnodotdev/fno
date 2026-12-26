use super::*;

#[test]
fn a_worker_starts_with_the_plugin_and_no_user_sources() {
    let root = std::path::Path::new("/p/fno");
    assert_eq!(
        blank_slate_tokens(&[], Some(root), None),
        [
            "--setting-sources",
            "project,local",
            "--strict-mcp-config",
            "--plugin-dir",
            "/p/fno"
        ]
    );
    assert_eq!(
        blank_slate_tokens(&[], None, None),
        ["--setting-sources", "project,local", "--strict-mcp-config"]
    );
    // AC9: a kit rides as a second --plugin-dir, right after fno's.
    assert_eq!(
        blank_slate_tokens(&[], Some(root), Some(std::path::Path::new("/k/growth"))),
        [
            "--setting-sources",
            "project,local",
            "--strict-mcp-config",
            "--plugin-dir",
            "/p/fno",
            "--plugin-dir",
            "/k/growth"
        ]
    );
}

#[test]
fn every_settings_file_a_worker_reads_turns_auto_memory_off() {
    let rules = crate::spawn::auto_approve::Rules {
        allow: Vec::new(),
        ask: Vec::new(),
    };
    let bytes = crate::route_settings::payload_bytes(&serde_json::Map::new(), None, &rules);
    let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        doc.pointer("/autoMemoryEnabled"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        doc.pointer("/skipDangerousModePermissionPrompt"),
        Some(&serde_json::json!(true))
    );
}

#[test]
fn a_passthrough_flag_keeps_its_own_value() {
    let pass: Vec<String> = ["--setting-sources", "user", "--plugin-dir", "/mine"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        blank_slate_tokens(&pass, Some(std::path::Path::new("/p/fno")), None),
        ["--strict-mcp-config"]
    );
    // AC10: a caller's own --plugin-dir still drops fno's, but the kit pair
    // still lands.
    assert_eq!(
        blank_slate_tokens(
            &pass,
            Some(std::path::Path::new("/p/fno")),
            Some(std::path::Path::new("/k/growth"))
        ),
        ["--strict-mcp-config", "--plugin-dir", "/k/growth"]
    );
}

#[test]
fn a_configured_mcp_config_widens_the_blank_slate_and_a_passthrough_wins() {
    // FNO_CONFIG pins the one config the reader sees, so neither a parallel
    // config test nor the machine's own config reaches the assertions.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved = std::env::var_os("FNO_CONFIG");
    let dir = tempfile::tempdir().unwrap();
    let pinned = dir.path().join("config.toml");
    std::fs::write(
        &pinned,
        "[agents.claude]\nmcp_config = [\"/m/a.json\", \"/m/b.json\"]\n",
    )
    .unwrap();
    std::env::set_var("FNO_CONFIG", &pinned);
    let widened = mcp_config_tokens(&[], dir.path());
    let pass = vec!["--mcp-config".to_string(), "/mine.json".to_string()];
    let passthrough_wins = mcp_config_tokens(&pass, dir.path());
    std::fs::write(&pinned, "schema_version = 1\n").unwrap();
    let unset = mcp_config_tokens(&[], dir.path());
    match saved {
        Some(v) => std::env::set_var("FNO_CONFIG", v),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    assert_eq!(
        widened,
        ["--mcp-config", "/m/a.json", "--mcp-config", "/m/b.json"]
    );
    assert!(passthrough_wins.is_empty());
    assert!(unset.is_empty());
}

#[test]
fn a_bg_bypass_launch_keeps_the_user_source_and_every_other_mode_does_not() {
    let argv = |mode: &str| -> Vec<String> {
        ["claude", "--bg", "--permission-mode", mode]
            .iter()
            .map(|s| s.to_string())
            .collect()
    };
    let sources = |mode: &str| {
        let mut blank = blank_slate_tokens(&argv(mode), None, None);
        crate::claude_ask::widen_sources_for_bg_bypass(&mut blank, &argv(mode));
        blank.get(1).cloned().unwrap_or_default()
    };
    assert_eq!(sources("bypassPermissions"), "user,project,local");
    assert_eq!(sources("acceptEdits"), "project,local");
}

#[test]
fn a_declared_server_mode_rides_the_argv_only_while_the_spawn_names_no_posture() {
    let fence = |tokens: &[&str]| -> Vec<String> { tokens.iter().map(|s| s.to_string()).collect() };
    let argv = |passthrough: &[&str], declared: Option<&str>| {
        declared_mode_tokens(&fence(passthrough), declared)
    };
    assert_eq!(
        argv(&[], Some("bypassPermissions")),
        ["--permission-mode", "bypassPermissions"]
    );
    assert!(argv(&["--permission-mode", "plan"], Some("bypassPermissions")).is_empty());
    assert!(argv(&["--yolo"], Some("bypassPermissions")).is_empty());
    assert!(argv(&[], None).is_empty());

    let mut ctx = PaneContext::simple("claude", "/tmp");
    ctx.passthrough = fence(&["--model", "m"]);
    let core = claude_core_argv(&ctx, "", None, Some("dontAsk")).expect("argv");
    let at = |tok: &str| core.iter().position(|t| t == tok).expect(tok);
    assert!(at("--permission-mode") < at("--model"));
    assert_eq!(core.iter().filter(|t| *t == "--permission-mode").count(), 1);
}

/// AC8 + AC9 over the whole pane argv: a kit changes nothing but adds the
/// one `--plugin-dir` pair right after fno's.
#[test]
fn a_kit_changes_only_its_own_plugin_dir_pair_in_the_whole_argv() {
    let without = PaneContext::simple("claude", "/tmp");
    let mut with_kit = PaneContext::simple("claude", "/tmp");
    with_kit.kit = Some(std::path::PathBuf::from("/k/growth"));
    let plain = claude_core_argv(&without, "", None, None).expect("argv");
    let mut kitted = claude_core_argv(&with_kit, "", None, None).expect("argv");
    let pos = kitted
        .iter()
        .position(|t| t == "/k/growth")
        .expect("kit dir token");
    kitted.drain(pos - 1..=pos);
    assert_eq!(plain, kitted);
}
