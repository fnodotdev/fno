use super::*;

fn toks(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn the_last_model_flag_in_the_passthrough_wins() {
    assert_eq!(
        passthrough_model(&toks(&["-m", "a/x", "--model=b/y"])),
        Some("b/y")
    );
    assert_eq!(passthrough_model(&toks(&["--yolo"])), None);
}

#[test]
fn a_pane_model_on_a_declared_server_carries_the_provider_and_the_key_in_env_only() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(
        dir.path().join(".fno/config.toml"),
        "[model_routing.providers.studio64]\n\
         api_key_env = \"STUDIO64_API_KEY\"\n\
         openai = { base_url = \"http://192.168.50.234:6464/v1\" }\n",
    )
    .unwrap();
    std::env::set_var("FNO_CONFIG", dir.path().join(".fno/config.toml"));
    let key = |k: &str| (k == "STUDIO64_API_KEY").then(|| "sk-secret".to_string());
    let env = opencode_local_env("opencode", dir.path(), &toks(&["-m", "studio64/m"]), &key)
        .unwrap_or_else(|e| panic!("{}", e.line));
    let config = env
        .iter()
        .find(|(k, _)| k == "OPENCODE_CONFIG_CONTENT")
        .map(|(_, v)| v.as_str())
        .expect("the provider entry rides OPENCODE_CONFIG_CONTENT");
    assert!(config.contains("http://192.168.50.234:6464/v1"), "{config}");
    assert!(!config.contains("sk-secret"), "{config}");
    assert!(env.contains(&("STUDIO64_API_KEY".to_string(), "sk-secret".to_string())));
    assert!(
        opencode_local_env("pi", dir.path(), &toks(&["-m", "studio64/m"]), &key)
            .unwrap()
            .is_empty()
    );
    std::env::remove_var("FNO_CONFIG");
}
