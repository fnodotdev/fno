//! Resolve a PR head branch to its checked-out worktree.
//!
//! The caller's directory identifies the repository for `git worktree list`;
//! only an exact branch match selects the returned path. A missing listing or
//! branch is a refusal, never a fallback to the caller's cwd.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use serde_json::{json, Value};
use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

fn parse_worktrees(stdout: &str) -> Vec<(PathBuf, Option<String>)> {
    let mut entries = Vec::new();
    let mut path = None;
    let mut branch = None;
    for line in stdout.lines() {
        if let Some(value) = line.strip_prefix("worktree ") {
            if let Some(previous) = path.take() {
                entries.push((previous, branch.take()));
            }
            path = Some(PathBuf::from(value));
        } else if let Some(value) = line.strip_prefix("branch refs/heads/") {
            branch = Some(value.to_string());
        } else if line.is_empty() {
            if let Some(previous) = path.take() {
                entries.push((previous, branch.take()));
            }
        }
    }
    if let Some(previous) = path {
        entries.push((previous, branch));
    }
    entries
}

/// The checkout on `branch` as git's own files name it: `Some(None)` when no
/// checkout is on it, None when the files are not the plain layout and git
/// has to answer.
pub(crate) fn resolve_from_files(cwd: &Path, branch: &str) -> Option<Option<PathBuf>> {
    let (root, common) = plain_layout(cwd)?;
    let want = format!("ref: refs/heads/{branch}");
    let on_branch = |dir: &Path| {
        let head = std::fs::read_to_string(dir.join("HEAD")).ok()?;
        Some(head.trim_end() == want)
    };
    if on_branch(&common)? {
        return Some(Some(root));
    }
    for admin in linked_admin_dirs(&common)? {
        if !on_branch(&admin)? {
            continue;
        }
        let path = checkout_of(&admin)?;
        if path.is_dir() {
            return Some(Some(path));
        }
    }
    Some(None)
}

/// Every checkout of the repo that exists on disk, the main one first. None
/// when git has to answer, as in [`resolve_from_files`].
pub(crate) fn paths_from_files(cwd: &Path) -> Option<Vec<PathBuf>> {
    let (root, common) = plain_layout(cwd)?;
    let mut paths = vec![root];
    for admin in linked_admin_dirs(&common)? {
        paths.push(checkout_of(&admin)?);
    }
    paths.retain(|path| path.is_dir());
    Some(paths)
}

/// The commit that the full ref `name` holds now, from its own file or its
/// packed line. None when git has to answer: no such ref, or a symbolic one.
pub(crate) fn ref_from_files(cwd: &Path, name: &str) -> Option<String> {
    let (_, common) = plain_layout(cwd)?;
    // Git writes the packed line before it removes the ref's file, so this
    // order never misses a ref that is packed between the two reads.
    let oid = match std::fs::read_to_string(common.join(name)) {
        Ok(text) => text.trim_end().to_string(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            std::fs::read_to_string(common.join("packed-refs"))
                .ok()?
                .lines()
                .filter_map(|line| line.split_once(' '))
                .find(|(_, packed)| *packed == name)
                .map(|(oid, _)| oid.to_string())?
        }
        Err(_) => return None,
    };
    is_full_oid(&oid).then_some(oid)
}

