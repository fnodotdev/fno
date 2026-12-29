//! Which plugin root an env-less reader may run: `plugin_root_candidates`,
//! probed by the whoami guide, the worktree door and the cli-hooks path.

use super::plugin_install::{claude_config_dir, registry_install_paths_in};
use std::path::{Path, PathBuf};

/// The plugin roots an env-less reader may rely on, in probe order: the
/// install pointer (folded spelling, then legacy), then the root Claude's
/// registry records for fno, then the newest codex cache copy. The fresh
/// install fault: the homepage install wires through `claude plugin install`
/// and writes no pointer, so the registry legs carry a first session. A
/// pointer leg drops when it names a linked worktree (a `.git` file at its
/// root) or a harness-cache folder no installed root still names, which is
/// what a plugin update leaves behind. Readers keep their own final probe,
/// so a wrong candidate costs a skipped leg, never an old script.
pub fn plugin_root_candidates(fno_home: &Path) -> Vec<PathBuf> {
    let claude_root = claude_installed_root();
    let codex_root = crate::runtime::codex_converge::newest_owned_cache_root();
    let installed: Vec<&Path> = [claude_root.as_deref(), codex_root.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let mut out: Vec<PathBuf> = Vec::new();
    for name in ["install/plugin-root", "plugin-root"] {
        let Ok(text) = std::fs::read_to_string(fno_home.join(name)) else {
            continue;
        };
        let root = PathBuf::from(text.trim());
        if root.as_os_str().is_empty() || pointer_is_stale(&root, &installed) {
            continue;
        }
        if !out.contains(&root) {
            out.push(root);
        }
    }
    for root in [claude_root, codex_root].into_iter().flatten() {
        if !out.contains(&root) {
            out.push(root);
        }
    }
    out
}

/// A linked worktree never counts as a pointer target, and a pointer into a
/// harness plugin cache counts only while it names the tree an installed
/// root still names.
fn pointer_is_stale(root: &Path, installed: &[&Path]) -> bool {
    if root.join(".git").is_file() {
        return true;
    }
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let caches = [
        claude_config_dir().join("plugins/cache"),
        crate::runtime::codex_converge::codex_cache_root(),
    ];
    if !caches
        .iter()
        .any(|cache| real(root).starts_with(real(cache)))
    {
        return false;
    }
    !installed.is_empty() && !installed.iter().any(|r| real(r) == real(root))
}

/// The first registry installPath that names a real plugin tree: the probe
/// setup's own production reader (claude_tree) applies, and the registry
/// file sits where the install door's resolution (claude_config_dir) puts
/// it, so a CLAUDE_CONFIG_DIR machine reads the same ledger its session
/// start writes.
pub(crate) fn claude_installed_root() -> Option<PathBuf> {
    registry_install_paths_in(&claude_config_dir().join("plugins/installed_plugins.json"))
        .into_iter()
        .find(|p| p.join(".claude-plugin/plugin.json").is_file())
}

#[cfg(test)]
#[path = "plugin_root_tests.rs"]
mod tests;
