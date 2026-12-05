use super::*;

#[test]
fn a_worker_starts_with_the_plugin_and_no_user_sources() {
    let root = std::path::Path::new("/p/fno");
    assert_eq!(
        blank_slate_tokens(&[], Some(root)),
        [
            "--setting-sources",
            "project,local",
            "--strict-mcp-config",
            "--plugin-dir",
            "/p/fno"
        ]
    );
    assert_eq!(
        blank_slate_tokens(&[], None),
        ["--setting-sources", "project,local", "--strict-mcp-config"]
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
}

#[test]
fn a_passthrough_flag_keeps_its_own_value() {
    let pass: Vec<String> = ["--setting-sources", "user", "--plugin-dir", "/mine"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        blank_slate_tokens(&pass, Some(std::path::Path::new("/p/fno"))),
        ["--strict-mcp-config"]
    );
}

#[test]
fn a_configured_mcp_config_widens_the_blank_slate_and_a_passthrough_wins() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(
        dir.path().join(".fno/config.toml"),
        "[agents.claude]\nmcp_config = [\"/m/a.json\", \"/m/b.json\"]\n",
    )
    .unwrap();
    assert_eq!(
        mcp_config_tokens(&[], dir.path()),
        ["--mcp-config", "/m/a.json", "--mcp-config", "/m/b.json"]
    );
    let pass = vec!["--mcp-config".to_string(), "/mine.json".to_string()];
    assert!(mcp_config_tokens(&pass, dir.path()).is_empty());
    let empty = tempfile::tempdir().unwrap();
    assert!(mcp_config_tokens(&[], empty.path()).is_empty());
}
