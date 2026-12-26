//! Contracts for the cli-hooks installers, replacing the deleted Python
//! installer tests: merge without clobbering, backup before write, the Codex
//! layer refusals and legacy migration, and Claude's repair rules.

use super::*;

const CMD: &str = "/opt/footnote/hooks/session-start.sh";

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn codex_toml(command: &str) -> String {
    format!(
        "[[hooks.SessionStart]]\n\n[[hooks.SessionStart.hooks]]\ntype = \"command\"\ncommand = {}\n",
        Value::String(command.into())
    )
}

fn session_hooks(command: &str) -> Value {
    json!({"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": command}]}]}})
}

#[test]
fn codex_appends_refuses_malformed_layers_and_migrates_only_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let legacy = dir.path().join("hooks.json");

    // An append keeps the user's comments and hooks, and backs up first.
    let original = "# my codex config\nmodel = \"gpt-5\"\n\n[[hooks.Stop]]\n\n\
                    [[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"my-stop.sh\"\n";
    std::fs::write(&config, original).unwrap();
    let res = install_codex(CMD, &config, &legacy, false);
    assert!(
        res.changed && res.needs_trust && res.error.is_none(),
        "{res:?}"
    );
    assert_eq!(
        std::fs::read_to_string(res.backup.unwrap()).unwrap(),
        original
    );
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.starts_with(original) && text.contains(crate::uninstall::CODEX_BLOCK_MARK));
    let parsed = parse_toml(&text).unwrap();
    assert_eq!(
        parsed["hooks"]["Stop"][0]["hooks"][0]["command"],
        "my-stop.sh"
    );
    let commands = session_start_commands(&parsed, "config.toml").unwrap();
    assert_eq!(commands, vec![format!("env FNO_PLATFORM=codex {CMD}")]);
    // A re-run is a no-op.
    let again = install_codex(CMD, &config, &legacy, false);
    assert!(!again.changed && again.already_present);

    // Both layers holding our hook: warn, and leave the JSON byte-identical.
    std::fs::write(&config, codex_toml(CMD)).unwrap();
    std::fs::write(&legacy, session_hooks(CMD).to_string()).unwrap();
    let before = std::fs::read(&legacy).unwrap();
    let res = install_codex(CMD, &config, &legacy, false);
    let note = res.note.unwrap();
    assert!(note.contains("both Codex hook layers") && note.contains("TOML is preferred"));
    assert_eq!(std::fs::read(&legacy).unwrap(), before);

    // Migration drops only our SessionStart hook, keeps foreign events and
    // the description, and backs up the exact original bytes.
    let mixed = json!({
        "description": "Mixed legacy hooks",
        "hooks": {
            "SessionStart": [{"hooks": [{"type": "command", "command": CMD}]}],
            "Stop": [{"hooks": [{"type": "command", "command": "foreign-stop.sh"}]}],
        }
    });
    let mixed_text = serde_json::to_string_pretty(&mixed).unwrap() + "\n";
    std::fs::write(&legacy, &mixed_text).unwrap();
    let res = install_codex(CMD, &config, &legacy, true);
    let remaining = read_json(&legacy);
    assert!(remaining["hooks"].get("SessionStart").is_none());
    assert_eq!(
        remaining["hooks"]["Stop"][0]["hooks"][0]["command"],
        "foreign-stop.sh"
    );
    assert_eq!(remaining["description"], "Mixed legacy hooks");
    assert_eq!(
        std::fs::read_to_string(res.legacy_backup.unwrap()).unwrap(),
        mixed_text
    );
    assert!(res.note.unwrap().contains("foreign hooks were preserved"));

    // A wholly footnote-owned legacy file is removed outright.
    std::fs::write(&legacy, session_hooks(CMD).to_string()).unwrap();
    install_codex(CMD, &config, &legacy, true);
    assert!(!legacy.exists());

    // A malformed layer refuses before any write.
    let fresh = dir.path().join("fresh.toml");
    std::fs::write(&legacy, "{not json").unwrap();
    let res = install_codex(CMD, &fresh, &legacy, true);
    assert!(res.error.unwrap().contains("malformed") && !res.changed && !res.needs_trust);
    assert!(!fresh.exists());
    assert_eq!(std::fs::read_to_string(&legacy).unwrap(), "{not json");

    // A trust table of the wrong shape is malformed too.
    std::fs::remove_file(&legacy).unwrap();
    std::fs::write(&fresh, "[hooks]\nstate = \"bad\"\n").unwrap();
    let res = install_codex(CMD, &fresh, &legacy, false);
    assert!(
        res.error
            .unwrap()
            .contains("`hooks.state` is not an object")
            && !res.changed
    );
    assert_eq!(
        std::fs::read_to_string(&fresh).unwrap(),
        "[hooks]\nstate = \"bad\"\n"
    );
}

