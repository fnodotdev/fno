//! Orphaned Claude Code atomic-write temp files: `.claude.json.tmp.<pid>.<hex>`
//! dropped at the top level of each Claude config dir. Claude Code writes its
//! config through a temp file it renames into place, so a claude process
//! killed mid-write leaves the temp behind (46 files, 2.2 MB, measured
//! 2026-09-27). The reclaim lane removes one only when BOTH guards hold: the
//! file is older than [`TMP_MIN_AGE`] and the pid in its name is dead. A live
//! pid may be mid-rename; a fresh file may still be writing; a name without a
//! pid is never ours to judge.

use crate::pid::Pid;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// How old a temp file must be before a dead pid reads as abandoned and not
/// as a write still settling.
pub const TMP_MIN_AGE: Duration = Duration::from_secs(3600);

fn file_name_prefix() -> &'static str {
    ".claude.json.tmp."
}

/// The pid encoded in `.claude.json.tmp.<pid>.<hex>`; `None` for any other
/// name shape, which the sweep then never touches.
pub fn tmp_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(file_name_prefix())?;
    rest.split('.').next()?.parse::<u32>().ok()
}

/// A pid the kernel has never heard of is dead; EPERM means it exists and is
/// someone else's, which is as alive as it gets for this purpose.
pub fn pid_alive(pid: u32) -> bool {
    Pid::new(pid).is_some_and(|p| p.exists())
}

/// The Claude config dirs this machine knows: the ambient root
/// (`CLAUDE_CONFIG_DIR`, else `~/.claude`) plus every isolated account root
/// the roster mirrors from the accounts config, deduplicated.
pub fn claude_config_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(cfg) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(cfg));
    } else if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".claude"));
    }
    dirs.extend(
        crate::claude_roster::isolated_account_dirs()
            .into_iter()
            .map(|(_, dir)| dir),
    );
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| seen.insert(std::fs::canonicalize(d).unwrap_or_else(|_| d.clone())));
    dirs
}

#[derive(Debug)]
pub struct TmpRow {
    pub path: PathBuf,
    pub pid: Option<u32>,
    pub bytes: u64,
    pub reaped: bool,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct TmpReport {
    pub rows: Vec<TmpRow>,
    pub reaped: Vec<PathBuf>,
    pub bytes_reaped: u64,
    pub kept: usize,
}

impl TmpReport {
    pub fn note(&self, apply: bool) -> String {
        let command = if apply { "removed" } else { "would remove" };
        format!(
            "{command} {} orphaned .claude.json.tmp file(s), kept {} (live pid, fresh, or unparsable)",
            self.reaped.len(),
            self.kept
        )
    }
}

/// One pass over every config dir. Dry run by default: `apply=false` reports
/// what `apply=true` would remove and removes nothing.
pub fn sweep(apply: bool, now: SystemTime) -> TmpReport {
    sweep_with_min_age(apply, now, TMP_MIN_AGE)
}

/// The sweep with the age floor injected, so tests can exercise both sides of
/// the guard without backdating mtimes.
pub fn sweep_with_min_age(apply: bool, now: SystemTime, min_age: Duration) -> TmpReport {
    let mut rep = TmpReport::default();
    for dir in claude_config_dirs() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with(file_name_prefix()) {
                continue;
            }
            let path = dir.join(&*name);
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(m) if m.is_file() => m,
                _ => continue,
            };
            let pid = tmp_pid(&name);
            let age = now
                .duration_since(meta.modified().unwrap_or(now))
                .unwrap_or(Duration::ZERO);
            let mut removed = false;
            let reason = if pid.is_none() {
                "kept: no pid in name".to_string()
            } else if pid_alive(pid.unwrap()) {
                "kept: pid alive".to_string()
            } else if age < min_age {
                format!(
                    "kept: age {}s is under the {}s floor",
                    age.as_secs(),
                    min_age.as_secs()
                )
            } else if !apply {
                // Eligible but reported only: the dry run names the file in
                // `reaped` so the lane prints what --apply would remove.
                "dry-run: pass --apply to remove".to_string()
            } else {
                match std::fs::remove_file(&path) {
                    Ok(()) => {
                        removed = true;
                        "removed".to_string()
                    }
                    Err(e) => format!("kept: remove failed: {e}"),
                }
            };
            let bytes = meta.len();
            if removed || reason.starts_with("dry-run") {
                rep.reaped.push(path.clone());
                rep.bytes_reaped += bytes;
            } else {
                rep.kept += 1;
            }
            rep.rows.push(TmpRow {
                path,
                pid,
                bytes,
                reaped: removed,
                reason,
            });
        }
    }
    rep
}

#[cfg(test)]
#[path = "claude_config_tmp_tests.rs"]
mod tests;
