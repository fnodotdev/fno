//! One sweep per skill on the machine. The corpus a sweep folds is the
//! machine's ledger and graph, so two sweeps of one skill score the same rows
//! twice. Every eval sandbox is its own repo, which defeated the per-repo
//! claim in the SessionStart hook: six blueprint sweeps were measured live at
//! once, each holding most of a core.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

pub(super) enum SweepLock {
    /// The lock is held until this file drops.
    Held(File),
    /// Another sweep of this skill holds it.
    Busy(PathBuf),
}

pub(super) fn lock_path(dir: &Path, skill: &str) -> PathBuf {
    dir.join(format!("observer-sweep-{skill}.lock"))
}

/// Never waits: a second sweep refuses rather than queueing behind the first.
pub(super) fn try_take(dir: &Path, skill: &str) -> std::io::Result<SweepLock> {
    std::fs::create_dir_all(dir)?;
    let path = lock_path(dir, skill);
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => Ok(SweepLock::Held(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(SweepLock::Busy(path)),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(test)]
#[path = "sweep_lock_tests.rs"]
mod tests;
