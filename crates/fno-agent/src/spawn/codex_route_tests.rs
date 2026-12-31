use super::*;
use std::path::PathBuf;

/// A hermetic config anchor: `<dir>/.fno/config.toml` is pinned as the
/// machine config, the one file that may define a provider.
struct ConfigFixture {
    dir: PathBuf,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl Drop for ConfigFixture {
    fn drop(&mut self) {
        std::env::remove_var("FNO_CONFIG");
    }
}

impl ConfigFixture {
    fn write(&self, toml_body: &str) {
        let f = self.dir.join(".fno/config.toml");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, toml_body).unwrap();
    }

    fn cwd(&self) -> &Path {
        &self.dir
    }
}

/// Serializes tests that touch the process env (key precedence reads the
/// real env vars) and hands each test a fresh temp dir.
fn fixture() -> ConfigFixture {
    // A global mutex keeps the env mutations below race-free; tests in
    // this module hold it for their whole body.
    static LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
        std::sync::LazyLock::new(crate::claims::test_env_lock);
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!(
        "fno-codex-route-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(dir.join(".fno")).unwrap();
    std::env::set_var("FNO_CONFIG", dir.join(".fno/config.toml"));
    ConfigFixture { dir, _guard: guard }
}

const PROVIDER: &str = r#"
[model_routing.providers.zai-openai]
protocol = "openai"
base_url = "https://api.z.ai/api/coding/paas/v4"
api_key_env = "FNO_TEST_ZAI_KEY"
"#;

#[test]
fn key_precedence_env_beats_file() {
    let fx = fixture();
    fx.write(PROVIDER);
    let file = fx.dir.join("keys.env");
    std::fs::write(&file, "FNO_TEST_ZAI_KEY=from-file\n").unwrap();
    let body = PROVIDER.replace(
        "api_key_env = \"FNO_TEST_ZAI_KEY\"",
        &format!(
            "api_key_env = \"FNO_TEST_ZAI_KEY\"\napi_key_file = \"{}\"",
            file.display()
        ),
    );
    fx.write(&body);
    std::env::remove_var("FNO_TEST_ZAI_KEY");
    let from_file = resolve_codex_route(fx.cwd(), "zai-openai", "m")
        .unwrap()
        .env[0]
        .1
        .clone();
    assert_eq!(from_file, "from-file");
    std::env::set_var("FNO_TEST_ZAI_KEY", "from-env");
    let from_env = resolve_codex_route(fx.cwd(), "zai-openai", "m")
        .unwrap()
        .env[0]
        .1
        .clone();
    assert_eq!(from_env, "from-env");
    std::env::remove_var("FNO_TEST_ZAI_KEY");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn refusals_name_provider_and_missing_piece_and_never_the_key() {
    let fx = fixture();
    fx.write(PROVIDER);
    std::env::remove_var("FNO_TEST_ZAI_KEY");
    let secret = "sk-super-secret-value";
    std::env::set_var("FNO_TEST_ZAI_KEY", secret);
    // Not configured.
    let err = resolve_codex_route(fx.cwd(), "no-such-provider", "m").unwrap_err();
    assert!(err.message().contains("no-such-provider"));
    // Unrouted (claude lane).
    fx.write(&format!(
        "{PROVIDER}\n[model_routing.providers.claude-y]\nprotocol = \"anthropic\"\n"
    ));
    let err = resolve_codex_route(fx.cwd(), "claude-y", "m").unwrap_err();
    assert!(matches!(err, CodexRouteError::Unrouted(_)), "{err}");
    // No base_url.
    fx.write("[model_routing.providers.no-url]\nprotocol = \"openai\"\napi_key_env = \"K\"\n");
    assert!(resolve_codex_route(fx.cwd(), "no-url", "m").is_err());
    // Unsafe provider name + the openai sentinel.
    assert!(resolve_codex_route(fx.cwd(), "openai", "m").is_err());
    assert!(resolve_codex_route(fx.cwd(), "bad name", "m").is_err());
    for err in [
        resolve_codex_route(fx.cwd(), "no-such-provider", "m")
            .unwrap_err()
            .message()
            .to_string(),
        resolve_codex_route(fx.cwd(), "no-url", "m")
            .unwrap_err()
            .message()
            .to_string(),
    ] {
        assert!(!err.contains(secret), "refusal leaked the key: {err}");
    }
    std::env::remove_var("FNO_TEST_ZAI_KEY");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn splice_inserts_right_after_the_binary() {
    let fx = fixture();
    fx.write(PROVIDER);
    std::env::set_var("FNO_TEST_ZAI_KEY", "test-key");
    let route = resolve_codex_route(fx.cwd(), "zai-openai", "glm").unwrap();
    let mut argv = vec![
        "codex".to_string(),
        "-c".to_string(),
        "sandbox_workspace_write.writable_roots=['/w']".to_string(),
        "resume".to_string(),
        "sid".to_string(),
    ];
    splice_route(&mut argv, &route);
    assert_eq!(argv[0], "codex");
    assert!(argv[1].starts_with("-c"));
    assert!(argv[2].starts_with("model_providers."));
    // The grant token (a `-c` flag + value) follows the route tokens.
    assert!(argv[route.config_args.len() + 1] == "-c");
    assert!(argv[route.config_args.len() + 2].starts_with("sandbox_workspace_write"));
    assert_eq!(argv.last().unwrap(), "sid");
    // codex-cli 0.166 refuses a nameless provider and `wire_api = chat`.
    assert_eq!(
            route.config_args.get(1).map(String::as_str),
            Some("model_providers.zai-openai={ name = 'zai-openai', base_url = 'https://api.z.ai/api/coding/paas/v4', env_key = 'FNO_TEST_ZAI_KEY', wire_api = 'responses' }")
        );
    // The picker's one-field consent record (no protocol, so the claude
    // lane reads it too) opens codex through the reach openai endpoint.
    fx.write("[model_routing.providers.openrouter]\napi_key_env = \"OPENROUTER_API_KEY\"\n");
    std::env::set_var("OPENROUTER_API_KEY", "or-key");
    let route = resolve_codex_route(fx.cwd(), "openrouter", "openai/gpt-5.5").unwrap();
    assert!(
        route.config_args.get(1).is_some_and(|t| t
            .contains("base_url = 'https://openrouter.ai/api/v1', env_key = 'OPENROUTER_API_KEY'")),
        "{:?}",
        route.config_args
    );
    assert_eq!(
        route.config_args.get(3).map(String::as_str),
        Some("model_provider='openrouter'")
    );
    assert_eq!(route.key_env, "OPENROUTER_API_KEY");
    std::env::remove_var("OPENROUTER_API_KEY");
    std::env::remove_var("FNO_TEST_ZAI_KEY");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn env_masked_hides_the_key_value_only() {
    let fx = fixture();
    fx.write(PROVIDER);
    std::env::set_var("FNO_TEST_ZAI_KEY", "sk-live-secret");
    let route = resolve_codex_route(fx.cwd(), "zai-openai", "glm").unwrap();
    let masked = route.env_masked();
    assert_eq!(
        masked[0],
        ("FNO_TEST_ZAI_KEY".to_string(), "<from config>".to_string())
    );
    assert_eq!(
        masked[1],
        ("FNO_ROUTE_PROVIDER".to_string(), "zai-openai".to_string())
    );
    let printed = format!("{masked:?}");
    assert!(!printed.contains("sk-live-secret"));
    std::env::remove_var("FNO_TEST_ZAI_KEY");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn one_server_record_serves_codex_through_its_openai_table() {
    let fx = fixture();
    std::env::set_var("FNO_TEST_SERVER_KEY", "k");
    fx.write(
        "[model_routing.providers.studio]\n\
         api_key_env = \"FNO_TEST_SERVER_KEY\"\n\
         anthropic = { base_url = \"http://10.0.0.2:6464\" }\n\
         openai = { base_url = \"http://10.0.0.2:6464/v1\", wire_api = \"chat\" }\n\
         [model_routing.providers.claude-only]\n\
         api_key_env = \"FNO_TEST_SERVER_KEY\"\n\
         anthropic = { base_url = \"http://10.0.0.4:6464\" }\n",
    );
    let route = resolve_codex_route(fx.cwd(), "studio", "m").unwrap();
    assert_eq!(route.provider, "studio");
    let provider_arg = route.config_args.get(1).expect("provider token");
    assert!(provider_arg.contains("base_url = 'http://10.0.0.2:6464/v1'"));
    assert!(provider_arg.contains("wire_api = 'chat'"));
    let err = resolve_codex_route(fx.cwd(), "claude-only", "m").unwrap_err();
    assert!(matches!(err, CodexRouteError::Unrouted(_)), "{err}");
    std::env::remove_var("FNO_TEST_SERVER_KEY");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn a_declared_local_model_names_its_window_apps_off_and_the_harness_args() {
    let fx = fixture();
    std::env::set_var("FNO_TEST_LOCAL_KEY", "k");
    fx.write(
        "[model_routing.providers.studio64]\n\
         api_key_env = \"FNO_TEST_LOCAL_KEY\"\n\
         openai = { base_url = \"http://192.168.50.234:6464/v1\" }\n\
         harness = { codex = { args = [\"-c\", \"model_reasoning_effort=low\"] } }\n\
         [model_routing.providers.studio64.models.\"qwen4-35b-a3b-splash\"]\n\
         context = 262144\ncompact_at = 130000\n\
         names = { openai = \"qwen4-35b-a3b-splash\" }\n",
    );
    let route = resolve_codex_route(fx.cwd(), "studio64", "qwen4-35b-a3b-splash").unwrap();
    assert!(route.local);
    let args = &route.config_args;
    for want in [
        "model='qwen4-35b-a3b-splash'",
        "model_context_window=262144",
        "model_auto_compact_token_limit=130000",
        "model_reasoning_effort=low",
    ] {
        assert!(args.iter().any(|a| a == want), "{want} in {args:?}");
    }
    let off = ["-c", "features.apps=false"];
    let tokens = crate::spawn::codex_blank_slate::local_route_tokens(Some(&route), &[]);
    assert_eq!(tokens, off);
    let operator: Vec<String> = ["-c", "features.apps=true"].map(String::from).to_vec();
    assert!(
        crate::spawn::codex_blank_slate::local_route_tokens(Some(&route), &operator).is_empty()
    );
    assert!(crate::spawn::codex_blank_slate::local_route_tokens(None, &[]).is_empty());
    std::env::remove_var("FNO_TEST_LOCAL_KEY");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

/// A provider only a project file defines refuses on every lane: none runs
/// the spawn on a builtin endpoint or the primary model instead.
#[test]
fn a_project_only_provider_refuses_on_claude_codex_and_opencode() {
    use crate::provider_route::{claude_route, ClaudeRoute, RouteCtx};
    let fx = fixture();
    std::env::remove_var("FNO_CONFIG");
    let machine = fx.dir.join("machine/config.toml");
    std::fs::create_dir_all(fx.dir.join("machine")).unwrap();
    std::fs::write(&machine, "").unwrap();
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", &machine);
    std::env::set_var("FNO_NO_CANONICAL_CONFIG", "1");
    fx.write(&format!(
        "{PROVIDER}\n[model_routing.providers.zai]\napi_key_env = \"FNO_TEST_ZAI_KEY\"\n"
    ));
    let codex = resolve_codex_route(fx.cwd(), "zai-openai", "m");
    let refused = matches!(&codex, Err(CodexRouteError::Refused(note)) if note.contains("model_routing.providers"));
    let key = |_: &str| Some("k".to_string());
    let role = RouteCtx::Role("tidy".to_string());
    let claude = claude_route(fx.cwd(), "zai", "glm-5.3", &role, &key);
    let opencode = crate::opencode_local::resolve(fx.cwd(), "zai/glm-5.3", None, &key);
    std::env::remove_var("FNO_GLOBAL_SETTINGS_PATH");
    std::env::remove_var("FNO_NO_CANONICAL_CONFIG");
    assert!(refused, "{codex:?}");
    assert!(matches!(claude, ClaudeRoute::Refused { .. }), "{claude:?}");
    let opencode_refused = matches!(&opencode, Err(e) if e.0.contains("model_routing.providers"));
    assert!(opencode_refused, "{opencode:?}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn a_server_with_no_named_key_never_reads_the_openai_variable() {
    let fx = fixture();
    fx.write(
        "[model_routing.providers.own]\nprotocol = \"openai\"\n\
         base_url = \"http://10.0.0.2:6464/v1\"\n\
         [model_routing.providers.alike]\nprotocol = \"openai\"\n\
         base_url = \"https://api.openai.com.example.net/v1\"\n\
         [model_routing.providers.real]\nprotocol = \"openai\"\n\
         base_url = \"https://api.openai.com/v1\"\n",
    );
    let saved = std::env::var_os("OPENAI_API_KEY");
    std::env::set_var("OPENAI_API_KEY", "dummy-openai");
    for server in ["own", "alike"] {
        let err = resolve_codex_route(fx.cwd(), server, "m").unwrap_err();
        assert!(err.message().contains("api_key_env"), "{err}");
        assert!(!err.message().contains("dummy-openai"), "{err}");
    }
    let real = resolve_codex_route(fx.cwd(), "real", "m").unwrap();
    assert!(real.env.iter().any(|(_, v)| v == "dummy-openai"));
    match saved {
        Some(v) => std::env::set_var("OPENAI_API_KEY", v),
        None => std::env::remove_var("OPENAI_API_KEY"),
    }
    let _ = std::fs::remove_dir_all(&fx.dir);
}
