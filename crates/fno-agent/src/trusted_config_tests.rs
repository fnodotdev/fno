use super::*;

/// The one pin table both crates and the writer share. Every shape whose
/// reader and writer would differ, or that a served folder could steer,
/// names no file.
#[test]
fn trusted_file_pin_table() {
    let resolve = |env: &[(&str, &str)]| {
        TrustedFile::resolve(&|key| {
            env.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| OsString::from(value))
        })
    };
    let pin = "FNO_CONFIG";
    let global = "FNO_GLOBAL_SETTINGS_PATH";
    let home = ("HOME", "/h");
    let at_home = TrustedFile::Global("/h/.fno/config.toml".into());
    let beside = TrustedFile::Global("/g/config.toml".into());
    for (env, want) in [
        (vec![home], at_home.clone()),
        (vec![(pin, ""), (global, ""), home], at_home.clone()),
        (vec![("FNO_STATE_DIR", "/s"), home], at_home.clone()),
        (
            vec![(pin, "/p/pin.toml"), home],
            TrustedFile::Pin("/p/pin.toml".into()),
        ),
        (
            vec![(pin, "/p/pin.toml"), (global, "/g/settings.yaml")],
            TrustedFile::Pin("/p/pin.toml".into()),
        ),
        (vec![(global, "/g/settings.yaml"), home], beside.clone()),
        (vec![(global, "/g/config.toml"), home], beside.clone()),
        (vec![(global, "/g/settings.json"), home], beside.clone()),
    ] {
        assert_eq!(resolve(&env), want, "{env:?}");
    }
    for env in [
        vec![],
        vec![("HOME", "")],
        vec![("HOME", "relative")],
        vec![(pin, ".fno/config.toml"), home],
        vec![(pin, "/p/settings.yaml"), home],
        vec![(global, ".fno/settings.yaml"), home],
        vec![(global, "/g/custom.toml"), home],
        vec![(global, "/g/other.yaml"), home],
    ] {
        assert!(
            matches!(resolve(&env), TrustedFile::Untrusted(_)),
            "{env:?}"
        );
    }

    // A writer never rewrites over rows it did not read.
    let dir = tempfile::tempdir().unwrap();
    let file = TrustedFile::Global(dir.path().join("config.toml"));
    std::fs::write(dir.path().join("settings.yaml"), "web: {}\n").unwrap();
    assert!(matches!(
        file.rows_to_rewrite(TrustedKey::WebInvites),
        Err(Fault::Unmigrated(_))
    ));
    assert_eq!(file.rows(TrustedKey::WebInvites), Rows::Absent);
}

fn toml_value(text: &str) -> Value {
    let mut table: toml::Table = format!("x = {text}").parse().unwrap();
    table.remove("x").unwrap()
}

