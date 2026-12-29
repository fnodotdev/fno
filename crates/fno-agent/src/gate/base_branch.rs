//! One answer for "which branch is the remote's default": the base `pr push`
//! diffs against and `pr create` opens against. The remote is asked directly
//! with `git ls-remote --symref origin HEAD`, never a local
//! `refs/remotes/origin/HEAD`: `git init` plus `gh repo create --push`
//! leaves that ref unset on some git versions, and a clone can point it at a
//! topic branch (the stale-origin/HEAD bug family). This mirrors the no-PR
//! branch of review read's `remote_base()` (crates/fno/src/backlog/
//! review_read.rs) with one difference: no fallback answer. An unknown base
//! refuses with one line; guessing "main" is what put a master-default user
//! here. There is no gh read, so the answer costs no API quota.

use std::path::Path;

use super::pr_push::{run_labeled, READ_TIMEOUT};

/// The remote's default branch name, with `origin/<name>` materialized
/// locally for the caller's diff ranges. One refusal line per failure; the
/// caller prefixes its own command tag.
pub(crate) fn resolve(git_bin: &str, cwd: &Path) -> Result<String, String> {
    let ask = "could not ask origin for its default branch";
    let (ok, out, err) = run_labeled(
        "pr-base-branch",
        git_bin,
        &["ls-remote", "--symref", "origin", "HEAD"],
        cwd,
        READ_TIMEOUT,
    )
    .map_err(|e| format!("{ask}: {e}"))?;
    if !ok {
        let first = err.lines().next().unwrap_or("git ls-remote failed");
        return Err(format!("{ask}: {}", first.trim()));
    }
    let name = out
        .lines()
        .find_map(|line| {
            line.strip_prefix("ref: refs/heads/")
                .and_then(|rest| rest.strip_suffix("\tHEAD"))
        })
        .ok_or_else(|| {
            "origin advertises no default branch (an empty remote has no base to diff against)"
                .to_string()
        })?
        .to_string();
    let refs = format!("refs/heads/{name}");
    let (ok, _, _) = run_labeled(
        "pr-base-branch",
        git_bin,
        &["check-ref-format", refs.as_str()],
        cwd,
        READ_TIMEOUT,
    )
    .map_err(|e| format!("origin's default branch name is not a valid ref: {e}"))?;
    if !ok {
        return Err(format!(
            "origin's default branch name is not a valid ref: {name}"
        ));
    }
    let refspec = format!("+refs/heads/{name}:refs/remotes/origin/{name}");
    let (ok, _, err) = run_labeled(
        "pr-base-branch",
        git_bin,
        &["fetch", "--no-tags", "origin", refspec.as_str()],
        cwd,
        READ_TIMEOUT,
    )
    .map_err(|e| format!("could not fetch origin's default branch '{name}': {e}"))?;
    if !ok {
        let first = err.lines().next().unwrap_or("git fetch failed");
        return Err(format!(
            "could not fetch origin's default branch '{name}': {}",
            first.trim()
        ));
    }
    Ok(name)
}
