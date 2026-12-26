use super::*;
use std::fs;

/// A pack directory under `root/plugins/<pack_id>` declaring one kit.
fn write_pack(root: &Path, pack_id: &str, kit_yaml: &str) {
    let dir = root.join("plugins").join(pack_id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.yaml"),
        format!(
            "id: {pack_id}\nversion: 0.1.0\nfootnote_compat:\n  minimum: \"0.0.1\"\n{kit_yaml}\n"
        ),
    )
    .unwrap();
}

fn write_skill(dir: &Path, frontmatter_extra: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: x\ndescription: x{frontmatter_extra}\n---\n{body}\n"),
    )
    .unwrap();
}

/// Records `plugin@market` with one install row at `install_path`, scope
/// `user` unless `scope` says otherwise.
fn write_installed_plugins(home: &Path, plugin: &str, install_path: &Path, scope: Option<&str>) {
    let dir = home.join(".claude").join("plugins");
    fs::create_dir_all(&dir).unwrap();
    let scope_json = scope
        .map(|s| format!("\"scope\": \"{s}\","))
        .unwrap_or_default();
    fs::write(
        dir.join("installed_plugins.json"),
        format!(
            r#"{{"plugins": {{"{plugin}@market": [{{{scope_json} "installPath": "{}"}}]}}}}"#,
            install_path.display()
        ),
    )
    .unwrap();
}

#[test]
fn a_recorded_version_wins_over_an_unrecorded_newer_sibling() {
    let plugin_root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_pack(
        plugin_root.path(),
        "test-pack",
        "kits:\n  - id: t\n    skills:\n      - {id: \"myplugin:myskill\", from: home}\n",
    );
    let cache = home.path().join("cache");
    let v210 = cache.join("2.1.0");
    let v230 = cache.join("2.3.0");
    write_skill(&v210.join("skills").join("myskill"), "", "old");
    write_skill(&v230.join("skills").join("myskill"), "", "new");
    write_installed_plugins(home.path(), "myplugin", &v210, Some("user"));

    let resolved = resolve("t", plugin_root.path(), home.path()).expect("resolves");
    assert_eq!(resolved.loaded.len(), 1);
    assert_eq!(
        resolved.loaded.first().unwrap().dir,
        v210.join("skills").join("myskill")
    );
}

#[test]
fn a_project_only_skill_and_a_symlinked_one_are_left_out() {
    let plugin_root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_pack(
        plugin_root.path(),
        "test-pack",
        "kits:\n  - id: t\n    skills:\n      - {id: ghost, from: home, required: false}\n      \
         - {id: linked, from: home, required: false}\n",
    );
    // `ghost` exists nowhere under home: left out, not required, kit still resolves.
    // `linked` is a symlink under ~/.claude/skills pointing outside home.
    let outside = tempfile::tempdir().unwrap();
    write_skill(&outside.path().join("real"), "", "body");
    let skills_dir = home.path().join(".claude").join("skills");
    fs::create_dir_all(&skills_dir).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path().join("real"), skills_dir.join("linked")).unwrap();

    let resolved = resolve("t", plugin_root.path(), home.path()).expect("resolves");
    assert!(resolved.loaded.is_empty());
    assert_eq!(resolved.left_out.len(), 2);
    assert!(resolved
        .left_out
        .iter()
        .any(|l| l.id == "ghost" && l.reason.contains("user's own skill or plugin folders")));
    #[cfg(unix)]
    assert!(resolved
        .left_out
        .iter()
        .any(|l| l.id == "linked" && l.reason.contains("leaves")));
}

#[test]
#[cfg(unix)]
fn a_skill_folder_linked_into_agents_resolves_from_its_real_path() {
    let plugin_root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_pack(
        plugin_root.path(),
        "test-pack",
        "kits:\n  - id: t\n    skills:\n      - {id: linked, from: home}\n",
    );
    let real = home.path().join(".agents").join("skills").join("linked");
    write_skill(&real, "", "body");
    let claude_skills = home.path().join(".claude").join("skills");
    fs::create_dir_all(&claude_skills).unwrap();
    std::os::unix::fs::symlink(&real, claude_skills.join("linked")).unwrap();

    let resolved = resolve("t", plugin_root.path(), home.path()).expect("resolves");
    assert_eq!(resolved.loaded.len(), 1);
    assert_eq!(resolved.loaded.first().unwrap().dir, real);
}

