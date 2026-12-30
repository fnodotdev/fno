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

use std::fmt;
use std::path::Path;

use super::pr_push::{run_labeled, READ_TIMEOUT};

/// Why the remote's default branch is unknowable. Each variant prints the
/// one line the push and create print before refusing; the caller prefixes
/// its own command tag.
#[derive(Debug)]
pub(crate) enum BaseAskError {
    /// git itself failed: git's first stderr line.
    Git(String),
    /// The remote answered the symref ask with nothing: an empty remote.
    Empty,
    /// The advertised name fails `git check-ref-format`.
    Invalid(String),
    /// The base ref could not be fetched: the name, then git's first
    /// stderr line.
    Fetch(String, String),
}

impl fmt::Display for BaseAskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Git(line) => write!(f, "could not ask origin for its default branch: {line}"),
            Self::Empty => write!(
                f,
                "origin advertises no default branch (an empty remote has no base to diff against)"
            ),
            Self::Invalid(name) => {
                write!(f, "origin's default branch name is not a valid ref: {name}")
            }
            Self::Fetch(name, line) => write!(
                f,
                "could not fetch origin's default branch '{name}': {line}"
            ),
        }
    }
}

/// The remote's default branch name, with `origin/<name>` fetched so the
/// caller's diff ranges read it locally. One refusal line per failure.
pub(crate) fn resolve(git_bin: &str, cwd: &Path) -> Result<String, BaseAskError> {
    let (ok, out, err) = run_labeled(
        "pr-base-branch",
        git_bin,
        &["ls-remote", "--symref", "origin", "HEAD"],
        cwd,
        READ_TIMEOUT,
    )
    .map_err(BaseAskError::Git)?;
    if !ok {
        let first = err.lines().next().unwrap_or("git ls-remote failed");
        return Err(BaseAskError::Git(first.trim().to_string()));
    }
    let name = out
        .lines()
        .find_map(|line| {
            line.strip_prefix("ref: refs/heads/")
                .and_then(|rest| rest.strip_suffix("\tHEAD"))
        })
        .ok_or(BaseAskError::Empty)?
        .to_string();
    let refs = format!("refs/heads/{name}");
    let (ok, _, _) = run_labeled(
        "pr-base-branch",
        git_bin,
        &["check-ref-format", refs.as_str()],
        cwd,
        READ_TIMEOUT,
    )
    // A spawn failure is git being broken, not a bad name: Git carries the
    // diagnostic; only the `!ok` arm below names the ref invalid.
    .map_err(BaseAskError::Git)?;
    if !ok {
        return Err(BaseAskError::Invalid(name));
    }
    let refspec = format!("+refs/heads/{name}:refs/remotes/origin/{name}");
    let (ok, _, err) = run_labeled(
        "pr-base-branch",
        git_bin,
        &["fetch", "--no-tags", "origin", refspec.as_str()],
        cwd,
        READ_TIMEOUT,
    )
    .map_err(|e| BaseAskError::Fetch(name.clone(), e))?;
    if !ok {
        let first = err.lines().next().unwrap_or("git fetch failed");
        return Err(BaseAskError::Fetch(name, first.trim().to_string()));
    }
    Ok(name)
}
