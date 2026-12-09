//! Where a `done_probes` or `close_probes` list runs. A node closes after its PR merges, and a
//! merge lands on GitHub: the canonical checkout the node's `cwd` names stays
//! behind `origin/<default>` until someone fast-forwards it, and a worktree
//! worker's isolation refuses that fast-forward. A probe that reads files
//! there answers for the stale tree, so a merged node could not close.
//! When the canonical checkout is strictly behind, the probes run in a
//! throwaway detached worktree of `origin/<default>` instead. Every other
//! shape (not canonical, level, ahead, diverged, any git failure) runs where
//! the caller said.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bounded_cmd::output_with_timeout;
use crate::canonical_check::{is_canonical_checkout, probe};

const GIT_SECS: u64 = 30;

/// The directory a probe list runs in. Dropping it removes a temporary tree.
pub(crate) struct ProbeRoot {
    dir: PathBuf,
    temp_of: Option<PathBuf>,
}

impl ProbeRoot {
    pub(crate) fn path(&self) -> &Path {
        &self.dir
    }

    fn as_given(cwd: &Path) -> Self {
        ProbeRoot {
            dir: cwd.to_path_buf(),
            temp_of: None,
        }
    }
}

impl Drop for ProbeRoot {
    fn drop(&mut self) {
        let Some(canonical) = self.temp_of.take() else {
            return;
        };
        let mut rm = Command::new("git");
        rm.arg("-C")
            .arg(&canonical)
            .args(["worktree", "remove", "--force"])
            .arg(&self.dir);
        let removed = output_with_timeout(rm, GIT_SECS).is_some_and(|o| o.status.success());
        if !removed {
            remove_tree(&self.dir);
            let mut prune = Command::new("git");
            prune.arg("-C").arg(&canonical).args(["worktree", "prune"]);
            let _ = output_with_timeout(prune, GIT_SECS);
        }
    }
}

/// Best-effort removal of a temporary tree; a failure is named, never fatal.
fn remove_tree(dir: &Path) {
    if let Err(e) = std::fs::remove_dir_all(dir) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!("probe_root: could not remove {}: {e}", dir.display());
        }
    }
}

/// Resolve the root for one probe run started from `cwd`.
pub(crate) fn resolve(cwd: &Path) -> ProbeRoot {
    if !cwd.is_dir() || !is_canonical_checkout(cwd) {
        return ProbeRoot::as_given(cwd);
    }
    let state = probe(cwd, true);
    // The counts compare the default branch, so they speak for HEAD only
    // when HEAD is that branch; a feature branch checked out in place keeps
    // its own tree.
    let on_default = state.head_branch.as_deref() == Some(state.default.as_str());
    let strictly_behind =
        on_default && state.ahead == Some(0) && state.behind.is_some_and(|b| b > 0);
    if !strictly_behind {
        return ProbeRoot::as_given(cwd);
    }
    let dir = std::env::temp_dir().join(format!(
        "fno-probe-root-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let mut add = Command::new("git");
    add.arg("-C")
        .arg(cwd)
        .args(["worktree", "add", "--detach", "--quiet"])
        .arg(&dir)
        .arg(format!("origin/{}", state.default));
    match output_with_timeout(add, GIT_SECS) {
        Some(out) if out.status.success() => ProbeRoot {
            dir,
            temp_of: Some(cwd.to_path_buf()),
        },
        _ => {
            remove_tree(&dir);
            ProbeRoot::as_given(cwd)
        }
    }
}

#[cfg(test)]
#[path = "probe_root_tests.rs"]
mod tests;
