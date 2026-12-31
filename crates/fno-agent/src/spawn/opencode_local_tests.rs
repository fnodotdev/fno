use super::*;

/// The env lock, with `FNO_CONFIG` cleared when the test ends.
struct Pinned {
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Drop for Pinned {
    fn drop(&mut self) {
        std::env::remove_var("FNO_CONFIG");
    }
}

/// `<dir>/.fno/config.toml` holds `body` and is pinned as the machine config,
/// the one file that may define a provider.
fn fixture(body: &str) -> (PathBuf, Pinned) {
    let guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!(
        "fno-opencode-local-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(dir.join(".fno")).unwrap();
    std::fs::write(dir.join(".fno/config.toml"), body).unwrap();
    std::env::set_var("FNO_CONFIG", dir.join(".fno/config.toml"));
    (dir, Pinned { _lock: guard })
}

const STUDIO: &str = "[model_routing.providers.studio64]\n\
    api_key_env = \"STUDIO64_API_KEY\"\n\
    openai = { base_url = \"http://192.168.50.234:6464/v1\" }\n\
    [model_routing.providers.studio64.models.\"qwen4-35b-a3b-splash\"]\n\
    context = 262144\n";

#[test]
fn a_declared_server_names_its_base_url_and_keeps_the_key_out_of_the_config() {
    let (dir, _guard) = fixture(STUDIO);
    let native: BTreeSet<String> = ["zai-coding-plan".to_string()].into();
    let local = resolve(&dir, "studio64/qwen4-35b-a3b-splash", Some(&native), &|k| {
        (k == "STUDIO64_API_KEY").then(|| "sk-secret".to_string())
    })
    .unwrap()
    .expect("a declared server resolves");
    let masked = format!("{:?}", local.env_masked());
    assert!(masked.contains("http://192.168.50.234:6464/v1"), "{masked}");
    assert!(masked.contains("{env:STUDIO64_API_KEY}"), "{masked}");
    assert!(!masked.contains("sk-secret"), "{masked}");
    assert!(masked.contains("262144"), "{masked}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_undeclared_provider_refuses_and_a_native_one_passes_through() {
    let (dir, _guard) = fixture("");
    let native: BTreeSet<String> = ["zai-coding-plan".to_string()].into();
    let err = resolve(&dir, "studio64/x", Some(&native), &|_| None).unwrap_err();
    assert!(
        err.to_string().contains("model_routing.providers.studio64"),
        "{err}"
    );
    assert_eq!(
        resolve(&dir, "zai-coding-plan/glm-5.3", Some(&native), &|_| None),
        Ok(None)
    );
    assert_eq!(resolve(&dir, "studio64/x", None, &|_| None), Ok(None));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_provider_the_users_own_opencode_config_defines_is_not_refused() {
    let (dir, _guard) = fixture("");
    std::fs::write(
        dir.join("opencode.json"),
        r#"{"provider":{"lmstudio":{"options":{}}}}"#,
    )
    .unwrap();
    let native: BTreeSet<String> = BTreeSet::new();
    assert_eq!(
        resolve(&dir, "lmstudio/m", Some(&native), &|_| None),
        Ok(None)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const TWO_SERVERS: &str = "[model_routing.providers.studio64]\n\
    api_key_env = \"STUDIO64_API_KEY\"\n\
    openai = { base_url = \"http://studio64:6464/v1\" }\n\
    [model_routing.providers.studio64.models.\"qwen4-35b-a3b-splash\"]\n\
    context = 262144\n\
    [model_routing.providers.babyspark]\n\
    api_key_env = \"BABYSPARK_API_KEY\"\n\
    openai = { base_url = \"http://babyspark:6565/v1\" }\n\
    [model_routing.providers.babyspark.models.\"qwen4-35b\"]\n\
    context = 131072\n";

#[test]
fn the_boot_document_carries_every_declared_server_and_no_key_value() {
    let (dir, _guard) = fixture(TWO_SERVERS);
    let env = |k: &str| match k {
        "STUDIO64_API_KEY" => Some("sk-studio".to_string()),
        "BABYSPARK_API_KEY" => Some("sk-baby".to_string()),
        _ => None,
    };
    let boot = boot_providers(&dir, &env).expect("two declared servers");
    assert_eq!(boot.providers, ["babyspark", "studio64"]);
    for needle in [
        "http://studio64:6464/v1",
        "{env:STUDIO64_API_KEY}",
        "http://babyspark:6565/v1",
        "{env:BABYSPARK_API_KEY}",
        "qwen4-35b-a3b-splash",
    ] {
        assert!(
            boot.document.contains(needle),
            "{needle}: {}",
            boot.document
        );
    }
    assert!(!boot.document.contains("sk-studio") && !boot.document.contains("sk-baby"));
    assert_eq!(boot.keys.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_declared_server_means_no_boot_document() {
    let (dir, _guard) = fixture("");
    assert_eq!(boot_providers(&dir, &|_| None), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_server_with_no_named_key_never_names_the_openai_variable() {
    let (dir, _guard) = fixture(
        "[model_routing.providers.own]\n\
         openai = { base_url = \"http://10.0.0.2:6464/v1\" }\n\
         [model_routing.providers.own.models.\"m\"]\ncontext = 1000\n\
         [model_routing.providers.real]\n\
         openai = { base_url = \"https://api.openai.com/v1\" }\n\
         [model_routing.providers.real.models.\"m\"]\ncontext = 1000\n",
    );
    let env = |k: &str| (k == "OPENAI_API_KEY").then(|| "dummy-openai".to_string());
    let native: BTreeSet<String> = BTreeSet::new();
    let own = resolve(&dir, "own/m", Some(&native), &env)
        .unwrap()
        .expect("a declared server resolves");
    let carried = format!("{:?}", own.env);
    assert!(!carried.contains("OPENAI_API_KEY"), "{carried}");
    assert!(!carried.contains("dummy-openai"), "{carried}");
    let real = resolve(&dir, "real/m", Some(&native), &env)
        .unwrap()
        .expect("a declared server resolves");
    assert!(real.env.iter().any(|(_, v)| v == "dummy-openai"));
    let boot = boot_providers(&dir, &env).expect("two declared servers");
    assert_eq!(boot.keys.len(), 1, "{}", boot.document);
    assert_eq!(boot.document.matches("{env:OPENAI_API_KEY}").count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_named_variable_that_is_not_set_gives_no_key_not_an_empty_one() {
    let (dir, _guard) = fixture(STUDIO);
    let env = |k: &str| (k == "OPENAI_API_KEY").then(|| "dummy-openai".to_string());
    let local = resolve(
        &dir,
        "studio64/qwen4-35b-a3b-splash",
        Some(&BTreeSet::new()),
        &env,
    )
    .unwrap()
    .expect("a declared server resolves");
    let carried = format!("{:?}", local.env);
    assert!(carried.contains("no-key"), "{carried}");
    assert!(!carried.contains("{env:"), "{carried}");
    assert!(!carried.contains("dummy-openai"), "{carried}");
    let _ = std::fs::remove_dir_all(&dir);
}