#[test]
fn claude_merges_quotes_repairs_and_never_ping_pongs() {
    let dir = tempfile::tempdir().unwrap();
    let script = |name: &str, live: bool| {
        let p = dir.path().join(name).join("hooks/worktree-remove.sh");
        if live {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "#!/usr/bin/env bash\n").unwrap();
        }
        p.display().to_string()
    };
    let commands = |path: &Path| -> Vec<String> {
        read_json(path)["hooks"]["WorktreeRemove"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["hooks"].as_array().unwrap().clone())
            .map(|h| h["command"].as_str().unwrap().to_string())
            .collect()
    };

    // A merge keeps other settings and hooks, and quotes a spacey path.
    let settings = dir.path().join("settings.json");
    std::fs::write(
        &settings,
        json!({"model": "opus", "hooks": {"WorktreeRemove": [{"hooks": [{"command": "/other/plugin.sh"}]}]}})
            .to_string(),
    )
    .unwrap();
    let spacey = script("My Plugins", true);
    let res = install_claude_worktree_remove(&spacey, &settings, false);
    assert!(res.changed && res.backup.is_some());
    assert_eq!(read_json(&settings)["model"], "opus");
    let wired = commands(&settings);
    assert_eq!(wired[0], "/other/plugin.sh");
    assert_eq!(
        shlex::split(&wired[1]).unwrap(),
        vec!["bash".to_string(), spacey.clone()]
    );
    assert!(install_claude_worktree_remove(&spacey, &settings, false).already_present);

    // A malformed file is a refusal and stays untouched.
    let broken = dir.path().join("broken.json");
    std::fs::write(&broken, "{not json").unwrap();
    let res = install_claude_worktree_remove(&spacey, &broken, false);
    assert!(res.error.unwrap().contains("malformed") && !res.changed);
    assert_eq!(std::fs::read_to_string(&broken).unwrap(), "{not json");

    // A dead path is repaired in place, even by the automatic repair.
    let fixed = dir.path().join("fixed.json");
    install_claude_worktree_remove(&script("archived", false), &fixed, false);
    let live = script("canonical", true);
    let res = install_claude_worktree_remove(&live, &fixed, true);
    assert!(res.changed && res.note.unwrap().starts_with("re-pointed from"));
    assert_eq!(commands(&fixed), vec![format!("bash {}", sh_quote(&live))]);

    // A live other root: an explicit install converges, the repair holds.
    let (a, b) = (script("a", true), script("b", true));
    let pinned = dir.path().join("pinned.json");
    install_claude_worktree_remove(&a, &pinned, false);
    let before = std::fs::read_to_string(&pinned).unwrap();
    let res = install_claude_worktree_remove(&b, &pinned, true);
    assert!(res.already_present && !res.changed);
    assert_eq!(std::fs::read_to_string(&pinned).unwrap(), before);
    assert!(install_claude_worktree_remove(&b, &pinned, false).changed);
    assert_eq!(commands(&pinned), vec![format!("bash {}", sh_quote(&b))]);

    // Repair never wires a hook that was not there.
    let bare = dir.path().join("bare.json");
    std::fs::write(&bare, "{\"model\": \"opus\"}").unwrap();
    let res = install_claude_worktree_remove(&b, &bare, true);
    assert!(!res.changed && !res.already_present);
    assert_eq!(read_json(&bare), json!({"model": "opus"}));
}
#[test]
fn claude_auto_mode_rules_merge_without_widening_other_settings() {
    const STATE: &str = "Footnote State Writes: Allow only fno commands whose complete effect stays within ~/.fno state, such as fno inbox decisions set, fno doctor event emit, and local backlog updates. Exclude backlog advance or dispatch, PR operations, Claude Code settings, credentials, OS or GitHub permissions, and sandbox controls. Permit fno agent spawn only to start a local Footnote worker; this does not approve commands later run by that worker or remote hosts.";
    const ROLES: &str = "Footnote Role Grants: Allow fno agent hq promote, fno agent hq grant, and fno agent hq promote only for Footnote role changes stored under ~/.fno. This does not grant OS, GitHub, or Claude Code permissions, edit credentials or settings, or disable sandbox controls.";

    const ATTEST: &str = FOOTNOTE_REVIEW_ATTESTATION_RULE;

    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    std::fs::write(
        &settings,
        json!({
            "model": "opus",
            "permissions": {"allow": ["Bash(cargo test *)"]},
            "autoMode": {"allow": ["$defaults", "My custom Auto Mode rule", "Footnote State Writes: old rule"]}
        })
        .to_string(),
    )
    .unwrap();

    let result = install_claude_auto_mode_allow(&settings);
    assert!(result.changed && result.error.is_none(), "{result:?}");
    let written = read_json(&settings);
    assert_eq!(written["model"], "opus");
    assert_eq!(written["permissions"]["allow"][0], "Bash(cargo test *)");
    assert_eq!(
        written["autoMode"]["allow"],
        json!([
            "$defaults",
            "My custom Auto Mode rule",
            STATE,
            ROLES,
            ATTEST
        ])
    );
    let second = install_claude_auto_mode_allow(&settings);
    assert!(!second.changed && second.already_present);

    let fresh = dir.path().join("fresh/settings.json");
    assert!(install_claude_auto_mode_allow(&fresh).changed);
    assert_eq!(read_json(&fresh)["autoMode"]["allow"][0], "$defaults");
}

