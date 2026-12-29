//! The opencode pane arm's external-directory grant. The thread lane
//! pre-grants `external_directory` for the worktree and each state root
//! when it creates the serve session (`opencode_serve::session_rules`);
//! the pane TUI has no session-create call, so the same grant rides a
//! config file fno writes and `OPENCODE_CONFIG` names. Without it the TUI
//! asks `Access external directory <worktree>` and the worker idles until
//! a person answers (seen on the film HOME with
//! `spawn -H opencode --as pane`, node opencode-pane-worker-stops).
//!
//! `OPENCODE_CONFIG` is the explicit config source in opencode's merge
//! chain: after the global config, before the project files (measured on
//! 2.0.20 through the serve's `/api/config` source list). The grant is a
//! floor a user's own project rules can still tighten, and that same order
//! is why the doc carries permissions only: a typed model put here would
//! lose to a project `model` key. The value rides `OPENCODE_CONFIG_CONTENT`
//! instead, the one source that loads after every project file
//! (`pane_spawn::simple::typed_model_env`). Best-effort by construction: a
//! version that cannot be read or a write that fails leaves no env pair,
//! which is exactly the pre-fix behavior (the ask a person can answer at
//! the pane).

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::opencode_install::OpencodeContract;
use crate::opencode_serve::external_directory_patterns;

/// The env pair the opencode pane arm adds: `OPENCODE_CONFIG` naming the
/// written grant file. Empty when the grant cannot be earned (see the
/// module doc), so `make_plan`'s overlay composes unchanged either way.
///
/// The contract rides in from `make_plan`'s one probe: the binary it reads
/// is the pane's own argv[0] (the arm's argv is the contract's literal
/// `opencode`, `interactive_create` tokens, and the env wrapper forwards
/// PATH), so one `--version` start answers for the argv build, the typed
/// ride and the grant both, and the answers cannot disagree.
/// `opencode_install::opencode_bin` stays the INSTALL lane's resolver; its
/// `FNO_OPENCODE_BIN` override never shapes a pane grant.
pub(crate) fn pane_grant_env(
    cwd: &Path,
    classified: &(OpencodeContract, Option<String>),
) -> Vec<(String, String)> {
    pane_grant_env_with(cwd, classified)
}

/// The testable core: the same grant keyed to a caller-probed contract.
fn pane_grant_env_with(
    cwd: &Path,
    classified: &(OpencodeContract, Option<String>),
) -> Vec<(String, String)> {
    let (contract, reported) = classified;
    if reported.is_none() {
        // A missing or silent binary proves no config shape; writing a
        // guessed shape would be a guess, not a grant. Degrade to the
        // ask-a-person behavior.
        return Vec::new();
    }
    // One canonical cwd spelling for the file key AND the patterns: a
    // process's getcwd() resolves symlinks, so a raw-spelled pattern with a
    // symlink component would never match the paths opencode's tools
    // present, the same reason grant roots ride resolve_grant_root.
    let resolved = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let patterns =
        external_directory_patterns(&resolved, &crate::claude_ask::state_dirs_from_env());
    let doc = grant_document(*contract, &patterns);
    let path = grant_path(&resolved);
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return Vec::new();
        }
    }
    if crate::state::write_json_atomic(&path, &doc).is_err() {
        return Vec::new();
    }
    vec![("OPENCODE_CONFIG".to_string(), path.display().to_string())]
}

/// The config document the TUI merges. 1.x reads the `permission` map,
/// measured live on 1.18.33: `OPENCODE_CONFIG=<file> opencode debug config`
/// resolves `permission.external_directory` with exactly these rules. 2.x
/// reads the `permissions` rule list, the document shape
/// `opencode_permission::user_rule_asks` flattens (`{action, resource,
/// effect}`). Permissions only: a typed model rides
/// `OPENCODE_CONFIG_CONTENT`, never this doc - `OPENCODE_CONFIG` loads
/// before the project files, so a project `model` key would override it.
fn grant_document(contract: OpencodeContract, patterns: &[String]) -> serde_json::Value {
    match contract {
        OpencodeContract::V1 => {
            let map: serde_json::Map<String, serde_json::Value> = patterns
                .iter()
                .map(|p| (p.clone(), json!("allow")))
                .collect();
            json!({
                "$schema": "https://opencode.ai/config.json",
                "permission": {"external_directory": map},
            })
        }
        OpencodeContract::V2 => {
            json!({
                "$schema": "https://opencode.ai/config.json",
                "permissions": patterns
                    .iter()
                    .map(|p| json!({
                        "action": "external_directory",
                        "resource": p,
                        "effect": "allow",
                    }))
                    .collect::<Vec<_>>(),
            })
        }
    }
}

/// One grant file per canonical cwd, blake3-keyed the way the install
/// manifest keys a config dir (`opencode_install::manifest_path`), so
/// re-spawns of one worktree overwrite instead of accumulate. Lives under
/// `agents/` beside the turn specs: durable across pane restarts and
/// workspace restore, unlike a tmp file the first reboot would strand.
fn grant_path(cwd: &Path) -> PathBuf {
    let key = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let hash = blake3::hash(key.display().to_string().as_bytes()).to_hex();
    crate::paths::AgentsHome::from_env()
        .root()
        .join("agents")
        .join("opencode-pane-grants")
        .join(format!("opencode-pane-grant-{}.json", &hash[..12]))
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)] // asserts index fixed-size documents and the one-pair env vector
#[path = "opencode_pane_grant_tests.rs"]
mod tests;
