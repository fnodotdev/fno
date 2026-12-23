//! The spawn door's launch-workdir resolution: JSON payload in, one JSON
//! answer out. Ported from `node_dispatch._worktree_ensure_for_launch`
//! (Python), with the one behavior change the port exists for: the worktree
//! ensure runs with `--name <node>`, so a node-seeded spawn lands in the
//! node's existing tree instead of minting a worker-named tree beside it.
//! A `hold` answer is a VALID answer at exit 0 - the caller prints the hold
//! line and keeps the node claimable; exit 2 here means transport failure
//! only (unreadable stdin, bad JSON), the same contract `spawn-axes` uses.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

const GIT_TIMEOUT: Duration = Duration::from_secs(10);
const ENSURE_TIMEOUT: Duration = Duration::from_secs(120);

pub fn run_launch_workdir(args: &[String]) -> i32 {
    use std::io::Read;

    let mut payload = String::new();
    let read = if let Some(path) = args.iter().find_map(|a| a.strip_prefix("--payload-file=")) {
        std::fs::read_to_string(path)
    } else {
        std::io::stdin()
            .read_to_string(&mut payload)
            .map(|_| payload.clone())
    };
    let payload = match read {
        Ok(text) => text,
        Err(e) => {
            eprint!("launch-workdir: cannot read payload: {e}\n");
            return 2;
        }
    };
    let parsed: Value = match serde_json::from_str(&payload) {
        Ok(v) => v,
        Err(e) => {
            eprint!("launch-workdir: bad payload: {e}\n");
            return 2;
        }
    };
    let (answer, receipt) = decide(&parsed);
    if let Some(line) = receipt {
        eprint!("{line}\n");
    }
    println!("{answer}");
    0
}

/// The port of `_worktree_ensure_for_launch`, answers in its order:
/// a missing recorded cwd passes through verbatim (the spawn surfaces its
/// own error), a non-git recorded cwd launches in place (a vault project,
/// `worktree.policy = never` by design), any other git failure holds, and
/// an ensure refusal or empty answer holds rather than launching on
/// canonical main.
fn decide(payload: &Value) -> (Value, Option<String>) {
    let recorded = payload
        .get("recorded_cwd")
        .and_then(Value::as_str)
        .unwrap_or("");
    let node = payload.get("node").and_then(Value::as_str).unwrap_or("");
    let harness = payload.get("harness").and_then(Value::as_str).unwrap_or("");
    let branch = payload.get("branch").and_then(Value::as_str).unwrap_or("");
    let cwd = Path::new(if recorded.is_empty() { "." } else { recorded });

    let git_cmd = vec![
        "git".to_string(),
        "-C".to_string(),
        cwd.to_string_lossy().into_owned(),
        "rev-parse".to_string(),
        "--show-toplevel".to_string(),
    ];
    let repo = run_retry_timeout(&git_cmd, GIT_TIMEOUT).map(|out| out.stdout);

    if !cwd.is_dir() {
        return (json!({ "workdir": recorded }), None);
    }
    let top = match repo {
        Ok(out) => String::from_utf8_lossy(&out).trim().to_string(),
        Err(e) => {
            // ONLY a genuine "not a git repository" answer means
            // launch-in-place; any other git failure (dubious ownership, a
            // corrupted .git) must HOLD, not silently fall back to the
            // canonical checkout this command exists to keep workers off.
            if e.message().contains("not a git repository") {
                return (json!({ "workdir": recorded }), None);
            }
            return (json!({ "hold": e.message() }), None);
        }
    };
    if top.is_empty() {
        return (
            json!({ "hold": "git rev-parse printed no repository toplevel" }),
            None,
        );
    }

    let mut cmd = vec![crate::scrape::fno_bin().to_string_lossy().into_owned()];
    cmd.extend([
        "agents".to_string(),
        "workspace".to_string(),
        "worktree".to_string(),
        "ensure".to_string(),
        "--repo".to_string(),
        top,
        "--name".to_string(),
        node.to_string(),
        "--harness".to_string(),
        harness.to_string(),
    ]);
    if !branch.is_empty() {
        cmd.extend(["--branch".to_string(), branch.to_string()]);
    }
    match run_retry_timeout(&cmd, ENSURE_TIMEOUT) {
        Err(e) => (json!({ "hold": e.message() }), None),
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stdout.is_empty() {
                return (json!({ "hold": "worktree ensure printed no path" }), None);
            }
            // The venv guard runs before any worker lands: a tree whose venv
            // aliases the canonical checkout rewrites the canonical venv's
            // scripts on its first install, and those scripts die with this
            // tree. Holding is the refusal the accident never gets past.
            let worktree = PathBuf::from(&stdout);
            if let Some(risk) = canonical_venv_risk(
                &worktree,
                crate::paths::canonical_repo_root(&worktree).as_deref(),
                std::env::var_os("UV_PROJECT_ENVIRONMENT").as_deref(),
            ) {
                return (json!({ "hold": risk }), None);
            }
            let receipt = if stderr.contains("created=false") {
                Some(format!(
                    "fno agent spawn: resuming {node} in its existing worktree {stdout}"
                ))
            } else {
                None
            };
            // The ensure door stamps its outcome on stderr (ensure.rs:559
            // mints, 428/466/496 reuse); the cwd decisions downstream need
            // fresh-vs-reused, so the stamp rides the answer, not a second
            // stderr parse.
            let created = stderr.contains("created=true");
            (json!({ "workdir": stdout, "created": created }), receipt)
        }
    }
}

