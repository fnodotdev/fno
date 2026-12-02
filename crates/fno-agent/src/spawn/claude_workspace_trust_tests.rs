use super::*;
use std::fs;

#[test]
fn checks_workspace_matches_the_skip_set() {
    // The exact surface the preflight refuses: claude on neither the
    // pane (the dialog is the remedy) nor the headless lane (`claude -p`
    // never asks). Both thread spellings check.
    for (provider, substrate, expect) in [
        ("claude", "bg", true),
        ("claude", "thread", true),
        ("claude", "pane", false),
        ("claude", "headless", false),
        ("codex", "bg", false),
        ("opencode", "thread", false),
    ] {
        assert_eq!(
            checks_workspace(provider, substrate),
            expect,
            "{provider} {substrate}"
        );
    }
}

#[test]
fn check_verdicts_by_config_shape() {
    let root = std::env::temp_dir().join("claude-trust-check-cases");
    let workdir = root.join("w");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&workdir).unwrap();
    // claude stores the canonicalized absolute path as the projects key.
    let canon = fs::canonicalize(&workdir).unwrap();
    let canon_str = canon.to_string_lossy().replace('\\', "\\\\");
    let entry = |flag: &str| {
        format!(r#"{{"projects":{{"{canon_str}":{{"hasTrustDialogAccepted":{flag}}}}}}}"#)
    };
    let cases: Vec<(&str, String, bool)> = vec![
        ("trusted flag", entry("true"), true),
        ("flag false", entry("false"), false),
        ("no entry", r#"{"projects":{}}"#.into(), false),
        ("no config file", String::new(), false),
        ("unparsable config", "{not json".into(), false),
    ];
    for (label, body, expect_trusted) in cases {
        if body.is_empty() {
            let _ = fs::remove_file(root.join(".claude.json"));
        } else {
            fs::write(root.join(".claude.json"), &body).unwrap();
        }
        let verdict = check(&root, &workdir);
        let trusted = matches!(verdict, Verdict::Trusted);
        assert_eq!(trusted, expect_trusted, "{label}: verdict {verdict:?}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn resolved_config_root_ordering() {
    // FNO_GLOBAL_SETTINGS_PATH is process-global: hold the crate-wide env
    // lock so the pin below never answers a parallel test's config read.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    // The account record's own config_dir wins; an account without one
    // and a bare spawn fall through to the ambient root.
    let root = std::env::temp_dir().join("claude-trust-root-ordering");
    let _ = fs::remove_dir_all(&root);
    let cfg_dir = root.join("claude-alt");
    fs::create_dir_all(&cfg_dir).unwrap();
    // FNO_GLOBAL_SETTINGS_PATH relocates the GLOBAL config the same way
    // the Python loader honors: the sibling config.toml of the named file.
    let fixture = root.join("settings.yaml");
    let config = root.join("config.toml");
    fs::write(
        &config,
        format!(
            "[[accounts.records]]\nid = \"alt\"\nconfig_dir = \"{}\"\n",
            cfg_dir.display()
        ),
    )
    .unwrap();
    let prev = std::env::var_os("FNO_GLOBAL_SETTINGS_PATH");
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", &fixture);
    let got = resolved_config_root(Some("alt"));
    let _ = std::env::remove_var("FNO_GLOBAL_SETTINGS_PATH");
    if let Some(v) = prev {
        std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", v);
    }
    assert_eq!(got, PathBuf::from(cfg_dir), "record config_dir wins");
    let _ = fs::remove_dir_all(&root);
}
