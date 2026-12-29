use super::*;

/// Each switch is off until the machine's config says true, and turns on
/// alone. A value of the wrong type and a file that does not parse read as
/// off. The shipped schema states the same defaults.
#[test]
fn a_switch_reads_off_unless_the_config_says_true() {
    use crate::claims::{test_env_lock, EnvVarGuard};
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let _config = EnvVarGuard::set("FNO_CONFIG", &config.display().to_string());
    let _settings = EnvVarGuard::set("FNO_GLOBAL_SETTINGS_PATH", "");
    let read = |text: &str| {
        std::fs::write(&config, text).unwrap();
        (allowed().is_some(), may_save_copy())
    };
    let unset = (LEARN_FROM_CONVERSATIONS_DEFAULT, SAVE_CONVERSATIONS_DEFAULT);
    assert_eq!((allowed().is_some(), may_save_copy()), unset);
    assert_eq!(read(""), unset);
    let learn = "[user]\nlearn_from_conversations = true\nsave_conversations = false\n";
    assert_eq!(read(learn), (true, false));
    let save = "[user]\nlearn_from_conversations = \"yes\"\nsave_conversations = true\n";
    assert_eq!(read(save), (false, true));
    let broken = "[user\nlearn_from_conversations = true\nsave_conversations = true\n";
    assert_eq!(read(broken), (false, false));
    assert!(!reads_on(true, None, true));

    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fno/config_schema.json");
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(schema).unwrap()).unwrap();
    let leaves = schema
        .pointer("/leaves")
        .and_then(|l| l.as_array())
        .unwrap();
    for (path, default) in [
        ("user.learn_from_conversations", unset.0),
        ("user.save_conversations", unset.1),
    ] {
        let stated = leaves
            .iter()
            .find(|leaf| leaf.pointer("/path").and_then(|p| p.as_str()) == Some(path))
            .and_then(|leaf| leaf.pointer("/default"))
            .and_then(|default| default.as_bool());
        assert_eq!(stated, Some(default), "{path}");
    }
}