fn run_retry_timeout(
    cmd: &[String],
    timeout: Duration,
) -> Result<crate::org_board::budget::RunOutput, crate::org_board::budget::RunFailure> {
    let result = crate::org_board::budget::run_with_timeout_full(cmd, Path::new("."), timeout);
    if result.as_ref().is_err_and(|error| {
        let message = error.message().to_ascii_lowercase();
        error.over_budget() || message.contains("timed out") || message.contains("timeout")
    }) {
        crate::org_board::budget::run_with_timeout_full(cmd, Path::new("."), timeout)
    } else {
        result
    }
}

/// The worktree-venv guard: a worktree session must never install into the
/// CANONICAL checkout's `cli/.venv`. Two aliasing mechanisms are known:
/// the worktree's `cli/.venv` is a symlink resolving into the canonical
/// checkout, or `UV_PROJECT_ENVIRONMENT` points there - an `uv sync` under
/// either rewrites the canonical venv's console scripts with this worktree's
/// interpreter, and every deployed script dies when the worktree is pruned.
/// `canonical` is the main checkout behind `worktree` (None when `worktree`
/// sits outside a repo); a canonical `worktree` passes, since an install
/// there belongs there. `Some` is the hold reason. The guard covers the
/// spawn door only: a manual install in an already-open session is what the
/// mux doctor's canonical-venv check catches after the fact.
fn canonical_venv_risk(
    worktree: &Path,
    canonical: Option<&Path>,
    uv_env: Option<&std::ffi::OsStr>,
) -> Option<String> {
    let canonical = canonical?;
    if same_root(worktree, canonical) {
        return None;
    }
    if let Ok(target) = std::fs::read_link(worktree.join("cli/.venv")) {
        if path_inside(&target, canonical) {
            return Some(format!(
                "worktree {} symlinks cli/.venv into the canonical checkout \
                 ({}); an install here rewrites the canonical venv's scripts \
                 with this worktree's python, and they break when this \
                 worktree is pruned. Give the worktree its own cli/.venv.",
                worktree.display(),
                target.display()
            ));
        }
    }
    if let Some(env) = uv_env.filter(|v| !v.is_empty()) {
        if path_inside(&uv_env_path(env), canonical) {
            return Some(format!(
                "UV_PROJECT_ENVIRONMENT points into the canonical checkout; \
                 an install from worktree {} would rewrite the canonical cli \
                 venv's scripts with this worktree's python. Unset it or \
                 repoint it inside the worktree.",
                worktree.display()
            ));
        }
    }
    None
}

