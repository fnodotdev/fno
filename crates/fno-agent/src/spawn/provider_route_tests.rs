use super::*;

#[test]
fn caller_pinned_block_overlays_the_builtin_preset() {
    let block: toml::Table = toml::from_str(
        "[providers.zai]\n\
             base_url = \"https://project.example/anthropic\"\n\
             api_key_env = \"PROJECT_ZAI_KEY\"\n",
    )
    .expect("block parses");
    let record = record_from_block(&block, "zai").expect("zai resolves");
    assert_eq!(record.protocol, Protocol::Anthropic);
    assert_eq!(
        record.base_url.as_deref(),
        Some("https://project.example/anthropic")
    );
    assert_eq!(record.api_key_env.as_deref(), Some("PROJECT_ZAI_KEY"));
    // The preset's cheap background tier survives a partial override.
    assert_eq!(
        record
            .tier_models
            .get(&TierAlias::Haiku)
            .map(String::as_str),
        Some("glm-4.7")
    );
    // A non-builtin vendor needs a record, and a one-key record takes
    // the rest from the reach table.
    assert!(record_from_block(&block, "openrouter").is_none());
    let block: toml::Table =
        toml::from_str("[providers.openrouter]\napi_key_env = \"OPENROUTER_API_KEY\"\n")
            .expect("block parses");
    let record = record_from_block(&block, "openrouter").expect("openrouter resolves");
    assert_eq!(record.protocol, Protocol::Anthropic);
    assert_eq!(
        record.base_url.as_deref(),
        Some("https://openrouter.ai/api")
    );
}

#[test]
fn block_extra_env_replaces_the_stack_read() {
    let block: toml::Table =
        toml::from_str("[extra_env]\nCLAUDE_CODE_TIMEOUT = \"600\"\n").expect("block parses");
    let env_get = |_key: &str| Some("zk-secret".to_string());
    match claude_route_with(
        Some(&block),
        Path::new("/nonexistent-fno-cwd"),
        "zai",
        "glm-5.3",
        &RouteCtx::Peer("zai".to_string()),
        &env_get,
    ) {
        ClaudeRoute::Routed { env, .. } => assert_eq!(
            env.get("CLAUDE_CODE_TIMEOUT").map(String::as_str),
            Some("600")
        ),
        ClaudeRoute::Skipped { notices } => {
            panic!("zai with a key routes: {notices:?}")
        }
    }
}

#[test]
fn anthropic_with_no_record_runs_the_native_lane() {
    let block = toml::Table::new();
    match claude_route_with(
        Some(&block),
        Path::new("/nonexistent-fno-cwd"),
        "anthropic",
        "claude-opus-5-5",
        &RouteCtx::Peer("anthropic".to_string()),
        &|_key: &str| None,
    ) {
        ClaudeRoute::Routed { env, notices, .. } => {
            assert!(notices.is_empty(), "{notices:?}");
            assert!(!env.contains_key("ANTHROPIC_BASE_URL"), "{env:?}");
            assert!(!env.contains_key("ANTHROPIC_AUTH_TOKEN"), "{env:?}");
            for k in MODEL_ENV_KEYS {
                assert_eq!(env.get(k).map(String::as_str), Some("claude-opus-5-5"));
            }
        }
        ClaudeRoute::Skipped { notices } => panic!("anthropic is native: {notices:?}"),
    }
    // A bare tier alias never rides the env: the settings env reaches the
    // API verbatim and "opus" is not a model id there (the 2026-11-17
    // unrecognized_model launch death). The argv pin carries the alias and
    // the CLI resolves it natively, so the env answer is empty.
    match claude_route_with(
        Some(&block),
        Path::new("/nonexistent-fno-cwd"),
        "anthropic",
        "opus",
        &RouteCtx::Peer("anthropic".to_string()),
        &|_key: &str| None,
    ) {
        ClaudeRoute::Routed { env, notices, .. } => {
            assert!(notices.is_empty(), "{notices:?}");
            assert!(env.is_empty(), "{env:?}");
        }
        ClaudeRoute::Skipped { notices } => panic!("anthropic is native: {notices:?}"),
    }
}

