//! fno's own working files never dirty a user's tree. Target start and the
//! push door both record the two fno-owned patterns in the repo's
//! `.git/info/exclude`: `.fno/` (state, receipts, stamps) and
//! `.claude/worktrees/`. info/exclude is local to the clone, shared by every
//! linked worktree through the common git dir, and never committed, so the
//! user's `.gitignore` stays untouched and nothing leaks into their commits.
//! Exclude patterns never match tracked files, so a project that tracks
//! `.fno/config.toml` on purpose still refuses on a tracked change.

use std::path::Path;

use super::pr_push::run_labeled;

/// The two patterns fno's own files need. Order-stable so repeat writes
/// dedupe against themselves.
const FNO_PATTERNS: [&str; 2] = [".fno/", ".claude/worktrees/"];

/// Append fno's patterns to `<git-common-dir>/info/exclude`, skipping the
/// lines already present. Failures are reported, never fatal: a repo whose
/// exclude cannot be written behaves exactly as before this call.
pub(crate) fn ensure(git_bin: &str, cwd: &Path) {
    let common = match run_labeled(
        "fno-exclude",
        git_bin,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        cwd,
        super::pr_push::READ_TIMEOUT,
    ) {
        Ok((true, out, _)) => out.trim().to_string(),
        _ => return,
    };
    if common.is_empty() {
        return;
    }
    let file = Path::new(&common).join("info").join("exclude");
    let current = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            eprintln!("fno-exclude: could not read {}: {err}", file.display());
            return;
        }
    };
    let missing: Vec<&str> = FNO_PATTERNS
        .into_iter()
        .filter(|p| !current.lines().any(|line| line.trim() == *p))
        .collect();
    if missing.is_empty() {
        return;
    }
    if let Some(parent) = file.parent() {
        if let Err(err) = std::fs::create_dir_all(parent) {
            eprintln!("fno-exclude: could not create {}: {err}", parent.display());
            return;
        }
    }
    let mut text = current;
    if !text.ends_with('\n') && !text.is_empty() {
        text.push('\n');
    }
    for pattern in missing {
        text.push_str(pattern);
        text.push('\n');
    }
    if let Err(err) = std::fs::write(&file, text) {
        eprintln!("fno-exclude: could not write {}: {err}", file.display());
    }
}

#[cfg(test)]
#[path = "exclude_tests.rs"]
mod exclude_tests;