/// Equal lexically or through symlinks: a worktree and its canonical root may
/// be spelled on either side of a `/tmp` vs `/private/tmp` alias.
fn same_root(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// `p` sits under `root`, lexically first, then through symlinks. A path that
/// cannot canonicalize is judged lexically only.
fn path_inside(p: &Path, root: &Path) -> bool {
    if p.starts_with(root) {
        return true;
    }
    match (std::fs::canonicalize(p), std::fs::canonicalize(root)) {
        (Ok(p), Ok(root)) => p.starts_with(root),
        _ => false,
    }
}

/// `~/...` in an env var expands against `$HOME` like every sibling reader;
/// anything else passes through verbatim.
fn uv_env_path(env: &std::ffi::OsStr) -> PathBuf {
    let text = env.to_string_lossy();
    match text.strip_prefix("~/") {
        Some(rest) => match std::env::var_os("HOME") {
            Some(home) => PathBuf::from(home).join(rest),
            None => PathBuf::from(text.into_owned()),
        },
        None => PathBuf::from(text.into_owned()),
    }
}

/// The typed ensure answer the two cwd decisions read: the node's worktree
/// path and whether THIS ensure call minted it. A tree minted this second is
/// never in claude's trust store, so the client seam launches a checked
/// surface from the project checkout instead; the codex lane keeps
/// landing in the tree, which has no trust store to miss it.
#[derive(Debug)]
pub struct NodeWorkdir {
    pub path: PathBuf,
    pub created: bool,
}

/// R1: the JSON seam's answer deserializes once into this struct; nothing
/// past it reads a string key. Every field carries a default so a partial
/// answer parses, and the neither-a-workdir-nor-a-hold case stays the empty
/// match below.
#[derive(serde::Deserialize)]
struct EnsureAnswer {
    #[serde(default)]
    workdir: Option<String>,
    #[serde(default)]
    hold: Option<String>,
    #[serde(default)]
    created: bool,
}

/// The typed answer the hosted Codex thread lane reads. The same `decide`
/// contract unwrapped: the node's worktree path plus the created stamp, or
/// the hold reason.
pub(crate) fn ensure_node_workdir(
    cwd: &Path,
    node: &str,
    harness: &str,
) -> Result<NodeWorkdir, String> {
    let payload = json!({
        "recorded_cwd": cwd.to_string_lossy(),
        "node": node,
        "harness": harness,
    });
    let (answer, receipt) = decide(&payload);
    // The resumed-tree line the seam command prints to its own stderr.
    if let Some(line) = receipt {
        eprintln!("{line}");
    }
    let parsed: EnsureAnswer = serde_json::from_value(answer)
        .map_err(|_| "launch-workdir answered neither a workdir nor a hold".to_string())?;
    if let Some(hold) = parsed.hold {
        return Err(hold);
    }
    match parsed.workdir {
        Some(dir) if !dir.is_empty() => Ok(NodeWorkdir {
            path: PathBuf::from(dir),
            created: parsed.created,
        }),
        _ => Err("launch-workdir answered neither a workdir nor a hold".to_string()),
    }
}

/// Why a target worker has no folder to start in.
#[derive(Debug, thiserror::Error)]
pub(crate) enum TargetWorkdirError {
    #[error("node {node}: {reason}")]
    Held { node: String, reason: String },
    #[error("node {node}: target worktree disappeared before the worker started: {}", .path.display())]
    Gone { node: String, path: PathBuf },
}

/// The one folder a target worker is born in. A node-backed target whose
/// requested folder is the repository's canonical checkout moves to the node's
/// worktree. Every other shape keeps the requested path: a seed that is no
/// target, no node, a folder that is already a worktree, and a worktree policy
/// of `never`, where the ensure answers the canonical path itself.
pub(crate) fn target_workdir(
    cwd: &Path,
    node: Option<&str>,
    seed: &str,
    harness: &str,
) -> Result<PathBuf, TargetWorkdirError> {
    let is_target = seed
        .split_whitespace()
        .next()
        .and_then(crate::provider::parse_command_token)
        .is_some_and(|(command, _)| command == "target");
    let node = match node.filter(|node| !node.is_empty()) {
        Some(node) if is_target && crate::canonical_check::is_canonical_checkout(cwd) => node,
        _ => return Ok(cwd.to_path_buf()),
    };
    let ensured = ensure_node_workdir(cwd, node, harness).map_err(|reason| {
        let node = node.to_string();
        TargetWorkdirError::Held { node, reason }
    })?;
    if !ensured.path.is_dir() {
        return Err(TargetWorkdirError::Gone {
            node: node.to_string(),
            path: ensured.path,
        });
    }
    Ok(ensured.path)
}

#[cfg(test)]
#[path = "launch_workdir_tests.rs"]
mod tests;

/// The bin client's dispatch site for this module's op: the arm body and its
/// contract note live here so client.rs stays under the 5,000-line budget.
/// Transport-only: registers no client action; Python's
/// `ensure_launch_workdir` reaches it through command_call, and a `hold`
/// answer is a valid exit-0 answer the caller renders.
pub fn client_dispatch(args: &[String]) -> Option<i32> {
    match args.first().map(String::as_str) {
        Some("launch-workdir") => Some(run_launch_workdir(&args[1..])),
        _ => None,
    }
}
