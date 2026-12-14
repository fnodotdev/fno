use super::*;

fn fixture(body: &str) -> (PathBuf, std::sync::MutexGuard<'static, ()>) {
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
    (dir, guard)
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