pub(crate) fn is_full_oid(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The main checkout and its `.git` folder, when that folder holds the refs
/// as plain files.
fn plain_layout(cwd: &Path) -> Option<(PathBuf, PathBuf)> {
    let root = crate::paths::canonical_repo_root(cwd)?;
    let common = root.join(".git");
    (common.join("HEAD").is_file() && !common.join("reftable").exists()).then_some((root, common))
}

fn linked_admin_dirs(common: &Path) -> Option<Vec<PathBuf>> {
    match std::fs::read_dir(common.join("worktrees")) {
        Ok(entries) => entries
            .map(|entry| entry.ok().map(|entry| entry.path()))
            .collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Some(Vec::new()),
        Err(_) => None,
    }
}

fn checkout_of(admin: &Path) -> Option<PathBuf> {
    let dot_git = std::fs::read_to_string(admin.join("gitdir")).ok()?;
    let dot_git = Path::new(dot_git.trim_end());
    dot_git
        .is_absolute()
        .then(|| dot_git.parent().map(Path::to_path_buf))?
}

pub fn resolve(cwd: &Path, branch: &str) -> Result<PathBuf, String> {
    if branch.trim().is_empty() {
        return Err("PR head branch is empty".to_string());
    }
    if let Some(found) = resolve_from_files(cwd, branch) {
        return found.ok_or_else(|| format!("no local worktree on PR branch {branch}"));
    }
    let output = fno_proto::git::git_in(cwd)
        .args(["worktree", "list", "--porcelain"])
        .output_bounded(LOCAL_SECS)
        .map_err(|err| format!("git worktree list could not run: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "git worktree list failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let listing = String::from_utf8_lossy(&output.stdout);
    parse_worktrees(&listing)
        .into_iter()
        .find_map(|(path, found)| {
            (found.as_deref() == Some(branch) && path.is_dir()).then_some(path)
        })
        .ok_or_else(|| format!("no local worktree on PR branch {branch}"))
}

/// The REST query for one PR number: pinned to the session node's repo row
/// when one names the number (a docs twin reads its own repo, never the
/// ambient same-number PR), else the ambient placeholder the gh read
/// resolves at cwd. The pin rides the slug validator: the row url is stored
/// data, and a slug outside the owner/repo vocabulary falls back to the
/// ambient read rather than reaching the API path.
fn pulls_query(pinned: Option<&str>, pr: &str) -> String {
    match pinned {
        Some(slug) if crate::backlog::pr_link::is_repo_slug(slug) => {
            format!("repos/{slug}/pulls/{pr}")
        }
        _ => format!("repos/{{owner}}/{{repo}}/pulls/{pr}"),
    }
}

pub(crate) fn resolve_pr_with_timeout(
    cwd: &Path,
    pr: &str,
    gh_bin: &str,
    timeout: Duration,
) -> Result<PathBuf, String> {
    if pr
        .parse::<u64>()
        .ok()
        .filter(|number| *number > 0)
        .is_none()
    {
        return Err(format!("invalid PR number: {pr}"));
    }
    let pinned = crate::loopcheck::pr_read::session_node_pr_repo(cwd, pr.parse().unwrap_or(0));
    let query = pulls_query(pinned.as_deref(), pr);
    let args = ["api", query.as_str()];
    let (ok, body, err) = match crate::gate::pr_push::curl_read(gh_bin, &args, cwd, timeout) {
        Some(answer) => answer,
        None => {
            let out = crate::loopcheck::bounded_read(
                OsStr::new(gh_bin),
                &args,
                cwd,
                "pr-worktree",
                timeout,
            )
            .map_err(|err| crate::loopcheck::bounded_read_diagnostic("pr-worktree", &err))?;
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr_tail).into_owned(),
            )
        }
    };
    if !ok {
        return Err(format!("gh api pulls/{pr} failed: {}", err.trim()));
    }
    let pulls: Value = serde_json::from_str(&body)
        .map_err(|err| format!("gh api pulls/{pr} returned unreadable JSON: {err}"))?;
    let branch = pulls
        .pointer("/head/ref")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if let Ok(number) = pr.parse::<u64>() {
        stash_pulls(number, pulls);
    }
    resolve(cwd, &branch)
}

/// The PR payload the last resolve read. `fno do pr status` resolves the PR's
/// worktree first, then reads the same `pulls/{n}` to mint its cache key: the
/// stash lets the second read ride the first, so one status pays one read.
static PULLS_STASH: Mutex<Option<(u64, Instant, Value)>> = Mutex::new(None);

/// How long a stashed payload stays usable. Past this the key-minting read
/// goes to the wire, since the head may have moved.
const PULLS_STASH_SECS: u64 = 20;

fn stash_pulls(pr: u64, pulls: Value) {
    if let Ok(mut slot) = PULLS_STASH.lock() {
        *slot = Some((pr, Instant::now(), pulls));
    }
}

/// The stashed payload for `pr`, once. None when nothing is stashed, the
/// stash is stale, or it names another repo than `slug` (the resolve may have
/// read a node-pinned repo, and a same-number PR elsewhere is not this one).
pub(crate) fn take_stashed_pulls(pr: u64, slug: &str) -> Option<Value> {
    let mut slot = PULLS_STASH.lock().ok()?;
    let (stashed_pr, at, pulls) = slot.as_ref()?;
    let repo = pulls
        .pointer("/base/repo/full_name")
        .and_then(Value::as_str)?;
    // A caller for another PR or repo leaves the stash for its owner.
    if *stashed_pr != pr
        || at.elapsed() > Duration::from_secs(PULLS_STASH_SECS)
        || !repo.eq_ignore_ascii_case(slug)
    {
        return None;
    }
    slot.take().map(|(_, _, pulls)| pulls)
}

pub fn resolve_pr_with(cwd: &Path, pr: &str, gh_bin: &str) -> Result<PathBuf, String> {
    resolve_pr_with_timeout(cwd, pr, gh_bin, merge_gh_read_bound(cwd))
}

/// The one merge-path gh read bound: `bounds.merge_gh_read_secs` from the
/// config root the read runs in, so a stalled shim is tuned in one place
/// instead of hardcoded 30s at every site.
fn merge_gh_read_bound(cwd: &Path) -> Duration {
    Duration::from_secs(crate::agents_config::merge_gh_read_secs(cwd))
}

pub fn run() -> i32 {
    let mut input = String::new();
    if let Err(err) = io::stdin().read_to_string(&mut input) {
        eprintln!("pr-worktree: could not read request: {err}");
        return 2;
    }
    let payload: Value = match serde_json::from_str(&input) {
        Ok(value) => value,
        Err(err) => {
            eprintln!("pr-worktree: invalid request: {err}");
            return 2;
        }
    };
    let cwd = payload
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let pr = payload
        .get("pr")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            payload
                .get("pr")
                .and_then(Value::as_u64)
                .map(|number| number.to_string())
        });
    let timeout = payload
        .get("timeout_secs")
        .and_then(Value::as_u64)
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
        .unwrap_or_else(|| merge_gh_read_bound(&cwd));
    let result = match pr {
        Some(pr) => resolve_pr_with_timeout(&cwd, &pr, "gh", timeout),
        None => payload
            .get("branch")
            .and_then(Value::as_str)
            .ok_or_else(|| "branch or PR number is required".to_string())
            .and_then(|branch| resolve(&cwd, branch)),
    };
    match result {
        Ok(worktree) => {
            println!("{}", json!({"worktree": worktree.to_string_lossy()}));
            0
        }
        Err(err) => {
            eprintln!("pr-worktree: {err}");
            3
        }
    }
}

#[cfg(test)]
#[path = "pr_worktree_tests.rs"]
mod tests;
