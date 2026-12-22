//! The stop hook's unpushed-commit gate.
//!
//! A worker whose push died with its turn believes the commit is on the PR,
//! and its lead believes the worker. This gate reads GitHub's side: when the
//! branch has a remote head that does not hold local HEAD, the turn may not
//! end, and the block names the commit and the one command that fixes it.
//! Every read that fails lets the stop through: a gate that cannot read the
//! remote must not wedge a session.

use std::path::Path;
use std::time::Duration;

const READ: Duration = Duration::from_secs(30);
/// The one network read, ls-remote. A slow GitHub must not hold a stop.
const REMOTE_READ: Duration = Duration::from_secs(5);
const PROTECTED: [&str; 5] = ["main", "master", "develop", "dev", "HEAD"];

fn git(cwd: &Path, args: &[&str]) -> Option<(bool, String)> {
    crate::pr_push::run_labeled("stop-unpushed", "git", args, cwd, READ)
        .ok()
        .map(|(ok, out, _)| (ok, out.trim().to_string()))
}

/// Some(reason) when local HEAD is a commit the branch's remote head lacks.
pub(super) fn gate(cwd: &Path, message: &str) -> Option<String> {
    // A help emission already says what blocks the push, and the distress
    // router owns that stop. A watching tag is the CI-wait rule: a fix is
    // committed and held back until the run in flight settles, so the commit
    // is meant to be local.
    if message.contains("<help") || message.contains("<watching") {
        return None;
    }
    let (ok, branch) = git(cwd, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if !ok || PROTECTED.contains(&branch.as_str()) {
        return None;
    }
    let (ok, head) = git(cwd, &["rev-parse", "HEAD"])?;
    if !ok || head.is_empty() {
        return None;
    }
    // The local tracking ref answers the common case with no network: a push
    // that landed left it at HEAD. Only a difference is worth asking GitHub.
    let tracking = format!("refs/remotes/origin/{branch}");
    if git(cwd, &["rev-parse", "--verify", "--quiet", &tracking])
        .is_some_and(|(ok, tip)| ok && tip == head)
    {
        return None;
    }
    let refname = format!("refs/heads/{branch}");
    let (ok, listing) = crate::pr_push::run_labeled(
        "stop-unpushed",
        "git",
        &["ls-remote", "origin", &refname],
        cwd,
        REMOTE_READ,
    )
    .ok()
    .map(|(ok, out, _)| (ok, out.trim().to_string()))?;
    let tip = listing.split_whitespace().next().unwrap_or("");
    // No remote branch: nothing was ever pushed, so no PR branch holds a lie.
    if !ok || tip.is_empty() || tip == head {
        return None;
    }
    // Exit 0: the remote already holds HEAD. Exit 1: it does not. Any other
    // exit (the tip object is not local) cannot be judged here.
    let held = crate::pr_push::run_labeled(
        "stop-unpushed",
        "git",
        &["merge-base", "--is-ancestor", &head, tip],
        cwd,
        READ,
    )
    .ok()?;
    if held.0 || !held.2.trim().is_empty() {
        return None;
    }
    let subject = git(cwd, &["log", "-1", "--format=%s", "HEAD"])
        .map(|(_, s)| s)
        .unwrap_or_default();
    let short: String = head.chars().take(10).collect();
    Some(format!(
        "commit {short} (\"{subject}\") is not on {branch} on GitHub: the remote head is {}. \
         Run `fno do pr push`, wait for it to print verdict=pushed, then end the turn. \
         If the push is refused, emit a <help> naming the refusal.",
        tip.chars().take(10).collect::<String>()
    ))
}

#[cfg(test)]
#[path = "unpushed_tests.rs"]
mod tests;
