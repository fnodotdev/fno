use super::*;
use std::fs;

/// The fresh-install reader: a pointer naming an old harness cache
/// version drops when the registry names a different live root, and a
/// pointer naming a stage tree outside any harness cache stays first.
#[test]
fn candidates_guard_drops_a_stale_cache_pointer_and_keeps_a_live_one_first() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("pi-candidates-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let fno_home = base.join("home");
    let claude = base.join("claude");
    let registry = claude.join("plugins/installed_plugins.json");
    fs::create_dir_all(registry.parent().unwrap()).unwrap();
    let new_root = claude.join("plugins/cache/fno/fno/0.4.5");
    let old_root = claude.join("plugins/cache/fno/fno/0.0.19");
    for root in [&new_root, &old_root] {
        fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        fs::write(root.join(".claude-plugin/plugin.json"), "{}").unwrap();
    }
    fs::write(
        &registry,
        format!(
            r#"{{"plugins": {{"fno@fno": [{{"scope": "user", "installPath": "{}"}}]}}}}"#,
            new_root.display()
        ),
    )
    .unwrap();
    fs::create_dir_all(base.join("codex")).unwrap();
    let _claude_env =
        crate::claims::EnvVarGuard::set("CLAUDE_CONFIG_DIR", claude.display().to_string().as_str());
    let _codex_env = crate::claims::EnvVarGuard::set(
        "CODEX_HOME",
        base.join("codex").display().to_string().as_str(),
    );

    // Arm one: the stale cache pointer drops; the registry root leads.
    let pointer = fno_home.join("install/plugin-root");
    fs::create_dir_all(pointer.parent().unwrap()).unwrap();
    fs::write(&pointer, format!("{}\n", old_root.display())).unwrap();
    let candidates = plugin_root_candidates(&fno_home);
    assert_eq!(candidates.first(), Some(&new_root));
    assert!(!candidates.contains(&old_root), "{candidates:?}");

    // Arm two: a stage-tree pointer stays first, the registry root follows.
    let stage = fno_home.join("install/plugin-stage/fno");
    fs::create_dir_all(&stage).unwrap();
    fs::write(&pointer, format!("{}\n", stage.display())).unwrap();
    let candidates = plugin_root_candidates(&fno_home);
    assert_eq!(candidates.first(), Some(&stage));
    assert_eq!(candidates.get(1), Some(&new_root));
    let _ = fs::remove_dir_all(&base);
}
