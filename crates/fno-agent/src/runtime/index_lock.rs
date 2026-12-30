//! Conservative cleanup of abandoned canonical Git index locks.
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub(crate) const MIN_AGE: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holders {
    Free,
    Held,
    Unknown,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Removed,
    Kept(&'static str),
    Absent,
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    dev: u64,
    ino: u64,
    len: u64,
    modified: SystemTime,
    changed: (i64, i64),
}

fn snapshot(path: &Path) -> Option<Snapshot> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    Some(Snapshot {
        dev: meta.dev(),
        ino: meta.ino(),
        len: meta.len(),
        modified: meta.modified().ok()?,
        changed: (meta.ctime(), meta.ctime_nsec()),
    })
}

fn eligible(s: &Snapshot) -> bool {
    s.len == 0 && s.modified.elapsed().is_ok_and(|age| age >= MIN_AGE)
}

pub fn canonical_root(repo: &Path) -> Option<PathBuf> {
    if let Some(root) = crate::paths::canonical_repo_root(repo) {
        return Some(root);
    }
    let lock = lock_path(repo)?;
    // A separate git directory has no commondir marker. Linked worktrees
    // must resolve through their canonical root, never through this fallback.
    if lock.parent()?.join("commondir").try_exists().ok()? {
        return None;
    }
    crate::paths::worktree_toplevel(repo)
}

pub fn lock_path(repo: &Path) -> Option<PathBuf> {
    let out = crate::loopcheck::bounded_read_unadmitted(
        "git".as_ref(),
        &["rev-parse", "--absolute-git-dir"],
        repo,
        "index-lock",
        Duration::from_secs(2),
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let dir = String::from_utf8(out.stdout).ok()?;
    let dir = dir.trim();
    if dir.is_empty() {
        return None;
    }
    Some(PathBuf::from(dir).join("index.lock"))
}

fn holders(lock: &Path) -> Holders {
    let Some(parent) = lock.parent() else {
        return Holders::Unknown;
    };
    let Some(path) = lock.to_str() else {
        return Holders::Unknown;
    };
    let Ok(out) = crate::loopcheck::bounded_read_unadmitted(
        "lsof".as_ref(),
        &["-w", "-nP", "-F", "p", "--", path],
        parent,
        "index-lock",
        Duration::from_secs(2),
    ) else {
        return Holders::Unknown;
    };
    // lsof's no-match exit is 1. Any diagnostic leaves ownership unknown.
    if out.status.code() == Some(1) && out.stdout.is_empty() && out.stderr_tail.is_empty() {
        Holders::Free
    } else if out.status.success() && !out.stdout.is_empty() {
        Holders::Held
    } else {
        Holders::Unknown
    }
}

pub(crate) fn stale_lock(repo: &Path) -> Option<PathBuf> {
    let lock = lock_path(repo)?;
    (eligible(&snapshot(&lock)?) && holders(&lock) == Holders::Free).then_some(lock)
}

fn cleanup(lock: &Path, probe: &dyn Fn() -> Holders) -> Outcome {
    let Some(before) = snapshot(lock) else {
        return Outcome::Absent;
    };
    if !eligible(&before) {
        return Outcome::Kept("young-or-nonempty");
    }
    for _ in 0..2 {
        match probe() {
            Holders::Held => return Outcome::Kept("held"),
            Holders::Unknown => return Outcome::Kept("ownership-unknown"),
            Holders::Free => {}
        }
    }
    // Recheck identity and eligibility after the final process read, immediately
    // before unlinking. A replaced or modified file belongs to another writer.
    let Some(after) = snapshot(lock) else {
        return Outcome::Kept("changed");
    };
    if before != after || !eligible(&after) {
        return Outcome::Kept("changed");
    }
    match std::fs::remove_file(lock) {
        Ok(()) => Outcome::Removed,
        Err(_) => Outcome::Kept("remove-failed"),
    }
}

pub(crate) fn sweep(
    home: &crate::paths::AgentsHome,
    emitter: &crate::events::EventEmitter,
    now: i64,
    roots: &[String],
) {
    let stamp = home.root().join("index-lock-sweep.stamp");
    let last = std::fs::read_to_string(&stamp)
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
    if now.saturating_sub(last) < MIN_AGE.as_secs() as i64 {
        return;
    }
    for root in roots {
        let Some(lock) = lock_path(Path::new(root)) else {
            continue;
        };
        let outcome = cleanup(&lock, &|| holders(&lock));
        let reason = match outcome {
            Outcome::Removed => "removed",
            Outcome::Kept("young-or-nonempty") | Outcome::Absent => continue,
            Outcome::Kept(reason) => reason,
        };
        if let Err(error) = emitter.emit(
            "index_lock_sweep",
            &serde_json::json!({"repo": root, "path": lock, "outcome": reason}),
        ) {
            eprintln!("index lock sweep event: {error}");
        }
    }
    if let Err(error) = std::fs::write(stamp, now.to_string()) {
        eprintln!("index lock sweep stamp: {error}");
    }
}

#[cfg(test)]
#[path = "index_lock_tests.rs"]
mod tests;