#[test]
fn anthropic_refuses_a_model_that_is_no_alias_and_no_id() {
    let block = toml::Table::new();
    let skipped = |model: &str| match claude_route_with(
        Some(&block),
        Path::new("/nonexistent-fno-cwd"),
        "anthropic",
        model,
        &RouteCtx::Peer("anthropic".to_string()),
        &|_key: &str| None,
    ) {
        ClaudeRoute::Skipped { notices } => notices.join("; "),
        ClaudeRoute::Routed { .. } => panic!("{model} must refuse before launch"),
    };
    let line = skipped("opus-5");
    assert!(line.contains("model 'opus-5'"), "{line}");
    assert!(line.contains("--route anthropic,opus;"), "{line}");
    assert!(skipped("gpt-5").contains("--route anthropic,opus;"));
    let contract = crate::harness_capabilities::HarnessContract::packaged().unwrap();
    let models = contract
        .harness
        .get("claude")
        .and_then(|caps| caps.models.as_ref())
        .expect("the Claude picker has a packaged model list");
    for id in ["claude-opus-5-5", "claude-opus-5-6"] {
        assert!(models.iter().any(|model| model == id), "{id}");
    }
    for ok in models.iter().map(String::as_str).chain(["opus[1m]"]) {
        assert!(matches!(
            claude_route_with(
                Some(&block),
                Path::new("/nonexistent-fno-cwd"),
                "anthropic",
                ok,
                &RouteCtx::Peer("anthropic".to_string()),
                &|_key: &str| None,
            ),
            ClaudeRoute::Routed { .. }
        ));
    }
}

#[test]
fn the_zai_route_compacts_at_150k_and_anthropic_keeps_the_backstop() {
    let env_of = |block: &toml::Table, provider: &str, model: &str| match claude_route_with(
        Some(block),
        Path::new("/nonexistent-fno-cwd"),
        provider,
        model,
        &RouteCtx::Peer(provider.to_string()),
        &|_key: &str| Some("zk-secret".to_string()),
    ) {
        ClaudeRoute::Routed { env, .. } => env,
        ClaudeRoute::Skipped { notices } => panic!("{provider} routes: {notices:?}"),
    };
    let window = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
    let pct = "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE";
    let local_block: toml::Table = toml::from_str(
        r#"
[extra_env]
CLAUDE_CODE_AUTO_COMPACT_WINDOW = "210000"
GLOBAL_ONLY = "kept"
[providers.local]
api_key_env = "LOCAL_KEY"
[providers.local.anthropic]
base_url = "http://localhost:8000"
[providers.local.extra_env]
CLAUDE_CODE_AUTO_COMPACT_WINDOW = "262144"
CLAUDE_AUTOCOMPACT_PCT_OVERRIDE = "85"
CLAUDE_CODE_MAX_CONTEXT_TOKENS = "262144"
"#,
    )
    .unwrap();
    let local = env_of(&local_block, "local", "local-model");
    assert_eq!(local.get(window).map(String::as_str), Some("262144"));
    assert_eq!(local.get(pct).map(String::as_str), Some("85"));
    assert_eq!(
        local
            .get("CLAUDE_CODE_MAX_CONTEXT_TOKENS")
            .map(String::as_str),
        Some("262144")
    );
    assert_eq!(local.get("GLOBAL_ONLY").map(String::as_str), Some("kept"));
    let none = toml::Table::new();
    let zai = env_of(&none, "zai", "glm-5.3-flash[1m]");
    assert_eq!(zai.get(window).map(String::as_str), Some("200000"));
    assert_eq!(zai.get(pct).map(String::as_str), Some("75"));
    let other = env_of(&none, "anthropic", "claude-opus-5-5[1m]");
    assert_eq!(other.get(window).map(String::as_str), Some("800000"));
    assert!(!other.contains_key(pct), "{other:?}");
    let tuned: toml::Table =
        toml::from_str("[extra_env]\nCLAUDE_AUTOCOMPACT_PCT_OVERRIDE = \"50\"\n").unwrap();
    let zai = env_of(&tuned, "zai", "glm-5.3-flash[1m]");
    assert_eq!(zai.get(pct).map(String::as_str), Some("50"));
    let lan: toml::Table = toml::from_str(
        "[providers.studio64]\nprotocol = \"anthropic\"\n\
         base_url = \"http://192.168.50.234:6464\"\napi_key_env = \"K\"\n\
         [providers.hosted]\nprotocol = \"anthropic\"\n\
         base_url = \"https://api.hosted.example/v1\"\napi_key_env = \"K\"\n",
    )
    .unwrap();
    let local = env_of(&lan, "studio64", "Qwen4-35B-A3B-oQ6e-mtp");
    assert_eq!(local.get(pct).map(String::as_str), Some("65"));
    assert!(!env_of(&lan, "hosted", "m").contains_key(pct));
    assert!(is_local_host("172.31.0.9") && !is_local_host("172.32.0.9"));
    assert!(!is_local_host("10.0.0.1.evil.example"));
}

