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
    // The 2.x typed ride: the model merges into the provider CONTENT doc
    // (one pair, provider entry kept), a fresh schema-plus-model doc when
    // no server rides, and no doc on 1.x or an unnamed launch.
    let classified_v2 = Some((OpencodeContract::V2, Some("2.0.20".to_string())));
    let with_model = typed_model_env(
        "opencode",
        classified_v2.as_ref(),
        Some("studio64/m"),
        env.clone(),
    )
    .unwrap_or_else(|e| panic!("{}", e.line));
    let content_pair = with_model
        .iter()
        .find(|(k, _)| k == "OPENCODE_CONFIG_CONTENT")
        .expect("one CONTENT pair");
    let merged: serde_json::Value = serde_json::from_str(content_pair.1.as_str()).unwrap();
    assert_eq!(
        merged.pointer("/model"),
        Some(&serde_json::json!("studio64/m"))
    );
    assert!(
        merged.to_string().contains("http://192.168.50.234:6464/v1"),
        "{merged}"
    );
    let fresh = typed_model_env(
        "opencode",
        classified_v2.as_ref(),
        Some("studio64/m"),
        Vec::new(),
    )
    .unwrap();
    let fresh_pair = fresh
        .iter()
        .find(|(k, _)| k == "OPENCODE_CONFIG_CONTENT")
        .expect("the fresh doc rides CONTENT");
    let fresh_doc: serde_json::Value = serde_json::from_str(fresh_pair.1.as_str()).unwrap();
    assert_eq!(
        fresh_doc.pointer("/model"),
        Some(&serde_json::json!("studio64/m"))
    );
    assert!(fresh_doc.get("$schema").is_some());
    // 1.x keeps its real --model flag and carries no CONTENT doc.
    let v1 = typed_model_env(
        "opencode",
        Some(&(OpencodeContract::V1, Some("1.18.33".to_string()))),
        Some("studio64/m"),
        env.clone(),
    )
    .unwrap();
    assert_eq!(v1, env);
    // An unnamed launch runs the model the user configured: no doc.
    let unnamed = typed_model_env("opencode", classified_v2.as_ref(), None, env.clone()).unwrap();
    assert_eq!(unnamed, env);
    std::env::remove_var("FNO_CONFIG");
}