#[test]
fn claude_auto_mode_rules_refuse_malformed_settings_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    std::fs::write(&settings, "{not json").unwrap();

    let result = install_claude_auto_mode_allow(&settings);
    assert!(result.error.as_deref().unwrap().contains("malformed"));
    assert!(!result.changed);
    assert_eq!(std::fs::read_to_string(settings).unwrap(), "{not json");

    for (name, contents, expected) in [
        (
            "auto-mode-shape.json",
            r#"{"autoMode":[]}"#,
            "`autoMode` is not an object",
        ),
        (
            "allow-shape.json",
            r#"{"autoMode":{"allow":"keep this"}}"#,
            "`autoMode.allow` is not an array",
        ),
    ] {
        let settings = dir.path().join(name);
        std::fs::write(&settings, contents).unwrap();
        let result = install_claude_auto_mode_allow(&settings);
        assert!(result.error.as_deref().unwrap().contains(expected));
        assert!(!result.changed);
        assert_eq!(std::fs::read_to_string(settings).unwrap(), contents);
    }
}

#[test]
fn claude_otel_env_writes_only_while_the_receiver_owns_the_port() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    let port_file = dir.path().join("otel/port");
    std::fs::write(
        &settings,
        json!({"model": "opus", "env": {"KEEP": "1"}}).to_string(),
    )
    .unwrap();

    let no_receiver = install_claude_otel_env(&settings, &port_file);
    assert!(!no_receiver.changed && no_receiver.already_present);
    assert!(!std::fs::read_to_string(&settings)
        .unwrap()
        .contains("OTEL_LOGS_EXPORTER"));

    std::fs::create_dir_all(port_file.parent().unwrap()).unwrap();
    std::fs::write(&port_file, "4319\n").unwrap();
    let result = install_claude_otel_env(&settings, &port_file);
    assert!(result.changed && result.error.is_none(), "{result:?}");
    let env = read_json(&settings).get("env").cloned().unwrap_or_default();
    assert_eq!(env.get("KEEP"), Some(&json!("1")));
    assert_eq!(env.get("CLAUDE_CODE_ENABLE_TELEMETRY"), Some(&json!("1")));
    assert_eq!(
        env.get("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT"),
        Some(&json!("http://127.0.0.1:4319/v1/logs"))
    );
    assert_eq!(claude_otel_env_status(&settings, &port_file), Ok(true));

    std::fs::write(&port_file, "4320\n").unwrap();
    assert_eq!(claude_otel_env_status(&settings, &port_file), Ok(false));
    assert!(install_claude_otel_env(&settings, &port_file).changed);
    assert!(!install_claude_otel_env(&settings, &port_file).changed);

    let foreign = dir.path().join("foreign.json");
    let body = json!({"env": {"OTEL_EXPORTER_OTLP_ENDPOINT": "http://collector:4318"}}).to_string();
    std::fs::write(&foreign, &body).unwrap();
    assert!(install_claude_otel_env(&foreign, &port_file).already_present);
    assert_eq!(std::fs::read_to_string(&foreign).unwrap(), body);

    let bad = dir.path().join("bad.json");
    std::fs::write(&bad, r#"{"env":[]}"#).unwrap();
    let refused = install_claude_otel_env(&bad, &port_file);
    assert!(refused
        .error
        .as_deref()
        .unwrap()
        .contains("`env` is not an object"));
}

