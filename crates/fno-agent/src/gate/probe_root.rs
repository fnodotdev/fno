//! Where a `done_probes` or `close_probes` list runs. A node closes after its PR merges, and a
//! merge lands on GitHub: the canonical checkout the node's `cwd` names stays
//! behind `origin/<default>` until someone fast-forwards it, and a worktree
//! worker's isolation refuses that fast-forward. A probe that reads files
//! there answers for the stale tree, so a merged node could not close.
//! When the canonical checkout is strictly behind, the probes run in a
//! throwaway detached worktree of `origin/<default>` instead. Every other
//! shape (not canonical, level, ahead, diverged, any git failure) runs where
//! the caller said.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bounded_cmd::output_with_timeout;
use crate::canonical_check::{is_canonical_checkout, probe};

const GIT_SECS: u64 = 30;

/// A temporary checkout of `canonical`. Dropping it removes it.
struct Tree {
    dir: PathBuf,
    canonical: PathBuf,
}

thread_local! {
    /// The tree the next [`resolve`] may take over. The outer `None` is no
    /// open [`keep_tree`] scope.
    static KEPT: RefCell<Option<Option<Tree>>> = const { RefCell::new(None) };
}

/// While this lives, the probe lists of this thread take turns in one
/// temporary tree. Dropping it removes the tree.
pub(crate) struct KeepTree(());

pub(crate) fn keep_tree() -> KeepTree {
    KEPT.with(|kept| *kept.borrow_mut() = Some(None));
    KeepTree(())
}

impl Drop for KeepTree {
    fn drop(&mut self) {
        let tree = KEPT.with(|kept| kept.borrow_mut().take());
        drop(tree);
    }
}

/// The directory a probe list runs in. Dropping it removes a temporary tree,
/// or hands it on inside a [`keep_tree`] scope.
pub(crate) struct ProbeRoot {
    dir: PathBuf,
    tree: Option<Tree>,
}

impl ProbeRoot {
    pub(crate) fn path(&self) -> &Path {
        &self.dir
    }

    fn as_given(cwd: &Path) -> Self {
        ProbeRoot {
            dir: cwd.to_path_buf(),
            tree: None,
        }
    }

    fn in_tree(tree: Tree) -> Self {
        ProbeRoot {
            dir: tree.dir.clone(),
            tree: Some(tree),
        }
    }
}

impl Drop for ProbeRoot {
    fn drop(&mut self) {
        let Some(tree) = self.tree.take() else {
            return;
        };
        let replaced = KEPT.with(|kept| match kept.borrow_mut().as_mut() {
            Some(slot) => slot.replace(tree),
            None => Some(tree),
        });
        drop(replaced);
    }
}

impl Tree {
    /// Put the tree at `target` with nothing left of the last probe list.
    /// `--detach` moves no branch a probe checked out. The ceiling keeps git
    /// out of a repo around the temp dir if a probe removed the tree's `.git`.
    /// An inherited `GIT_DIR` would win over `-C` and move that repo's HEAD.
    fn reset_to(&self, target: &str) -> bool {
        let git = |args: &[&str]| {
            let mut cmd = Command::new("git");
            cmd.arg("-C").arg(&self.dir).args(args);
            cmd.env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_COMMON_DIR");
            output_with_timeout(cmd, GIT_SECS).is_some_and(|o| o.status.success())
        };
        git(&["checkout", "--quiet", "--force", "--detach", target]) && git(&["clean", "-ffdxq"])
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let mut rm = Command::new("git");
        rm.arg("-C")
            .arg(&self.canonical)
            .args(["worktree", "remove", "--force"])
            .arg(&self.dir);
        let removed = output_with_timeout(rm, GIT_SECS).is_some_and(|o| o.status.success());
        if !removed {
            remove_tree(&self.dir);
            let mut prune = Command::new("git");
            prune
                .arg("-C")
                .arg(&self.canonical)
                .args(["worktree", "prune"]);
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
    let target = format!("origin/{}", state.default);
    let kept = KEPT.with(|kept| kept.borrow_mut().as_mut().and_then(Option::take));
    if let Some(tree) = kept.filter(|tree| tree.canonical == cwd && tree.reset_to(&target)) {
        return ProbeRoot::in_tree(tree);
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
        .arg(&target);
    match output_with_timeout(add, GIT_SECS) {
        Some(out) if out.status.success() => ProbeRoot::in_tree(Tree {
            dir,
            canonical: cwd.to_path_buf(),
        }),
        _ => {
            remove_tree(&dir);
            ProbeRoot::as_given(cwd)
        }
    }
}

#[cfg(test)]
#[path = "probe_root_tests.rs"]
mod tests;
