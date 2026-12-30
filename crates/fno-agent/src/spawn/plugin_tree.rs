//! The one owner of the plugin tree on a machine whose agent tool ships no
//! copy of its own: the release's `fno-plugin.tar.gz` for this build, in
//! `<fno home>/install/plugin-release/<version>/`, reached through the
//! `current` link the plugin-root pointer names. A version change installs a
//! new folder and moves the link, so the pointer never names a missing dir.

use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use crate::release_fetch::{download_verified, release_repo, release_tag, FetchError};

const ASSET: &str = "fno-plugin.tar.gz";

/// `<fno home>/install/plugin-release`.
pub fn release_dir(fno_home: &Path) -> PathBuf {
    fno_home.join("install").join("plugin-release")
}

/// The path the pointer and every written hook command name.
pub fn current_link(fno_home: &Path) -> PathBuf {
    release_dir(fno_home).join("current")
}

pub fn fno_home() -> PathBuf {
    match std::env::var_os("FNO_HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home),
        _ => crate::plugin_install::state_root(),
    }
}

/// Make this release's tree present and point at it. `Ok(None)`: the pointer
/// already names a live tree that is neither a harness cache nor ours (a
/// checkout or a dev stage), and it wins.
pub fn ensure(version: &str) -> Result<Option<PathBuf>, FetchError> {
    let base = format!("https://github.com/{}/releases/download", release_repo());
    ensure_at(
        &fno_home(),
        &crate::plugin_install::plugin_root_pointer(),
        version,
        &base,
    )
}

/// [`ensure`] for a caller inside the `fno-agent` crate, whose own version is
/// not the release number: the sibling `fno` reports it.
pub fn ensure_for_sibling() -> Result<Option<PathBuf>, FetchError> {
    let version = crate::plugins::verify::sibling_release_version()
        .ok_or_else(|| FetchError("the sibling fno reports no version".into()))?;
    ensure(&version)
}

/// Bring an installed release tree to the running build, after an update of
/// any channel. No tree on the machine means nothing to do.
pub fn refresh_installed() {
    if !current_link(&fno_home()).exists() || matches_running_build(&fno_home()) {
        return;
    }
    if let Err(e) = ensure_for_sibling() {
        eprintln!("fno: the plugin files were not refreshed: {e}");
    }
}

/// True while `current` names the folder of the running release.
pub fn matches_running_build(fno_home: &Path) -> bool {
    let Ok(target) = std::fs::read_link(current_link(fno_home)) else {
        return false;
    };
    crate::plugins::verify::sibling_release_version().is_some_and(|v| target == Path::new(&v))
}

pub fn ensure_at(
    fno_home: &Path,
    pointer: &Path,
    version: &str,
    base_url: &str,
) -> Result<Option<PathBuf>, FetchError> {
    let dir = release_dir(fno_home);
    if other_tree_wins(pointer, &dir) {
        return Ok(None);
    }
    let tag = release_tag(version)
        .filter(|tag| tag != "nightly")
        .ok_or_else(|| {
            FetchError(format!(
                "{version} is not a released build, so it has no plugin files to fetch"
            ))
        })?;
    let tree = dir.join(version);
    if !crate::opencode_install::is_footnote_tree(&tree) {
        install(&dir, &tree, &format!("{base_url}/{tag}/{ASSET}"))?;
    }
    let previous = std::fs::read_link(current_link(fno_home)).ok();
    flip(&dir, version)?;
    write_pointer(pointer, &current_link(fno_home))?;
    prune(&dir, version, previous.as_deref());
    drop_old_clone(fno_home, pointer);
    Ok(Some(current_link(fno_home)))
}

fn other_tree_wins(pointer: &Path, release: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(pointer) else {
        return false;
    };
    let root = PathBuf::from(text.trim());
    if !root.join(".claude-plugin/plugin.json").is_file() || root.join(".git").is_file() {
        return false;
    }
    let claude_cache = crate::plugin_install::claude_config_dir().join("plugins/cache");
    !root.starts_with(release)
        && !root.starts_with(claude_cache)
        && !crate::codex_converge::in_plugin_cache(&root, &crate::codex_converge::codex_home())
}

fn io_err(what: &Path, e: std::io::Error) -> FetchError {
    FetchError(format!("{}: {e}", what.display()))
}

