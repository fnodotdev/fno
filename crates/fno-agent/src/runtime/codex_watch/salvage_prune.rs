//! Prunes quiet-recovery salvage refs (`refs/heads/recovery/<session>-<epoch>`)
//! whose stray changes already sit on the base branch. A ref that holds any
//! path whose content differs from the base is kept: its commit is the only
//! copy of that work.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use std::path::Path;
use std::process::Command;

/// A salvage ref younger than this may belong to a salvage still in flight.
const GRACE_SECS: i64 = 3600;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Pruned {
    pub(super) refname: String,
    pub(super) sha: String,
}

/// Runs git in `repo`; `Ok` carries the exit code and stdout.
fn git(repo: &Path, args: &[&str]) -> Result<(i32, String), String> {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output_bounded(LOCAL_SECS)
        .map_err(|e| e.to_string())?;
    Ok((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    ))
}

/// The epoch the salvage stamped into the ref name. `None` for any other shape.
fn salvage_epoch(refname: &str) -> Option<i64> {
    refname
        .strip_prefix("refs/heads/recovery/")?
        .rsplit_once('-')
        .and_then(|(_, epoch)| epoch.parse().ok())
}

/// True when every path the salvage commit changed already matches `base`.
/// Any doubt (a root commit, a git error, a missing base) keeps the ref.
fn stray_on_base(repo: &Path, base: &str, sha: &str) -> bool {
    let parent = format!("{sha}^");
    let Ok((0, names)) = git(
        repo,
        &[
            "--literal-pathspecs",
            "diff",
            "--no-renames",
            "-z",
            "--name-only",
            &parent,
            sha,
        ],
    ) else {
        return false;
    };
    let paths: Vec<&str> = names.split('\0').filter(|p| !p.is_empty()).collect();
    if paths.is_empty() {
        return true;
    }
    let mut args = vec!["--literal-pathspecs", "diff", "--quiet", base, sha, "--"];
    args.extend(paths);
    matches!(git(repo, &args), Ok((0, _)))
}

/// Deletes each salvage ref that is past the grace window and whose stray
/// content is already on `base`. The delete pins the SHA it read, so a ref
/// moved since the listing survives.
pub(super) fn prune(repo: &Path, base: &str, now: i64) -> Result<Vec<Pruned>, String> {
    let (code, listing) = git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads/recovery/",
        ],
    )?;
    if code != 0 {
        return Err(format!("for-each-ref exited {code}"));
    }
    let mut pruned = Vec::new();
    for line in listing.lines() {
        let Some((refname, sha)) = line.split_once(' ') else {
            continue;
        };
        let Some(epoch) = salvage_epoch(refname) else {
            continue;
        };
        if now - epoch < GRACE_SECS || !stray_on_base(repo, base, sha) {
            continue;
        }
        let (code, _) = git(repo, &["update-ref", "-d", refname, sha])?;
        if code == 0 {
            pruned.push(Pruned {
                refname: refname.to_string(),
                sha: sha.to_string(),
            });
        }
    }
    Ok(pruned)
}

#[cfg(test)]
#[path = "salvage_prune_tests.rs"]
mod tests;