#[test]
fn claude_settings_path_respects_config_dir_override() {
    let home = Path::new("/home/worker");
    let account = Path::new("/var/tmp/claude-account");
    assert_eq!(
        claude_settings_path(home, None),
        home.join(".claude/settings.json")
    );
    assert_eq!(
        claude_settings_path(home, Some(account)),
        account.join("settings.json")
    );
}

#[test]
fn write_json_edits_in_place_and_backs_up_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let original = "{\n    \"zeta\": [1,2],\n    \"hooks\": {\"Stop\": [{\"x\": 1}]},\n    \"alpha\": true\n}\n";
    std::fs::write(&path, original).unwrap();
    let mut data: Value = serde_json::from_str(original).unwrap();
    data.pointer_mut("/hooks")
        .and_then(Value::as_object_mut)
        .unwrap()
        .insert("SessionStart".into(), json!([{"hooks": []}]));
    let bak = write_json(&path, &data).unwrap().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("{\n    \"zeta\": [1,2],\n"), "{text}");
    assert!(text.ends_with("    \"alpha\": true\n}\n"), "{text}");
    assert_eq!(read_json(&path), data);
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), original);

    data.as_object_mut()
        .unwrap()
        .insert("alpha".into(), json!(false));
    write_json(&path, &data).unwrap();
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), original);
    assert!(write_json(&path, &data).unwrap().is_none());
}

#[test]
fn write_json_refuses_what_it_cannot_edit_in_place_and_follows_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    // Duplicate keys: serde reads the last, the CST edit reaches the first.
    let dup = dir.path().join("dup.json");
    std::fs::write(&dup, "{\"a\": 1, \"a\": 2}\n").unwrap();
    assert!(write_json(&dup, &json!({"a": 3})).is_err());
    assert_eq!(
        std::fs::read_to_string(&dup).unwrap(),
        "{\"a\": 1, \"a\": 2}\n"
    );

    let real = dir.path().join("real.json");
    std::fs::write(&real, "{\n    \"a\": 1\n}\n").unwrap();
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    write_json(&link, &json!({"a": 2})).unwrap();
    assert!(std::fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        std::fs::read_to_string(&real).unwrap(),
        "{\n    \"a\": 2\n}\n"
    );
}
