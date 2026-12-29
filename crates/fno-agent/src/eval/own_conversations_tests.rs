use super::*;

/// Off until the machine's config says true. A value of the wrong type and a
/// file that does not parse read as off. The shipped schema states the same
/// default.
#[test]
fn the_switch_reads_off_unless_the_config_says_true() {
    use crate::claims::{test_env_lock, EnvVarGuard};
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let _config = EnvVarGuard::set("FNO_CONFIG", &config.display().to_string());
    let _settings = EnvVarGuard::set("FNO_GLOBAL_SETTINGS_PATH", "");
    assert!(!crate::agents_config::global_config_broken());
    std::fs::write(&config, "[user]\nlearn_from_conversations = true\n").unwrap();
    assert!(allowed().is_some());
    std::fs::write(&config, "[user\nlearn_from_conversations = true\n").unwrap();
    assert!(crate::agents_config::global_config_broken());
    assert!(allowed().is_none());

    assert!(allowed_by(true, Some(&true.into())).is_none());
    let read = |value: Option<toml::Value>| allowed_by(false, value.as_ref()).is_some();
    assert_eq!(read(None), LEARN_FROM_CONVERSATIONS_DEFAULT);
    assert!(read(Some(true.into())));
    assert!(!read(Some(false.into())));
    assert!(!read(Some("yes".into())));

    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fno/config_schema.json");
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(schema).unwrap()).unwrap();
    let default = schema
        .get("leaves")
        .and_then(|leaves| leaves.as_array())
        .unwrap()
        .iter()
        .find(|leaf| {
            leaf.get("path").and_then(|p| p.as_str()) == Some("user.learn_from_conversations")
        })
        .and_then(|leaf| leaf.get("default"))
        .and_then(|default| default.as_bool());
    assert_eq!(default, Some(LEARN_FROM_CONVERSATIONS_DEFAULT));
}
