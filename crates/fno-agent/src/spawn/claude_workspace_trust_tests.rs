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

#[test]
fn worktree_resolves_to_its_main_checkout_trust() {
    // Layout mirrors a linked worktree: the worktree's `.git` is a file
    // naming `<main>/.git/worktrees/<name>`, and the store holds the MAIN
    // repo's key only, the shape behind worktree spawns claude opened with
    // no trust prompt of their own.
    let root = std::env::temp_dir().join("claude-trust-worktree-main");
    let _ = fs::remove_dir_all(&root);
    let main = root.join("main-repo");
    let wt = root.join("wt");
    fs::create_dir_all(main.join(".git/worktrees/wt-name")).unwrap();
    fs::create_dir_all(&wt).unwrap();
    fs::write(
        wt.join(".git"),
        format!("gitdir: {}/.git/worktrees/wt-name\n", main.display()),
    )
    .unwrap();
    fs::write(
        root.join(".claude.json"),
        format!(
            r#"{{"projects":{{"{}":{{"hasTrustDialogAccepted":true}}}}}}"#,
            main.display()
        ),
    )
    .unwrap();
    let verdict = check(&root, &wt);
    assert!(matches!(verdict, Verdict::Trusted), "verdict {verdict:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nearest_explicit_flag_wins_over_a_farther_grant() {
    // Deny arm: the worktree key reads false while its main repo reads true;
    // the nearer false must refuse, since walking past it would admit a
    // worktree claude itself records as unaccepted. Ancestor arm: a plain
    // subdirectory inherits the nearest accepted ancestor.
    let root = std::env::temp_dir().join("claude-trust-nearest-flag");
    let _ = fs::remove_dir_all(&root);
    let main = root.join("main-repo");
    let wt = root.join("wt");
    fs::create_dir_all(main.join(".git/worktrees/wt-name")).unwrap();
    fs::create_dir_all(&wt).unwrap();
    fs::write(
        wt.join(".git"),
        format!("gitdir: {}/.git/worktrees/wt-name\n", main.display()),
    )
    .unwrap();
    let store = |body: String| fs::write(root.join(".claude.json"), body).unwrap();
    store(format!(
        r#"{{"projects":{{"{}":{{"hasTrustDialogAccepted":true}},"{}":{{"hasTrustDialogAccepted":false}}}}}}"#,
        main.display(),
        wt.display()
    ));
    let denied = check(&root, &wt);
    assert!(!matches!(denied, Verdict::Trusted), "deny arm: {denied:?}");
    let sub = main.join("sub");
    fs::create_dir_all(&sub).unwrap();
    store(format!(
        r#"{{"projects":{{"{}":{{"hasTrustDialogAccepted":true}}}}}}"#,
        main.display()
    ));
    let granted = check(&root, &sub);
    assert!(
        matches!(granted, Verdict::Trusted),
        "ancestor arm: {granted:?}"
    );
    let _ = fs::remove_dir_all(&root);
}
