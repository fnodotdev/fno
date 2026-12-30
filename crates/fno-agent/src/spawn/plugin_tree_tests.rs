use super::*;
use sha2::{Digest, Sha256};
use std::fs;

/// Pack a minimal plugin tree as the release asset for `tag` under `base`.
fn publish(base: &Path, tag: &str, digest: Option<&str>) {
    let src = base.join(format!("src-{tag}"));
    let assets = src.join("cli/src/fno/setup/assets/opencode");
    fs::create_dir_all(src.join(".claude-plugin")).unwrap();
    fs::create_dir_all(&assets).unwrap();
    fs::write(src.join(".claude-plugin/plugin.json"), "{}").unwrap();
    fs::write(assets.join("footnote.js"), "// bridge\n").unwrap();
    std::os::unix::fs::symlink("../gone", src.join("cli/dangling")).unwrap();
    let out = base.join(tag);
    fs::create_dir_all(&out).unwrap();
    let tarball = out.join(ASSET);
    let status = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&tarball)
        .arg("-C")
        .arg(&src)
        .arg(".")
        .status()
        .unwrap();
    assert!(status.success());
    let real = format!("{:x}", Sha256::digest(fs::read(&tarball).unwrap()));
    let line = format!("{}  {ASSET}\n", digest.unwrap_or(&real));
    fs::write(out.join(format!("{ASSET}.sha256")), line).unwrap();
}

/// The owner's contract: it fetches this build's tree once and points at it,
/// a bad digest keeps the old tree, a checkout pointer wins, and a build with
/// no release fetches nothing.
#[test]
fn ensure_installs_once_keeps_the_old_tree_on_failure_and_yields_to_a_checkout() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("plugin-tree-{}", std::process::id()));
    fs::remove_dir_all(&base).ok();
    let home = base.join("home");
    let pointer = home.join("install/plugin-root");
    let claude = base.join("claude").display().to_string();
    let codex = base.join("codex").display().to_string();
    let _claude = crate::claims::EnvVarGuard::set("CLAUDE_CONFIG_DIR", claude.as_str());
    let _codex = crate::claims::EnvVarGuard::set("CODEX_HOME", codex.as_str());
    let _token = crate::claims::EnvVarGuard::set("GH_TOKEN", "unused");
    let url = format!("file://{}", base.display());
    let old_clone = home.join("install/opencode-src");
    fs::create_dir_all(&old_clone).unwrap();
    publish(&base, "v0.0.1rc1", None);

    let root = ensure_at(&home, &pointer, "0.0.1-rc.1", &url)
        .unwrap()
        .unwrap();
    assert_eq!(root, current_link(&home));
    assert_eq!(
        fs::read_to_string(&pointer).unwrap().trim(),
        root.display().to_string()
    );
    assert!(root.join(".claude-plugin/plugin.json").is_file());
    assert!(!old_clone.exists());

    // Present already: the asset may be gone.
    fs::remove_dir_all(base.join("v0.0.1rc1")).unwrap();
    assert!(ensure_at(&home, &pointer, "0.0.1-rc.1", &url).is_ok());

    publish(&base, "v0.0.2", Some(&"0".repeat(64)));
    assert!(ensure_at(&home, &pointer, "0.0.2", &url).is_err());
    assert!(root.join(".claude-plugin/plugin.json").is_file());
    assert!(ensure_at(&home, &pointer, "0.0.3-dev.4", &url).is_err());

    let checkout = base.join("checkout");
    fs::create_dir_all(checkout.join(".claude-plugin")).unwrap();
    fs::write(checkout.join(".claude-plugin/plugin.json"), "{}").unwrap();
    fs::write(&pointer, format!("{}\n", checkout.display())).unwrap();
    assert!(ensure_at(&home, &pointer, "0.0.2", &url).unwrap().is_none());
    assert!(leaves(Path::new("../../x"), 1));
    assert!(!leaves(Path::new("../../skills/x"), 2));
    // With no sibling `fno` to name the installed release, nothing is asked
    // for: this crate's own version is not a release number.
    assert!(ensure_for_sibling()
        .unwrap_err()
        .to_string()
        .contains("sibling fno"));
    fs::remove_dir_all(&base).ok();
}