#[test]
fn endpoint_for_reads_the_protocol_table_then_the_legacy_flat_pair() {
    let block: toml::Table = toml::from_str(
        "[providers.studio]\n\
         anthropic = { base_url = \"http://10.0.0.2:6464\" }\n\
         openai = { base_url = \"http://10.0.0.2:6464/v1\", wire_api = \"chat\" }\n\
         [providers.legacy]\n\
         protocol = \"openai\"\n\
         base_url = \"http://10.0.0.3/v1\"\n",
    )
    .expect("block parses");
    let both = record_from_block(&block, "studio").expect("studio resolves");
    assert_eq!(
        both.endpoint_for("openai"),
        Some(Endpoint {
            base_url: "http://10.0.0.2:6464/v1".into(),
            wire_api: Some("chat".into()),
        })
    );
    assert_eq!(
        both.endpoint_for("anthropic").map(|e| e.base_url),
        Some("http://10.0.0.2:6464".into())
    );
    let legacy = record_from_block(&block, "legacy").expect("legacy resolves");
    assert!(legacy.endpoint_for("anthropic").is_none());
    assert_eq!(
        legacy.endpoint_for("openai").map(|e| e.base_url),
        Some("http://10.0.0.3/v1".into())
    );
    let env = |_: &str| Some("k".to_string());
    let ctx = RouteCtx::Role("tidy".into());
    let route = claude_route_with(Some(&block), Path::new("."), "legacy", "m", &ctx, &env);
    let ClaudeRoute::Skipped { notices } = route else {
        panic!("a flat openai record must not route claude");
    };
    let notice = notices.first().expect("a skip notice");
    assert!(notice.contains("which a claude worker cannot use"));
}

#[test]
fn a_declared_model_window_sets_the_claude_compact_pair_and_thinking_off() {
    let block: toml::Table = toml::from_str(
        "[providers.studio64]\n\
         anthropic = { base_url = \"http://192.168.50.234:6464\" }\n\
         api_key_env = \"K\"\n\
         [providers.studio64.models.\"qwen4-35b-a3b-splash\"]\n\
         context = 262144\ncompact_at = 130000\nthinking = false\n\
         names = { anthropic = \"qwen4-pinned\" }\n",
    )
    .expect("block parses");
    let route = claude_route_with(
        Some(&block),
        Path::new("/nonexistent-fno-cwd"),
        "studio64",
        "qwen4-35b-a3b-splash",
        &RouteCtx::Peer("studio64".into()),
        &|_: &str| Some("k".to_string()),
    );
    let ClaudeRoute::Routed { env, .. } = route else {
        panic!("a declared server routes");
    };
    let get = |k: &str| env.get(k).map(String::as_str);
    assert_eq!(get("CLAUDE_CODE_AUTO_COMPACT_WINDOW"), Some("262144"));
    assert_eq!(get("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE"), Some("50"));
    assert_eq!(get("MAX_THINKING_TOKENS"), Some("0"));
    assert_eq!(get("ANTHROPIC_MODEL"), Some("qwen4-pinned"));
}

#[test]
fn a_mistyped_declaration_block_does_not_take_the_other_blocks_down() {
    let block: toml::Table = toml::from_str(
        "[providers.studio]\n\
         anthropic = { base_url = \"http://10.0.0.2:6464\" }\n\
         limits = { lanes = \"six\" }\n\
         models = { m = { context = 262144 } }\n",
    )
    .expect("block parses");
    let rec = record_from_block(&block, "studio").expect("studio resolves");
    assert_eq!(rec.decl.limits.lanes, None);
    assert_eq!(
        rec.decl.models.get("m").and_then(|m| m.context),
        Some(262144)
    );
}

#[test]
fn a_server_declares_the_permission_mode_its_claude_workers_run_in() {
    let block: toml::Table = toml::from_str(
        "[providers.studio]\n\
         anthropic = { base_url = \"http://10.0.0.2:6464\" }\n\
         harness = { claude = { permission_mode = \"dontAsk\" } }\n\
         [providers.bare]\n\
         anthropic = { base_url = \"http://10.0.0.3:6464\" }\n\
         harness = { claude = { permission_mode = \"  \" } }\n",
    )
    .expect("block parses");
    let mode = |name| record_from_block(&block, name).and_then(|r| claude_permission_mode(&r));
    assert_eq!(mode("studio").as_deref(), Some("dontAsk"));
    assert_eq!(mode("bare"), None);
}

#[test]
fn json_routing_block_round_trips() {
    let value = serde_json::json!({
        "providers": {"local": {"base_url": "http://localhost:8000", "api_key_env": "LOCAL_KEY"}},
        "extra_env": {"TIMEOUT": "600"}
    });
    let block = block_from_json(&value).expect("JSON object becomes a routing table");
    assert_eq!(serde_json::to_value(block).unwrap(), value);
    assert!(block_from_json(&serde_json::Value::Null).is_none());
}
