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

/// The identity git resolves inside `cwd`, or the spawner's own exported pair
/// when it is itself a carried worker with no readable config.
pub(crate) fn pairs_for(cwd: &Path) -> Vec<(&'static str, String)> {
    pairs_from(&|key| {
        let out = Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(["config", "--get", key])
            .output_bounded(LOCAL_SECS)
            .ok()?;
        let read = out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .filter(|v| !v.is_empty());
        read.or_else(|| {
            let env_key = match key {
                "user.name" => "GIT_AUTHOR_NAME",
                _ => "GIT_AUTHOR_EMAIL",
            };
            std::env::var(env_key).ok()
        })
    })
}

/// Stamp the identity onto a worker launch, read in the command's own working
/// directory (the process cwd when none is set).
pub(crate) fn stamp(command: &mut Command) {
    let cwd = command
        .get_current_dir()
        .map_or_else(|| Path::new(".").to_path_buf(), Path::to_path_buf);
    for (key, value) in pairs_for(&cwd) {
        command.env(key, value);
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