#[test]
fn a_home_skill_beats_an_agents_skill_of_the_same_id() {
    let plugin_root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_pack(
        plugin_root.path(),
        "test-pack",
        "kits:\n  - id: t\n    skills:\n      - {id: dup, from: home}\n",
    );
    write_skill(
        &home.path().join(".claude").join("skills").join("dup"),
        "",
        "claude",
    );
    write_skill(
        &home.path().join(".agents").join("skills").join("dup"),
        "",
        "agents",
    );

    let resolved = resolve("t", plugin_root.path(), home.path()).expect("resolves");
    assert_eq!(
        resolved.loaded.first().unwrap().dir,
        home.path().join(".claude").join("skills").join("dup")
    );
}

#[test]
fn hooks_allowed_tools_and_an_outside_reach_are_each_left_out_with_their_reason() {
    let plugin_root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_pack(
        plugin_root.path(),
        "test-pack",
        "kits:\n  - id: t\n    skills:\n      \
         - {id: hooked, from: home, required: false}\n      \
         - {id: approved, from: home, required: false}\n      \
         - {id: reaches, from: home, required: false}\n",
    );
    let skills = home.path().join(".claude").join("skills");
    write_skill(
        &skills.join("hooked"),
        "\nhooks:\n  PostToolUse: []",
        "body",
    );
    write_skill(&skills.join("approved"), "\nallowed-tools: Read", "body");
    write_skill(
        &skills.join("reaches"),
        "",
        "see $CLAUDE_PLUGIN_ROOT/other.md",
    );

    let resolved = resolve("t", plugin_root.path(), home.path()).expect("resolves");
    assert!(resolved.loaded.is_empty());
    let reason = |id: &str| {
        resolved
            .left_out
            .iter()
            .find(|l| l.id == id)
            .map(|l| l.reason.clone())
            .unwrap_or_default()
    };
    assert!(reason("hooked").contains("hooks"));
    assert!(reason("approved").contains("allowed-tools"));
    assert!(reason("reaches").contains("CLAUDE_PLUGIN_ROOT"));
}

#[test]
fn a_plugin_level_hook_is_noted_but_does_not_block_the_skill() {
    let plugin_root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_pack(
        plugin_root.path(),
        "test-pack",
        "kits:\n  - id: t\n    skills:\n      - {id: \"hookplugin:ok\", from: home}\n",
    );
    let install_path = home.path().join("cache").join("hookplugin");
    write_skill(&install_path.join("skills").join("ok"), "", "fine");
    fs::create_dir_all(install_path.join("hooks")).unwrap();
    fs::write(install_path.join("hooks").join("hooks.json"), "{}").unwrap();
    write_installed_plugins(home.path(), "hookplugin", &install_path, Some("user"));

    let resolved = resolve("t", plugin_root.path(), home.path()).expect("resolves");
    assert_eq!(resolved.loaded.len(), 1);
    assert_eq!(resolved.plugin_notes.len(), 1);
    assert!(resolved
        .plugin_notes
        .first()
        .unwrap()
        .contains("hookplugin"));
}

#[test]
fn a_missing_required_skill_resolves_to_a_typed_error_and_no_folder() {
    let plugin_root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_pack(
        plugin_root.path(),
        "test-pack",
        "kits:\n  - id: t\n    skills:\n      - {id: ghost, from: home}\n",
    );
    let err = resolve("t", plugin_root.path(), home.path()).unwrap_err();
    assert!(matches!(err, KitError::RequiredMissing(_)));
    assert!(!home.path().join("kits").exists());
}

#[test]
fn an_unknown_kit_and_a_kit_declared_twice_are_both_typed_errors() {
    let plugin_root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_pack(
        plugin_root.path(),
        "pack-a",
        "kits:\n  - id: dup\n    skills:\n      - {id: a, from: home, required: false}\n",
    );
    assert_eq!(
        resolve("nope", plugin_root.path(), home.path()).unwrap_err(),
        KitError::Unknown("nope".to_string())
    );
    write_pack(
        plugin_root.path(),
        "pack-b",
        "kits:\n  - id: dup\n    skills:\n      - {id: b, from: home, required: false}\n",
    );
    assert!(matches!(
        resolve("dup", plugin_root.path(), home.path()).unwrap_err(),
        KitError::DeclaredTwice { .. }
    ));
}

