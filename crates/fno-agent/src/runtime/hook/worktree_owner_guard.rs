//! PreToolUse worktree owner guard: refuse an Edit, a Write, or a Bash
//! `git commit`/`git push` into a worktree whose target manifest names
//! another session that still runs.
//!
//! It runs on every write of every session, so it allows on any doubt. Only
//! positive evidence that the owner runs (`predecessor::live`) refuses; a
//! failed read, a missing manifest, or a path outside every worktree base
//! allows. A session that `/clear` or a fork restarted under a new id is the
//! owner when `session_lineage::derives_from` reads the owner among its
//! ancestors.

use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Default)]
#[serde(default)]
struct Payload {
    tool_name: String,
    cwd: String,
    session_id: String,
    transcript_path: String,
    #[serde(deserialize_with = "lenient_input")]
    tool_input: ToolInput,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ToolInput {
    file_path: Option<String>,
    command: Option<String>,
}

fn lenient_input<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ToolInput, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

/// The reads the verdict makes outside the payload, so tests run without a
/// fleet: whether the writer descends from a session, and whether a session
/// runs.
pub(super) struct Probes<'a> {
    pub(super) descends_from: &'a dyn Fn(&str) -> bool,
    pub(super) live: &'a dyn Fn(&crate::claims::ClaimRecord, &str, &Path) -> Option<String>,
}

pub fn run(_args: &[String]) -> i32 {
    let raw = super::read_stdin();
    let payload: Payload = serde_json::from_str(raw.trim()).unwrap_or_default();
    let cwd = PathBuf::from(&payload.cwd);
    let transcript = PathBuf::from(&payload.transcript_path);
    let probes = Probes {
        descends_from: &|owner| crate::session_lineage::derives_from(&transcript, owner),
        live: &crate::gate::predecessor::live,
    };
    let bases = || super::worktree_relocation_allow::bases(&cwd);
    match judge(&payload, &bases, &probes) {
        Some(why) => super::refusal::emit_one(super::refusal::Refusal::new(
            super::refusal::Guard::WorktreeOwner,
            why,
        )),
        None => super::emit_allow(),
    }
}

/// The config read behind `bases` runs only for a call that writes a path.
fn judge(payload: &Payload, bases: &dyn Fn() -> Vec<PathBuf>, probes: &Probes) -> Option<String> {
    if payload.session_id.is_empty() || payload.cwd.is_empty() {
        return None;
    }
    let targets = targets(payload, Path::new(&payload.cwd));
    if targets.is_empty() {
        return None;
    }
    let bases = bases();
    targets
        .iter()
        .find_map(|target| verdict(target, &bases, &payload.session_id, probes))
}

/// The paths a call writes: an Edit or Write's file, a Bash call's commit
/// and push directories.
fn targets(payload: &Payload, cwd: &Path) -> Vec<PathBuf> {
    let input = &payload.tool_input;
    match payload.tool_name.as_str() {
        "Bash" => input
            .command
            .as_deref()
            .map(|c| super::git_protection::commit_push_dirs(c, cwd))
            .unwrap_or_default(),
        _ => input
            .file_path
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(|p| vec![cwd.join(p)])
            .unwrap_or_default(),
    }
}

/// Why `me` may not write `target`, or `None`. The liveness read runs only
/// when the tree's manifest names another session.
pub(super) fn verdict(
    target: &Path,
    bases: &[PathBuf],
    me: &str,
    probes: &Probes,
) -> Option<String> {
    let real = crate::paths::resolve_loose(target);
    let (tree, node) = super::worktree_relocation_allow::candidate_under(bases, &real)?;
    let manifest = crate::gate::target_start::worktree_manifest(&tree)?;
    let (owner, record) = crate::gate::predecessor::manifest_owner(&manifest, &node)?;
    if owner == me || (probes.descends_from)(&owner) {
        return None;
    }
    let why = (probes.live)(&record, &owner, &tree)?;
    Some(format!(
        "{} belongs to session {owner}, and {why}. Two sessions writing one tree \
         lose each other's edits. Nothing was written. Ask its lead to stop that \
         session, or wait; once nothing holds it, `fno do target start {node}` \
         hands the tree to you.",
        tree.display()
    ))
}

#[cfg(test)]
#[path = "worktree_owner_guard_tests.rs"]
mod tests;