/// Download into a staging dir of this process's own, check the tree, and
/// rename it into place. A second installer that got there first wins.
fn install(dir: &Path, tree: &Path, url: &str) -> Result<(), FetchError> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let staging = dir.join(format!(".staging-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&staging).map_err(|e| io_err(&staging, e))?;
    let outcome = place(&staging, tree, url);
    std::fs::remove_dir_all(&staging).ok();
    outcome
}

fn place(staging: &Path, tree: &Path, url: &str) -> Result<(), FetchError> {
    let unpacked = download_verified(url, staging)?;
    check_links(&unpacked, &unpacked)?;
    if !crate::opencode_install::is_footnote_tree(&unpacked) {
        return Err(FetchError(format!("{url} holds no footnote plugin tree")));
    }
    // Rename first: a good folder another installer placed is never
    // removed. Only one that fails the tree check is cleared.
    match std::fs::rename(&unpacked, tree) {
        Ok(()) => Ok(()),
        Err(_) if crate::opencode_install::is_footnote_tree(tree) => Ok(()),
        Err(_) => {
            std::fs::remove_dir_all(tree).ok();
            std::fs::rename(&unpacked, tree).map_err(|e| io_err(tree, e))
        }
    }
}

/// Refuse a symlink that leaves the tree. A link to a missing file inside
/// the tree passes: the release payload carries some.
fn check_links(root: &Path, dir: &Path) -> Result<(), FetchError> {
    for entry in std::fs::read_dir(dir).map_err(|e| io_err(dir, e))? {
        let entry = entry.map_err(|e| io_err(dir, e))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| io_err(&path, e))?;
        if kind.is_dir() {
            check_links(root, &path)?;
        } else if kind.is_symlink() {
            let target = std::fs::read_link(&path).map_err(|e| io_err(&path, e))?;
            let depth = path
                .strip_prefix(root)
                .map_or(0, |rel| rel.components().count().saturating_sub(1));
            if leaves(&target, depth) {
                return Err(FetchError(format!(
                    "{} links out of the plugin tree",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

fn leaves(target: &Path, mut depth: usize) -> bool {
    for part in target.components() {
        match part {
            Component::ParentDir => match depth.checked_sub(1) {
                Some(up) => depth = up,
                None => return true,
            },
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return true,
        }
    }
    false
}

/// Point `current` at `version` with a rename over the old link.
fn flip(dir: &Path, version: &str) -> Result<(), FetchError> {
    let next = dir.join(format!(".current-{}", std::process::id()));
    std::fs::remove_file(&next).ok();
    std::os::unix::fs::symlink(version, &next).map_err(|e| io_err(&next, e))?;
    let current = dir.join("current");
    std::fs::rename(&next, &current).map_err(|e| io_err(&current, e))
}

fn write_pointer(pointer: &Path, root: &Path) -> Result<(), FetchError> {
    if let Some(parent) = pointer.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    let next = pointer.with_extension(format!("new-{}", std::process::id()));
    std::fs::write(&next, format!("{}\n", root.display())).map_err(|e| io_err(&next, e))?;
    std::fs::rename(&next, pointer).map_err(|e| io_err(pointer, e))
}

/// Keep the new folder, the one before it (a running session may still hold
/// that path) and any folder placed in the last hour (another installer may
/// not have linked it yet). A staging folder a killed run left goes after a
/// day.
fn prune(dir: &Path, version: &str, previous: Option<&Path>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let staging = name.starts_with(".staging-");
        let keep = name == version
            || previous == Some(Path::new(&name))
            || (name.starts_with('.') && !staging)
            || name == "current"
            || placed_within(&entry, if staging { 86_400 } else { 3_600 });
        if !keep {
            std::fs::remove_dir_all(entry.path()).ok();
        }
    }
}

/// A rename stamps the change time, so it dates the placing even though the
/// archive's own file times are old.
fn placed_within(entry: &std::fs::DirEntry, secs: i64) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    entry
        .metadata()
        .is_ok_and(|m| now.saturating_sub(m.ctime()) < secs)
}

/// Older OpenCode installs cloned the whole repository here. It goes once no
/// pointer spelling names it.
fn drop_old_clone(fno_home: &Path, pointer: &Path) {
    let clone = fno_home.join("install").join("opencode-src");
    let named = [pointer.to_path_buf(), fno_home.join("plugin-root")]
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .any(|text| Path::new(text.trim()).starts_with(&clone));
    if !named {
        std::fs::remove_dir_all(&clone).ok();
    }
}

#[cfg(test)]
#[path = "plugin_tree_tests.rs"]
mod tests;
