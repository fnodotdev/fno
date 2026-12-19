use super::*;

fn seed_route_dir(tag: &str, files: &[(&str, serde_json::Value)]) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "fno-route-rec-{tag}-{}-{}",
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

fn route_env(model: &str, provider: &str, sandboxed: bool, floor: bool) -> serde_json::Value {
    let mut env = serde_json::json!({
        "ANTHROPIC_MODEL": model,
        "FNO_ROUTE_PROVIDER": provider,
    });
    if floor {
        env["ANTHROPIC_API_KEY"] = "".into();
        env["ANTHROPIC_BASE_URL"] = "".into();
    } else {
        env["ANTHROPIC_BASE_URL"] = "https://repro.invalid/api/anthropic".into();
        if let Some(map) = env.as_object_mut() {
            map.insert(
                "ANTHROPIC_AUTH_TOKEN".to_string(),
                serde_json::Value::String("secret-token".into()),
            );
        }
    }
    let mut v = serde_json::json!({ "env": env });
    if sandboxed {
        v["sandbox"] = serde_json::json!({"workspace": "/some/worktree"});
    }
    v
}

fn bare_row_transcript(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "route-rec-{tag}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::write(
            &path,
            format!(
                r#"{{"type":"attachment","attachment":{{"type":"model","identity":{{"modelId":"glm-5.3-flash[1m]","marketingName":null}}}},"type":"attachment"}}"#
            ),
        )
        .unwrap();
    path
}

#[test]
fn recover_refuses_with_the_recipe_when_no_usable_route_answers() {
    // AC2-ERR: a bare glm-born row over only a sandboxed route file
    // refuses with the --account recipe; recovery never guesses.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = seed_route_dir(
        "recover-sand",
        &[("sand", route_env("glm-5.3-flash[1m]", "zai", true, false))],
    );
    std::env::set_var("FNO_ROUTE_SETTINGS_DIR", &base);
    let projects = std::env::temp_dir().join(format!("route-rec-projects-{}", std::process::id()));
    let slug = projects.join("slug-proj");
    std::fs::create_dir_all(&slug).unwrap();
    let transcript = bare_row_transcript("recover-err");
    std::fs::copy(
        &transcript,
        slug.join("77770005-2222-3333-4444-555555555555.jsonl"),
    )
    .unwrap();
    let answer = recover(
        crate::resume_pin::RowPins::default(),
        "77770005-2222-3333-4444-555555555555",
        &projects,
    );
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    std::fs::remove_dir_all(&base).ok();
    std::fs::remove_dir_all(&projects).ok();
    std::fs::remove_file(&transcript).ok();
    let text = answer.expect_err("no usable route refuses");
    assert!(text.contains("fno agent spawn --account <id>"), "{text}");
}

#[test]
fn persist_refines_the_provider_and_fills_empty_fields() {
    // AC2-EDGE, revised: the recovered route is the spawn contract's own
    // fact, so the provider slot refines whatever provisional stamp the
    // row carried (the adopt mint's first-party default or the load
    // backfill). The other slots keep fill-only-empty, and `model` is
    // never written.
    let _root = crate::paths::DeclaredRoot::declare("persist_fills_only_empty_fields");
    let dir = std::env::temp_dir().join(format!(
        "route-rec-reg-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let reg = dir.join("registry.json");
    let sid = "77770006-2222-3333-4444-555555555555";
    crate::state::update_registry(&reg, |r| {
        r.entries.push(crate::state::RegistryEntry {
            name: "wk-test".into(),
            harness: Some("claude".into()),
            harness_session_id: Some(sid.into()),
            provider: Some("anthropic".into()),
            model: Some("claude-opus-5".into()),
            requested_model: Some("claude-opus-5".into()),
            ..Default::default()
        });
    })
    .unwrap();
    let recovered = Recovered {
        provider: "zai".into(),
        model: "glm-5.3-flash[1m]".into(),
        route_settings_path: "/routes/zai.json".into(),
    };
    assert!(persist(&reg, sid, &recovered).unwrap());
    let loaded = crate::state::load_registry(&reg).unwrap();
    let e = &loaded.entries[0];
    assert_eq!(e.provider.as_deref(), Some("zai"));
    assert_eq!(e.model.as_deref(), Some("claude-opus-5"));
    assert_eq!(e.requested_model.as_deref(), Some("claude-opus-5"));
    assert_eq!(e.route_settings_path.as_deref(), Some("/routes/zai.json"));
    assert_eq!(e.launch_account.as_deref(), Some("default"));
    // A second run records nothing new.
    assert!(!persist(&reg, sid, &recovered).unwrap());
    std::fs::remove_dir_all(&dir).ok();
}