#[test]
fn cleanup_keeps_a_named_folder_and_a_fresh_one_and_removes_the_rest() {
    let kits_dir = tempfile::tempdir().unwrap();
    let old = kits_dir.path().join("old-worker-aaaaaa");
    let kept = kits_dir.path().join("kept-worker-bbbbbb");
    let fresh = kits_dir.path().join("fresh-worker-cccccc");
    for dir in [&old, &kept, &fresh] {
        fs::create_dir_all(dir).unwrap();
    }
    let two_days_ago = SystemTime::now() - Duration::from_secs(48 * 60 * 60);
    for dir in [&old, &kept] {
        let file = std::fs::File::open(dir).unwrap();
        file.set_modified(two_days_ago).unwrap();
    }
    let named = |name: &str| name.starts_with("kept-");
    prune(kits_dir.path(), &named, SystemTime::now());
    assert!(!old.exists());
    assert!(kept.exists());
    assert!(fresh.exists());
}

#[test]
fn an_old_dot_prefixed_build_is_pruned_by_age_alone() {
    let kits_dir = tempfile::tempdir().unwrap();
    let half_built = kits_dir.path().join(".worker-aaaaaa");
    let fresh_half_built = kits_dir.path().join(".worker-bbbbbb");
    for dir in [&half_built, &fresh_half_built] {
        fs::create_dir_all(dir).unwrap();
    }
    let two_days_ago = SystemTime::now() - Duration::from_secs(48 * 60 * 60);
    std::fs::File::open(&half_built)
        .unwrap()
        .set_modified(two_days_ago)
        .unwrap();
    // `named` never matches a dot-prefixed name: nothing but age decides it.
    let named = |_: &str| true;
    prune(kits_dir.path(), &named, SystemTime::now());
    assert!(
        !half_built.exists(),
        "a crashed build past MAX_AGE is never kept"
    );
    assert!(fresh_half_built.exists(), "a build still in flight stays");
}

#[test]
fn an_unreadable_saved_job_keeps_its_kit_folder() {
    let kits_dir = tempfile::tempdir().unwrap();
    let folder = kits_dir.path().join("worker-aaaaaa");
    fs::create_dir_all(&folder).unwrap();
    let two_days_ago = SystemTime::now() - Duration::from_secs(48 * 60 * 60);
    std::fs::File::open(&folder)
        .unwrap()
        .set_modified(two_days_ago)
        .unwrap();

    let jobs_root = tempfile::tempdir().unwrap();
    // A directory named state.json fails neither "not found" nor "not a
    // directory", the same shape a permission error or a mid-write
    // truncation leaves: saved_job_texts cannot tell what it would have
    // said, so it must read as "keep", never "nobody names it".
    fs::create_dir_all(jobs_root.path().join("job1").join("state.json")).unwrap();

    let named =
        |name: &str| kit_folder_named(name, kits_dir.path(), &[jobs_root.path().to_path_buf()]);
    prune(kits_dir.path(), &named, SystemTime::now());
    assert!(
        folder.exists(),
        "an unreadable saved job must keep the folder, never delete it"
    );
}

#[test]
fn skill_frontmatter_accepts_crlf_and_refuses_a_missing_closing_line() {
    let dir = tempfile::tempdir().unwrap();
    let crlf = dir.path().join("crlf.md");
    fs::write(
        &crlf,
        "---\r\nname: x\r\nhooks:\r\n  PostToolUse: []\r\n---\r\nbody\r\n",
    )
    .unwrap();
    let frontmatter = read_skill_frontmatter(&crlf).expect("CRLF frontmatter parses");
    assert!(
        frontmatter.hooks.is_some(),
        "a CRLF hooks line must still be read, never silently skipped"
    );

    let unclosed = dir.path().join("unclosed.md");
    fs::write(
        &unclosed,
        "---\nname: x\ndescription: x\nbody with no closing line\n",
    )
    .unwrap();
    let err = read_skill_frontmatter(&unclosed).unwrap_err();
    assert!(err.to_string().contains("closing"));
}
