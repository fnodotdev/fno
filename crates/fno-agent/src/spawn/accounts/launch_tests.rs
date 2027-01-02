use super::*;

#[test]
fn a_clear_marker_removes_a_parent_carried_config_dir() {
    let key = "CLAUDE_CONFIG_DIR";
    let overlay = |value: &str| {
        let mut env = Map::new();
        env.insert(key.to_string(), Value::String(value.to_string()));
        env
    };
    std::env::set_var(key, "/some/stale/dir");
    apply_overlay_env(&overlay(""));
    assert_eq!(std::env::var_os(key), None);
    // The admit arm: a real value still sets, so the guard is not a
    // refusal of everything.
    apply_overlay_env(&overlay("/tmp/own-dir"));
    assert_eq!(
        std::env::var_os(key).as_deref(),
        Some(std::ffi::OsStr::new("/tmp/own-dir"))
    );
    std::env::remove_var(key);
}

struct NoProbe;
impl crate::accounts::binding::SlotProbe for NoProbe {
    fn keychain(
        &self,
        _service: &str,
    ) -> Result<Option<String>, crate::claude_vault::ExternalFailure> {
        Ok(None)
    }
    fn profile(
        &self,
        _bearer: &str,
    ) -> Result<crate::claude_vault::Principal, crate::claude_vault::ExternalFailure> {
        Err(crate::claude_vault::ExternalFailure::Unavailable)
    }
}

#[test]
fn a_pre_fix_default_dir_pin_reads_as_the_clear_marker() {
    let secret = |_: &str| -> Option<String> { None };
    let home = |k: &str| (k == "HOME").then(|| "/Users/op".to_string());
    let src = Sources {
        slot: &NoProbe,
        secret: &secret,
        env_get: &home,
    };
    let pin = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
            .collect::<Map<String, Value>>()
    };
    let legacy = format!("/Users/op/.{}", "claude");
    let alt = format!("{legacy}-alt");
    let got = legacy_managed_active(&pin(&[("CLAUDE_CONFIG_DIR", &legacy)]), &src)
        .expect("the legacy pin rewrites");
    assert_eq!(got, pin(&[("CLAUDE_CONFIG_DIR", "")]));
    // The withhold arms: another dir, or extra keys, stay unmatched.
    assert!(legacy_managed_active(&pin(&[("CLAUDE_CONFIG_DIR", &alt)]), &src).is_none());
    assert!(legacy_managed_active(
        &pin(&[("CLAUDE_CONFIG_DIR", &legacy), ("ANTHROPIC_API_KEY", "k")]),
        &src
    )
    .is_none());
}

#[test]
fn a_route_drops_the_secrets_it_does_not_name_with_no_account() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config.toml");
    std::fs::write(
        &config,
        "schema_version = 1\n[[accounts.records]]\nid = \"lit\"\nname = \"lit\"\n\
         harness = \"claude\"\nauth = \"api_key\"\n\
         [accounts.records.env]\nANTHROPIC_API_KEY = \"dummy-account-key\"\n",
    )
    .unwrap();
    let saved = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", &config);
    let params = serde_json::json!({"cwd": tmp.path().to_string_lossy()});
    let kept = |route: &[(&str, &str)]| {
        std::env::set_var("ANTHROPIC_API_KEY", "dummy-shell-key");
        let route = route
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(seam_exit(&params, "claude", Some(&route)), None);
        std::env::var_os("ANTHROPIC_API_KEY").is_some()
    };
    assert!(!kept(&[
        ("ANTHROPIC_BASE_URL", "http://10.0.0.2:6464"),
        ("ANTHROPIC_AUTH_TOKEN", "server-token"),
    ]));
    assert!(!kept(&[("ANTHROPIC_BASE_URL", "http://10.0.0.2:6464")]));
    // Anthropic's own address, named or implied, leaves the shell's key.
    assert!(kept(&[
        ("ANTHROPIC_BASE_URL", "https://api.anthropic.com"),
        ("ANTHROPIC_AUTH_TOKEN", "server-token"),
    ]));
    assert!(kept(&[("ANTHROPIC_AUTH_TOKEN", "server-token")]));
    let with_account = serde_json::json!({"cwd": tmp.path().to_string_lossy(), "account": "lit"});
    let route = [(
        "ANTHROPIC_BASE_URL".to_string(),
        "http://10.0.0.2:6464".to_string(),
    )]
    .into_iter()
    .collect();
    assert_eq!(seam_exit(&with_account, "claude", Some(&route)), None);
    assert_eq!(std::env::var_os("ANTHROPIC_API_KEY"), None);
    std::env::remove_var(crate::state::LAUNCH_ACCOUNT_ENV_KEY);
    std::env::remove_var("ANTHROPIC_API_KEY");
    match saved {
        Some(v) => std::env::set_var("FNO_CONFIG", v),
        None => std::env::remove_var("FNO_CONFIG"),
    }
}
