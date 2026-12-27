use super::*;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

fn write_skill(root: &Path, name: &str) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), "# skill\n").unwrap();
    dir
}

#[test]
fn claude_bare_name_answers_found_absent_and_no_roots() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let project = tmp.path().join("project");
    let skill = write_skill(&home.join(".claude").join("skills"), "target");
    let roots = vec![
        home.join(".claude").join("skills"),
        project.join(".claude").join("skills"),
    ];
    let plugins = ClaudePluginSkills::default();
    let (status, reason) = skill_presence_in("target", "claude", "ctx", roots.clone(), &plugins);
    assert_eq!(status, "satisfiable");
    assert!(reason.contains(&skill.display().to_string()));
    let (status, _) = skill_presence_in("nope", "claude", "ctx", roots.clone(), &plugins);
    assert_eq!(status, "unavailable");
    let empty = vec![tmp.path().join("missing-a"), tmp.path().join("missing-b")];
    let (status, reason) = skill_presence_in("target", "claude", "ctx", empty, &plugins);
    assert_eq!(status, "unverifiable");
    assert!(reason.contains("no skill root exists on this host"));
}

#[test]
fn claude_plugin_qualified_name_reads_the_manifest() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let install = tmp.path().join("install");
    write_skill(&install.join("skills"), "review-helper");
    let manifest = home
        .join(".claude")
        .join("plugins")
        .join("installed_plugins.json");
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(
        &manifest,
        format!(
            r#"{{"plugins":{{"fno@m":[{{"installPath":"{}"}}]}}}}"#,
            install.display()
        ),
    )
    .unwrap();
    let roots = vec![home.join(".claude").join("skills")];
    let plugins = claude_plugin_skills(&home);
    let (status, reason) = skill_presence_in(
        "fno:review-helper",
        "claude",
        "ctx",
        roots.clone(),
        &plugins,
    );
    assert_eq!(status, "satisfiable");
    assert!(reason.contains("plugin skill resolves at"));
    fs::write(
        home.join(".claude").join("settings.json"),
        r#"{"enabledPlugins":{"fno@m":false}}"#,
    )
    .unwrap();
    let plugins = claude_plugin_skills(&home);
    let (status, _) = skill_presence_in("fno:review-helper", "claude", "ctx", roots, &plugins);
    assert_eq!(status, "unavailable");
}

#[test]
fn unreadable_plugin_manifest_degrades_open() {
    let tmp = TempDir::new().unwrap();
    let roots = vec![tmp.path().join("home").join(".claude").join("skills")];
    let plugins = ClaudePluginSkills::default();
    let (status, reason) = skill_presence_in("fno:target", "claude", "ctx", roots, &plugins);
    assert_eq!(status, "unverifiable");
    assert!(reason.contains("absent or unreadable"));
}

#[test]
fn codex_and_opencode_bare_names_resolve_from_their_roots() {
    let tmp = TempDir::new().unwrap();
    let codex_root = tmp.path().join("home").join(".codex").join("skills");
    write_skill(&codex_root, "review");
    let (status, _) = skill_presence_in(
        "review",
        "codex",
        "ctx",
        vec![codex_root],
        &ClaudePluginSkills::default(),
    );
    assert_eq!(status, "satisfiable");
    let open_dir = tmp.path().join("opencode");
    write_skill(&open_dir.join("skill"), "target");
    let roots = vec![open_dir.join("skill"), open_dir.join("skills")];
    let (status, _) = skill_presence_in(
        "target",
        "opencode",
        "ctx",
        roots,
        &ClaudePluginSkills::default(),
    );
    assert_eq!(status, "satisfiable");
}

#[test]
fn unknown_harness_and_qualified_non_claude_degrade_open() {
    let roots =
        harness_skill_roots_in("gemini", Some(Path::new("/h")), Some(Path::new("/p")), None);
    assert!(roots.is_empty());
    let plugins = ClaudePluginSkills::default();
    let (status, reason) = skill_presence_in("target", "gemini", "ctx", roots, &plugins);
    assert_eq!(status, "unverifiable");
    assert!(reason.contains("no skill roots for harness=gemini"));
    let (status, reason) = skill_presence_in(
        "fno:target",
        "codex",
        "ctx",
        vec![PathBuf::from("/x")],
        &plugins,
    );
    assert_eq!(status, "unverifiable");
    assert!(reason.contains("harness=codex"));
}

#[test]
fn the_listing_unions_roots_and_plugins() {
    let tmp = TempDir::new().unwrap();
    let root_a = tmp.path().join("a");
    let root_b = tmp.path().join("b");
    write_skill(&root_a, "target");
    write_skill(&root_b, "think");
    let mut plugins = ClaudePluginSkills::default();
    plugins
        .skills
        .insert("fno:review".to_string(), root_a.join("target"));
    let listing = skills_for_harness_in(&[root_a, root_b], &plugins);
    assert_eq!(listing, vec!["fno:review", "target", "think"]);
}

/// The node update door and dispatch read one allowed-command answer: a
/// command the machine list names passes both, and one it does not name is
/// refused by both.
#[test]
fn allowed_commands_write_and_dispatch_agree() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let pin = dir.path().join("config.toml");
    let cwd = dir.path().to_path_buf();
    for (body, listed) in [
        (
            "[dispatch]\nallowed_commands = [\"/target\", \"/zzcustom\"]\n",
            true,
        ),
        ("[dispatch]\nallowed_commands = [\"/target\"]\n", false),
        ("", false),
    ] {
        std::fs::write(&pin, body).unwrap();
        std::env::set_var("FNO_CONFIG", &pin);
        let (refusal, _) = crate::backlog::fields::dispatch_command_gate("zzcustom");
        let dispatch = allowed_commands(&cwd).iter().any(|c| c == "/zzcustom");
        std::env::remove_var("FNO_CONFIG");
        assert_eq!(dispatch, listed, "{body}");
        assert_eq!(refusal.is_none(), listed, "{body}");
    }
}
