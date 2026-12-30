use super::*;
use crate::claude_vault::ExternalFailure;

/// A probe that reads nothing: every slot read answers absent, so the
/// binding answers UNKNOWN (unbound-principal) and never MISMATCH.
struct AbsentProbe;
impl crate::accounts::binding::SlotProbe for AbsentProbe {
    fn keychain(&self, _service: &str) -> Result<Option<String>, ExternalFailure> {
        Ok(None)
    }
    fn profile(&self, _bearer: &str) -> Result<crate::claude_vault::Principal, ExternalFailure> {
        Err(ExternalFailure::Unavailable)
    }
}

#[test]
fn a_managed_active_overlay_clears_the_config_dir() {
    use crate::claims::{test_env_lock, EnvVarGuard};
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let tmp = std::env::temp_dir().join(format!("xd13b-overlay-{}", std::process::id()));
    let config_dir = tmp.join(".fno");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
            config_dir.join("config.toml"),
            "[[accounts.records]]\nid = \"xd13b-makers\"\nname = \"x\"\nharness = \"claude\"\nauth = \"managed\"\n",
        )
        .unwrap();
    // The record lives in the machine config, the one file that defines one.
    let machine = config_dir.join("config.toml").display().to_string();
    let _pin = EnvVarGuard::set("FNO_CONFIG", &machine);
    let providers = tmp.join("providers");
    std::fs::create_dir_all(&providers).unwrap();
    std::fs::write(providers.join(".active-claude"), "xd13b-makers").unwrap();

    let probe = AbsentProbe;
    let no_secret = |_item: &str| -> Option<String> { None };
    let no_env = |_key: &str| -> Option<String> { None };
    let src = Sources {
        slot: &probe,
        secret: &no_secret,
        env_get: &no_env,
    };
    let got = overlay("xd13b-makers", Some(&tmp), Some(&providers), &tmp, &src)
        .expect("the managed-active overlay resolves");
    assert_eq!(got.lane, "managed-active");
    assert_eq!(
        got.env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some("")
    );
    assert_eq!(got.env.len(), 1);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn opencode_route_resolves_its_record_key_without_the_claude_router() {
    let record = crate::accounts::records::Record {
        id: "go".into(),
        name: "Go".into(),
        harness: "opencode".into(),
        auth: "api_key".into(),
        priority: 0,
        route_provider_id: None,
        model_name: None,
        credentials_source: None,
        env: Some(std::collections::BTreeMap::from([(
            "OPENCODE_API_KEY".into(),
            "${KEYCHAIN:fno-go-OPENCODE_API_KEY}".into(),
        )])),
        route: Some("opencode-go/glm-5.3".into()),
        reset_timezone: None,
        window_minutes: None,
        account_id: String::new(),
        tags: Vec::new(),
        description: None,
        config_dir: None,
        pricing: None,
        cost_cap_usd_per_session: None,
        extra: serde_json::Map::new(),
    };
    let probe = AbsentProbe;
    let secret = |item: &str| (item == "fno-go-OPENCODE_API_KEY").then(|| "test-secret".into());
    let no_env = |_key: &str| None;
    let sources = Sources {
        slot: &probe,
        secret: &secret,
        env_get: &no_env,
    };

    let resolved = env_for_api_key(&record, Path::new("/missing-route-config"), &sources)
        .expect("OpenCode account env resolves without Claude provider configuration");
    assert_eq!(
        resolved.get("OPENCODE_API_KEY").map(String::as_str),
        Some("test-secret")
    );

    let missing = |_item: &str| None;
    let missing_sources = Sources {
        slot: &probe,
        secret: &missing,
        env_get: &no_env,
    };
    let error = env_for_api_key(
        &record,
        Path::new("/missing-route-config"),
        &missing_sources,
    )
    .expect_err("a missing Keychain item refuses the launch");
    assert!(error.message.contains("Keychain item not found"));
}
