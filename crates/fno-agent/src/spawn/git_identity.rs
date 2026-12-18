//! The operator's git identity, carried into a spawned worker's env.
//!
//! A worker whose `GIT_CONFIG_GLOBAL` points at `/dev/null` has no `user.*`,
//! so git builds `login@hostname` and the commit fails the PR author
//! allowlist. Env outranks every config file, so the four `GIT_AUTHOR_*` /
//! `GIT_COMMITTER_*` keys survive that isolation. The read runs with
//! `git -C <worker cwd>`: a repo-local `user.email` in the worker's checkout
//! is the identity git would have used, and the env must not override it.

use std::path::Path;
use std::process::Command;

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};

/// The identity as the four env keys. Empty unless both name and email resolve.
pub(crate) fn pairs_from(read: &dyn Fn(&str) -> Option<String>) -> Vec<(&'static str, String)> {
    let get = |key| read(key).filter(|v| !v.is_empty());
    let (Some(name), Some(email)) = (get("user.name"), get("user.email")) else {
        return Vec::new();
    };
    vec![
        ("GIT_AUTHOR_NAME", name.clone()),
        ("GIT_AUTHOR_EMAIL", email.clone()),
        ("GIT_COMMITTER_NAME", name),
        ("GIT_COMMITTER_EMAIL", email),
    ]
}

/// The operator's global identity, carried under its own keys so a worker
/// with no readable config still knows it. The `GIT_AUTHOR_*` pairs hold the
/// per-checkout answer, which would leak one repo's identity into another's
/// worker if a nested spawn read them back.
const MARK_NAME: &str = "FNO_GIT_USER_NAME";
const MARK_EMAIL: &str = "FNO_GIT_USER_EMAIL";
/// Set on every launch this module stamps, whether or not a global identity
/// exists, so a child can tell a stamped parent from an operator export.
const STAMPED: &str = "FNO_GIT_IDENTITY_STAMPED";

/// One `git config --get` answer: in `dir`'s checkout, or the global scope.
fn git_read(dir: Option<&Path>, key: &str) -> Option<String> {
    let mut cmd = Command::new("git");
    if let Some(dir) = dir {
        cmd.arg("-C").arg(dir);
    }
    cmd.arg("config");
    if dir.is_none() {
        cmd.arg("--global");
    }
    let out = cmd.args(["--get", key]).output_bounded(LOCAL_SECS).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|v| !v.is_empty())
}

fn marker(key: &str) -> &'static str {
    if key == "user.name" {
        MARK_NAME
    } else {
        MARK_EMAIL
    }
}

/// The identity git resolves inside `cwd` (checkout config first), plus the
/// global pair under its markers. A spawner with an unreadable global config
/// falls back to the markers it inherited, never to a stamped `GIT_AUTHOR_*`.
pub(crate) fn pairs_for(cwd: &Path) -> Vec<(&'static str, String)> {
    let global = |key: &str| {
        git_read(None, key).or_else(|| std::env::var(marker(key)).ok().filter(|v| !v.is_empty()))
    };
    let local = |key: &str| git_read(Some(cwd), key).or_else(|| global(key));
    let mut pairs = pairs_from(&local);
    if !pairs.is_empty() {
        pairs.push((STAMPED, "1".to_string()));
    }
    if let (false, Some(name), Some(email)) =
        (pairs.is_empty(), global("user.name"), global("user.email"))
    {
        pairs.push((MARK_NAME, name));
        pairs.push((MARK_EMAIL, email));
    }
    pairs
}

/// Stamp the identity onto a worker launch, read in the command's own working
/// directory (the process cwd when none is set). A key the launch already
/// carries stays, and so does an identity the operator exported: only a
/// worker stamped here (it carries the markers) is overridden per checkout.
pub(crate) fn stamp(command: &mut Command) {
    stamp_with(command, &|key| std::env::var(key).ok());
}

fn stamp_with(command: &mut Command, parent_env: &dyn Fn(&str) -> Option<String>) {
    let cwd = command
        .get_current_dir()
        .map_or_else(|| Path::new(".").to_path_buf(), Path::to_path_buf);
    let stamped_parent = parent_env(STAMPED).is_some();
    for (key, value) in pairs_for(&cwd) {
        let on_command = command
            .get_envs()
            .any(|(k, v)| k == std::ffi::OsStr::new(key) && v.is_some());
        let exported = !stamped_parent && parent_env(key).is_some_and(|v| !v.is_empty());
        if !on_command && !exported {
            command.env(key, value);
        }
    }
}

/// The same pairs as an owned overlay, for the pane `env(1)` wrapper.
pub(crate) fn overlay_for(cwd: &Path) -> Vec<(String, String)> {
    pairs_for(cwd)
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

#[cfg(test)]
#[path = "git_identity_tests.rs"]
mod tests;
