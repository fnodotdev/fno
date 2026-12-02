//! `fno-agent state plans-dirs [cwd]` - every REGISTERED project's plans dir,
//! one per line, for the plan-location guard. A session anchored outside a
//! project (a lead in `~/.fno`, a subagent in an unrelated checkout) still
//! writes that project's plans, so the guard must judge a target against the
//! plans dirs of every project in `work.workspaces`, not only the one its own
//! cwd resolves to.
//!
//! Rust-owned like `escalations`: nothing in Python reads this list, so there
//! is no Python accessor to mirror. The per-project resolution is the
//! `plans_path` chain (the ported `plansDirectory -> plans_dir` owner), run
//! in-process per project root - the shell-out to `fno do plan path` this
//! module once paid per project is gone, and the probe slug never touches
//! disk. A probe may migrate a legacy `<root>/.fno/plans` onto the project's
//! space; that is the chain's own designed behavior, and the session-cwd
//! probe the guard already runs does the same thing today.
//!
//! The set is cached in the cache class as `plans-dirs-v1.txt`, keyed on a
//! blake3 stamp over the project list and every config file the chain reads.
//! A stamp miss recomputes; a cache read failure just recomputes. Callers
//! (the shell helper) treat empty output identically: fewer accepted dirs,
//! never a wrong one.

use std::path::{Path, PathBuf};

use crate::agents_config::state_dir;
use crate::territory::workspace_paths;

/// Per-project files the `plansDirectory -> plans_dir` chain reads. A change
/// to any of them must invalidate the cached set.
const PROBE_CONFIG_FILES: &[&str] = &[
    ".claude/settings.local.json",
    ".claude/settings.json",
    ".fno/config.toml",
    ".fno/settings.yaml",
];

const GLOBAL_CONFIG_FILES: &[&str] = &[".fno/config.toml", ".fno/settings.yaml"];

pub fn run(args: &[String]) -> i32 {
    let process_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // The caller anchors resolution at the SESSION cwd it resolved from its
    // payload, not wherever the hook process happens to run: a local
    // `.fno/config.toml` with a `[work]` table must win for that session,
    // exactly as it does for every other config read.
    let anchor = match args.first() {
        // An explicit anchor wins even when its directory is gone: the guard
        // passes a session cwd whose checkout may already be reaped, and a
        // silent process-cwd fallback reads the wrong session's [work] table.
        Some(p) => PathBuf::from(p),
        None => process_cwd,
    };
    for dir in plans_dirs(&anchor) {
        println!("{}", dir.display());
    }
    0
}

/// The accepted plans dirs for `anchor`: one per distinct registered project
/// root, sorted, deduplicated. Probe failures contribute nothing.
pub(crate) fn plans_dirs(anchor: &Path) -> Vec<PathBuf> {
    let roots = project_roots(anchor);
    if roots.is_empty() {
        return Vec::new();
    }
    let stamp = config_stamp(&roots);
    let cache = cache_path(anchor);
    if let Some(cached) = read_cache(&cache, &stamp) {
        return cached;
    }
    let dirs = probe_all(&roots);
    write_cache(&cache, &stamp, &dirs);
    dirs
}

fn project_roots(anchor: &Path) -> Vec<PathBuf> {
    let mut out: Vec<String> = workspace_paths(anchor)
        .into_values()
        .map(normalize_root)
        .collect();
    out.sort();
    out.dedup();
    out.into_iter().map(PathBuf::from).collect()
}

/// `~`-expansion for roots that `workspace_paths::normalize_path` left
/// tilde-led (no HOME at read time, or a bare `~`).
fn normalize_root(raw: String) -> String {
    if raw == "~" || raw.starts_with("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            let rest = raw.strip_prefix('~').unwrap().trim_start_matches('/');
            let joined = if rest.is_empty() {
                home.to_string_lossy().into_owned()
            } else {
                format!("{}/{}", home.to_string_lossy(), rest)
            };
            return joined;
        }
    }
    raw
}

fn probe_all(roots: &[PathBuf]) -> Vec<PathBuf> {
    let handles: Vec<_> = roots
        .iter()
        .map(|root| {
            let root = root.clone();
            std::thread::spawn(move || probe(&root))
        })
        .collect();
    let mut out = Vec::new();
    for handle in handles {
        if let Ok(Some(dir)) = handle.join() {
            out.push(dir);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// One anchored probe: the plans dir the chain names for `root`.
fn probe(root: &Path) -> Option<PathBuf> {
    let dir = crate::plans_path::plans_content_dir(root)?;
    // Same shape the old command probe enforced: absolute, never the root.
    if !dir.is_absolute() || dir.parent().is_none() {
        return None;
    }
    Some(dir)
}

/// blake3 over the project list plus every config file the chain reads
/// (per-project and global). Covers the chain's real inputs; anything it
/// misses only costs a recompute, never a stale accept.
fn config_stamp(roots: &[PathBuf]) -> String {
    let mut hasher = blake3::Hasher::new();
    let mut feed = |s: &str| {
        hasher.update(s.as_bytes());
    };
    for root in roots {
        feed(root.to_string_lossy().as_ref());
        feed("\n");
    }
    for root in roots {
        for rel in PROBE_CONFIG_FILES {
            feed(&file_stamp(&root.join(rel)));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        for rel in GLOBAL_CONFIG_FILES {
            feed(&file_stamp(&PathBuf::from(&home).join(rel)));
        }
    }
    if let Some(explicit) = std::env::var_os("FNO_CONFIG") {
        feed(&file_stamp(&PathBuf::from(&explicit)));
    }
    hasher.finalize().to_hex().to_string()
}

fn file_stamp(path: &Path) -> String {
    let meta = std::fs::metadata(path);
    let mtime = meta
        .as_ref()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .map(|n| n.to_string())
        .unwrap_or_else(|| "-".to_string());
    let len = meta
        .as_ref()
        .ok()
        .map(|m| m.len().to_string())
        .unwrap_or_else(|| "-".to_string());
    format!("{}\t{}\t{}\n", path.display(), mtime, len)
}

pub(crate) fn cache_path(anchor: &Path) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FNO_PLANS_DIRS_CACHE_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir).join("plans-dirs-v1.txt"));
        }
    }
    // The PreToolUse write guards wait on this, so it takes the fast home:
    // no config read beyond the state root's own.
    let cache = crate::state_layout_home::cache_dir_fast(&state_dir(anchor)?);
    Some(cache.join("plans-dirs-v1.txt"))
}

fn read_cache(path: &Option<PathBuf>, stamp: &str) -> Option<Vec<PathBuf>> {
    let path = path.as_ref()?;
    // The legacy fallback is skipped on this hook path: a miss recomputes
    // once, and resolving the twin would read config.
    let content = std::fs::read_to_string(path).ok()?;
    let mut lines = content.lines();
    if lines.next()? != stamp {
        return None;
    }
    let dirs: Vec<PathBuf> = lines
        .filter_map(|l| {
            let p = PathBuf::from(l);
            // Same shape the probe enforces: absolute, never the root.
            (l.starts_with('/') && p.parent().is_some()).then_some(p)
        })
        .collect();
    Some(dirs)
}

fn write_cache(path: &Option<PathBuf>, stamp: &str, dirs: &[PathBuf]) {
    let Some(path) = path.as_ref() else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let mut body = format!("{stamp}\n");
    for dir in dirs {
        body.push_str(&dir.to_string_lossy());
        body.push('\n');
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, body).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}
#[cfg(test)]
#[path = "plans_dirs_tests.rs"]
mod tests;
