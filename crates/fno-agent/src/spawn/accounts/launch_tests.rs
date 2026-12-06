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
    let got = legacy_managed_active(&pin(&[("CLAUDE_CONFIG_DIR", "/Users/op/.claude")]), &src)
        .expect("the legacy pin rewrites");
    assert_eq!(got, pin(&[("CLAUDE_CONFIG_DIR", "")]));
    // The withhold arms: another dir, or extra keys, stay unmatched.
    assert!(legacy_managed_active(
        &pin(&[("CLAUDE_CONFIG_DIR", "/Users/op/.claude-alt")]),
        &src
    )
    .is_none());
    assert!(legacy_managed_active(
        &pin(&[
            ("CLAUDE_CONFIG_DIR", "/Users/op/.claude"),
            ("ANTHROPIC_API_KEY", "k")
        ]),
        &src
    )
    .is_none());
}
