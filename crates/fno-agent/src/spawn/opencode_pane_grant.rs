//! The opencode pane arm's external-directory grant. The thread lane
//! pre-grants `external_directory` for the worktree and each state root
//! when it creates the serve session (`opencode_serve::session_rules`);
//! the pane TUI has no session-create call, so the same grant rides a
//! config file fno writes and `OPENCODE_CONFIG` names. Without it the TUI
//! asks `Access external directory <worktree>` and the worker idles until
//! a person answers (seen on the film HOME with
//! `spawn -H opencode --as pane`, node opencode-pane-worker-stops).
//!
//! `OPENCODE_CONFIG` is precedence slot 3 in opencode's merge chain
//! (global config, then it, then project configs): the grant is a floor a
//! user's own project rules can still tighten. Best-effort by
//! construction: a version that cannot be read or a write that fails
//! leaves no env pair, which is exactly the pre-fix behavior (the ask a
//! person can answer at the pane). The one exception is a typed model on
//! 2.x: the doc is that model's only ride (the argv takes no `--model`), so
//! an unearned grant refuses the spawn instead of degrading it.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::opencode_install::{classify_contract, OpencodeContract};
use crate::opencode_serve::external_directory_patterns;

/// The env pairs the opencode pane arm adds: `OPENCODE_CONFIG` naming the
/// written grant file. Empty when the grant cannot be earned (see the
/// module doc), so `make_plan`'s overlay composes unchanged either way. A
/// typed model rides the V2 doc, so earning the grant for one refuses on
/// failure instead of returning empty.
///
/// Detection reads the binary the pane LAUNCHES: the arm's argv is the
/// contract's literal `opencode` (`interactive_create` tokens), and the
/// env wrapper forwards PATH, so the pane shell and this process resolve
/// the same binary. `opencode_install::opencode_bin` stays the INSTALL
/// lane's resolver; its `FNO_OPENCODE_BIN` override never shapes a pane
/// grant.
/// The one refusal the pane grant can raise: a 2.x typed model whose config
/// grant could not be earned (the doc was its only ride). The field is the
/// user-facing line the spawn door shows.
#[derive(Debug)]
pub(crate) struct GrantRefusal(pub String);

pub(crate) fn pane_grant_env(
    cwd: &Path,
    typed: Option<&str>,
) -> Result<Vec<(String, String)>, GrantRefusal> {
    pane_grant_env_with(cwd, "opencode", typed)
}

/// The testable core: the same grant keyed to an explicit binary.
fn pane_grant_env_with(
    cwd: &Path,
    bin: &str,
    typed: Option<&str>,
) -> Result<Vec<(String, String)>, GrantRefusal> {
    let (contract, reported) = classify_contract(bin);
    if reported.is_none() {
        // A missing or silent binary proves no config shape; writing a
        // guessed shape would be a guess, not a grant. The unreadable
        // binary defaults to the 2.x contract, where a typed model had the
        // doc as its only ride, so it refuses instead of degrading.
        return degrade_or_refuse(typed, contract);
    }
    // One canonical cwd spelling for the file key AND the patterns: a
    // process's getcwd() resolves symlinks, so a raw-spelled pattern with a
    // symlink component would never match the paths opencode's tools
    // present, the same reason grant roots ride resolve_grant_root.
    let resolved = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let patterns =
        external_directory_patterns(&resolved, &crate::claude_ask::state_dirs_from_env());
    let doc = grant_document(contract, &patterns, typed);
    let path = grant_path(&resolved);
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return degrade_or_refuse(typed, contract);
        }
    }
    if crate::state::write_json_atomic(&path, &doc).is_err() {
        return degrade_or_refuse(typed, contract);
    }
    Ok(vec![(
        "OPENCODE_CONFIG".to_string(),
        path.display().to_string(),
    )])
}

/// The two unearned-grant arms: an unnamed launch degrades to the
/// ask-a-person behavior (no env pair); a 2.x typed model refuses, its only
/// ride being the doc that could not be earned.
fn degrade_or_refuse(
    typed: Option<&str>,
    contract: OpencodeContract,
) -> Result<Vec<(String, String)>, GrantRefusal> {
    if typed.is_some() && matches!(contract, OpencodeContract::V2) {
        return Err(GrantRefusal(grant_model_refusal()));
    }
    Ok(Vec::new())
}

/// The one-line refusal a 2.x typed model earns when its ride cannot be
/// earned. Names the thread lane, where the model rides the launch.
fn grant_model_refusal() -> String {
    "refused: opencode 2.x takes no --model flag and the pane's config grant could not be earned, so the typed model has no ride; spawn the worker on the thread lane instead"
        .to_string()
}

/// The config document the TUI merges. 1.x reads the `permission` map,
/// measured live on 1.18.33: `OPENCODE_CONFIG=<file> opencode debug config`
/// resolves `permission.external_directory` with exactly these rules. 2.x
/// reads the `permissions` rule list, the document shape
/// `opencode_permission::user_rule_asks` flattens (`{action, resource,
/// effect}`). A typed model rides the 2.x doc as the top-level `model`
/// string (2.x takes no `--model` flag; measured on 2.0.20 the config's
/// `model` string resolves the session's model). 1.x keeps its real
/// `--model` flag, so its doc carries no model.
fn grant_document(
    contract: OpencodeContract,
    patterns: &[String],
    model: Option<&str>,
) -> serde_json::Value {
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
            let mut doc = json!({
                "$schema": "https://opencode.ai/config.json",
                "permissions": patterns
                    .iter()
                    .map(|p| json!({
                        "action": "external_directory",
                        "resource": p,
                        "effect": "allow",
                    }))
                    .collect::<Vec<_>>(),
            });
            if let Some(model) = model {
                doc["model"] = json!(model);
            }
            doc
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
