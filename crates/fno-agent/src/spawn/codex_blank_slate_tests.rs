use super::*;

const CONFIG: &str = r#"
[plugins."fno@fno"]
enabled = true
[plugins."browser@openai-bundled"]
enabled = true
"#;

#[test]
fn every_plugin_but_fno_goes_off() {
    assert_eq!(
        blank_slate_tokens(CONFIG, &[]),
        [
            "-c",
            "plugins={\"browser@openai-bundled\"={enabled=false}}",
            "-c",
            "features.memories=false"
        ]
    );
}

#[test]
fn an_operator_key_keeps_its_own_value_and_a_bad_config_leaves_only_memories() {
    let pass: Vec<String> = ["-c", "features.memories=true"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert!(!blank_slate_tokens(CONFIG, &pass).contains(&"features.memories=false".to_string()));
    assert_eq!(
        blank_slate_tokens("not = [toml", &[]),
        ["-c", "features.memories=false"]
    );
}

#[test]
fn two_fno_plugins_list_once() {
    let both =
        "[plugins.\"fno@footnote\"]\nenabled = true\n[plugins.\"fno@fno\"]\nenabled = true\n";
    assert_eq!(
        plugin_off_tokens(both, &[]),
        ["-c", "plugins={\"fno@footnote\"={enabled=false}}"]
    );
    let one = "[plugins.\"fno@footnote\"]\nenabled = true\n";
    assert!(plugin_off_tokens(one, &[]).is_empty());
}