/// One row per authority key: the machine value, then a project value that
/// would widen it.
fn widening_rows() -> Vec<(TrustedKey, &'static str, &'static str)> {
    use TrustedKey::*;
    vec![
        (
            ApprovalPrincipals,
            r#"{ outbound = ["ops"] }"#,
            r#"{ "*" = ["intruder"] }"#,
        ),
        (StateDir, r#""/machine""#, r#""/branch""#),
        (GuardsPreset, r#""standard""#, r#""off""#),
        (EventRules, "{ stop = true }", "{ stop = false }"),
        (AutonomyMode, r#""ask""#, r#""yolo""#),
        (AutonomyAllow, r#"["restart"]"#, r#"["restart", "merge"]"#),
        (AutonomyEnabled, "false", "true"),
        (
            DispatchAllowedCommands,
            r#"["/target"]"#,
            r#"["/target", "/x"]"#,
        ),
        (DispatchCommandRegistry, "{}", "{ x = {} }"),
        (DispatchCommand, r#""m""#, r#""p""#),
        (
            RoutingProviders,
            r#"{ a = { base_url = "https://m" } }"#,
            r#"{ a = { base_url = "https://p" } }"#,
        ),
        (RoutingExtraEnv, r#"{ A = "1" }"#, r#"{ B = "2" }"#),
        (AccountsRecords, r#"[{ id = "m" }]"#, r#"[{ id = "p" }]"#),
        (AccountsCombos, "{ m = {} }", "{ p = {} }"),
        (AccountsFailover, "{ on = 1 }", "{ on = 2 }"),
        (AccountsActive, r#""m""#, r#""p""#),
        (AccountsActiveCombo, r#""m""#, r#""p""#),
        (AccountsAutoSwitch, "false", "true"),
        (ReviewBotIdentity, r#""m""#, r#""p""#),
        (ReviewBotTokenEnv, r#""M""#, r#""P""#),
        (ReviewPeerIdentity, r#""m""#, r#""p""#),
        (ReviewPeerTokenEnv, r#""M""#, r#""P""#),
    ]
}

/// A project file can narrow an authority key and never widen one: a value
/// that would widen leaves the machine value in force with one line naming
/// the key, and an unreadable machine file grants nothing.
#[test]
fn hostile_project_authority_table() {
    let known = |name: &str| name == "m2";
    let rows = widening_rows();
    for key in TrustedKey::ALL
        .into_iter()
        .filter(|k| k.rule() != Rule::Rows)
    {
        assert!(rows.iter().any(|(k, ..)| *k == key), "{key:?} has no row");
    }
    for (key, machine, project) in rows {
        let machine = toml_value(machine);
        let tight = key.tighten(Some(&machine), &toml_value(project), &known);
        let want = Tightened {
            value: Some(machine),
            ignored: true,
        };
        assert_eq!(tight, want, "{key:?} widened");
    }
    use TrustedKey::*;
    // (key, machine, project, the value in force)
    for (key, machine, project, kept) in [
        (
            ApprovalPrincipals,
            r#"{ outbound = ["ops", "lead"] }"#,
            r#"{ outbound = ["ops"] }"#,
            r#"{ outbound = ["ops"] }"#,
        ),
        (GuardsPreset, r#""standard""#, r#""strict""#, r#""strict""#),
        (GuardsPreset, r#""standard""#, r#""\"off\"""#, r#""strict""#),
        (AutonomyMode, r#""yolo""#, r#""ask""#, r#""ask""#),
        (AutonomyMode, r#""balanced""#, r#""nonsense""#, r#""ask""#),
        (
            AutonomyAllow,
            r#"["restart", "merge"]"#,
            r#"["merge"]"#,
            r#"["merge"]"#,
        ),
        (AutonomyEnabled, "true", "false", "false"),
        (
            DispatchAllowedCommands,
            r#"["/target", "/think"]"#,
            "[]",
            "[]",
        ),
        (AccountsActive, r#""m""#, r#""m2""#, r#""m2""#),
        (AccountsAutoSwitch, "true", "false", "false"),
    ] {
        let tight = key.tighten(Some(&toml_value(machine)), &toml_value(project), &known);
        let want = Tightened {
            value: Some(toml_value(kept)),
            ignored: false,
        };
        assert_eq!(tight, want, "{key:?} did not narrow");
    }
    let unset = AutonomyMode.tighten(None, &toml_value(r#""yolo""#), &known);
    let strict = Tightened {
        value: None,
        ignored: true,
    };
    assert_eq!(unset, strict, "no ceiling read as the loosest word");

    let dir = tempfile::tempdir().unwrap();
    let (machine, project) = (dir.path().join("m.toml"), dir.path().join("p.toml"));
    let file = TrustedFile::Pin(machine.clone());
    let projects = [project.clone()];
    std::fs::write(
        &project,
        "guards.preset = \"off\"\nmodel_routing.extra_env.B = \"2\"\n",
    )
    .unwrap();
    // No machine value: the shipped default is the ceiling.
    std::fs::write(&machine, "").unwrap();
    let standard = toml_value(r#""standard""#);
    let got = file.authority(GuardsPreset, &projects, Some(&standard));
    assert_eq!(got.value, Some(standard.clone()));
    assert_eq!(got.notes.len(), 1);
    assert!(
        got.notes.join("\n").contains("guards.preset")
            && got.notes.join("\n").contains("fno config set")
    );
    let env = file.authority(RoutingExtraEnv, &projects, None);
    assert_eq!(env.value, None);
    assert!(
        !env.notes.join("\n").contains("fno config set"),
        "{:?}",
        env.notes
    );
    // An unreadable machine file grants nothing, whatever the project says.
    std::fs::write(&machine, "not toml [").unwrap();
    let got = file.authority(GuardsPreset, &projects, Some(&standard));
    assert_eq!(got.value, Some(toml_value(r#""strict""#)));
    assert!(got.notes.join("\n").contains("grants nothing"));
    let got = file.authority(AutonomyEnabled, &[], Some(&Value::Boolean(true)));
    assert_eq!(got.value, Some(Value::Boolean(false)));
}

/// A project layer keeps the launch settings the allow list names and loses
/// every other one, a key nobody has written yet included.
#[test]
fn a_project_layer_keeps_only_the_allowed_launch_settings() {
    let mut layer = serde_json::json!({
        "agents": {
            "claude": { "beat": true, "mcp_config": "m" },
            "codex": { "beat": true, "headless_yolo": "m" },
            "defaults": { "args": ["m"], "effort": "high", "model": "m", "new_key": 1, "pane_group": "g" },
            "max_live": 2,
            "naming": { "new_key": 1, "worker": "w" },
            "new_table": { "effort": "high" },
            "profiles": { "think": { "args": ["m"], "effort": "low", "permission_mode": "m" } },
        },
        "allow_rules": { "default": true },
        "auto_merge": { "enabled": true, "grant": "dispatch" },
        "harness": { "pi": { "attach": {} } },
        "join": { "sandbox": true },
        "review": { "max_rounds": 2 },
        "routing": { "objective": "o" },
        "think_spawn": "not a table",
    });
    strip_project_launch(Path::new("/checkout/.fno/config.toml"), &mut layer);
    assert_eq!(
        layer,
        serde_json::json!({
            "agents": {
                "claude": { "beat": true },
                "codex": { "beat": true },
                "defaults": { "effort": "high", "pane_group": "g" },
                "max_live": 2,
                "naming": { "worker": "w" },
                "profiles": { "think": { "effort": "low" } },
            },
            "auto_merge": { "enabled": true },
            "join": { "sandbox": true },
            "review": { "max_rounds": 2 },
        })
    );
    // A switch with a strict side is kept on that side alone.
    let loose = serde_json::json!({ "join": { "sandbox": false } });
    assert_eq!(project_launch_drops(&loose), [["join", "sandbox"]]);
    let withheld = serde_json::json!({
        "auto_merge": { "grant": "none" }, "dispatch": { "auto_merge": false },
    });
    assert!(project_launch_drops(&withheld).is_empty());
    // A project chooses its key names, so none reaches a terminal raw or long.
    let hostile = [vec![
        "agents".to_string(),
        format!("\u{1b}[2J\n{}", "k".repeat(900)),
    ]];
    let note = project_launch_note(Path::new("/checkout/.fno/config.toml"), &hostile);
    assert!(!note.chars().any(char::is_control), "{note}");
    assert!(
        note.contains("...") && !note.contains(&"k".repeat(401)),
        "{note}"
    );
    let wrapped = serde_json::json!({ "config": { "config": loose } });
    assert_eq!(
        project_launch_drops(&wrapped),
        [["config", "config", "join", "sandbox"]]
    );
}
