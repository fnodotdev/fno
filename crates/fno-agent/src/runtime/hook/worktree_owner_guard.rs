//! PreToolUse worktree owner guard: refuse an Edit, a Write, or a Bash
//! `git commit`/`git push` into a worktree whose target manifest names
//! another session that still runs.
//!
//! It runs on every write of every session, so it allows on any doubt. Only
//! positive evidence that the owner runs (`predecessor::live`) refuses; a
//! failed read, a missing manifest, or a path outside every worktree base
//! allows. A session that `/clear` or a forked resume restarted under a new
//! id names its old id in a `derived-from` transcript line, and a writer
//! descended from the owner is the owner. A recorded joiner of the tree's
//! node shares the tree by design and writes too.

use crate::state::RegistryEntry;
use serde::Deserialize;
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// How many `derived-from` hops the lineage read follows.
const LINEAGE_DEPTH: usize = 8;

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

#[derive(Deserialize, Default)]
#[serde(default)]
struct Derived {
    #[serde(rename = "type")]
    kind: String,
    sessions: Vec<Ancestor>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Ancestor {
    id: Option<String>,
}

/// The reads the verdict makes outside the payload, so tests run without a
/// fleet: whether the writer descends from a session, whether a session
/// runs, and the registry rows, `None` when unreadable.
pub(super) struct Probes<'a> {
    pub(super) descends_from: &'a dyn Fn(&str) -> bool,
    pub(super) live: &'a dyn Fn(&crate::claims::ClaimRecord, &str, &Path) -> Option<String>,
    pub(super) registry: &'a dyn Fn() -> Option<Vec<RegistryEntry>>,
}

pub fn run(_args: &[String]) -> i32 {
    let raw = super::read_stdin();
    let payload: Payload = serde_json::from_str(raw.trim()).unwrap_or_default();
    let cwd = PathBuf::from(&payload.cwd);
    let transcript = PathBuf::from(&payload.transcript_path);
    let probes = Probes {
        descends_from: &|owner| descends_from(&transcript, owner),
        live: &crate::gate::predecessor::live,
        registry: &|| {
            let home = crate::paths::AgentsHome::from_env_opt()?;
            crate::state::load_registry(&home.registry_json())
                .ok()
                .map(|r| r.entries)
        },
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
/// when the tree's manifest names another session, the joiner read only when
/// that session runs.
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
    if joined(me, &tree, probes.registry) {
        return None;
    }
    Some(format!(
        "{} belongs to session {owner}, and {why}. Two sessions writing one tree \
         lose each other's edits. Nothing was written. Ask its lead to stop that \
         session, or wait; once nothing holds it, `fno do target start {node}` \
         hands the tree to you.",
        tree.display()
    ))
}

/// True when `me` is a recorded joiner of a node joined in `tree`. `fno
/// backlog join` writes one brief per node into the holder's tree before it
/// spawns, named by node id whatever the tree's folder is called, and the
/// spawn door records each joiner's registry row: its session id, a joiner
/// name for the node, and the tree as its cwd. A name or env value alone
/// proves nothing, so the row must carry all three. The partition sandbox,
/// on or off, plays no part. Doubt allows: a joined tree whose registry will
/// not read, or a joiner row here whose session id is not recorded yet.
pub(super) fn joined(
    me: &str,
    tree: &Path,
    registry: &dyn Fn() -> Option<Vec<RegistryEntry>>,
) -> bool {
    let nodes: Vec<String> = std::fs::read_dir(tree.join(".fno/join-briefs"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .filter_map(|p| p.file_stem()?.to_str().map(str::to_string))
        .collect();
    if nodes.is_empty() {
        return false;
    }
    let Some(rows) = registry() else {
        return true;
    };
    nodes.iter().any(|node| {
        let prefixes = crate::backlog::advance_join::joiner_name_prefixes(node);
        rows.iter()
            .filter(|row| prefixes.iter().any(|p| row.name.starts_with(p.as_str())))
            .filter(|row| {
                !row.cwd.is_empty() && crate::paths::resolve_loose(Path::new(&row.cwd)) == tree
            })
            .any(|row| match row.harness_session_id.as_deref() {
                None | Some("") => true,
                Some(sid) => sid == me,
            })
    })
}

/// True when the transcript at `transcript`, or an ancestor it names in a
/// `derived-from` line, names `owner`. Ancestor transcripts sit beside it.
fn descends_from(transcript: &Path, owner: &str) -> bool {
    let dir = transcript
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let mut frontier = vec![transcript.to_path_buf()];
    let mut seen = std::collections::HashSet::new();
    for _ in 0..LINEAGE_DEPTH {
        let mut next = Vec::new();
        for file in frontier.drain(..) {
            for id in ancestors(&file) {
                if id == owner {
                    return true;
                }
                if seen.insert(id.clone()) {
                    next.push(dir.join(format!("{id}.jsonl")));
                }
            }
        }
        if next.is_empty() {
            return false;
        }
        frontier = next;
    }
    false
}

/// Every session id a transcript's `derived-from` lines name.
pub(super) fn ancestors(transcript: &Path) -> Vec<String> {
    let Ok(file) = std::fs::File::open(transcript) else {
        return Vec::new();
    };
    std::io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter(|line| line.contains("\"derived-from\""))
        .filter_map(|line| serde_json::from_str::<Derived>(&line).ok())
        .filter(|d| d.kind == "derived-from")
        .flat_map(|d| d.sessions)
        .filter_map(|a| a.id.filter(|id| !id.is_empty()))
        .collect()
}

#[cfg(test)]
#[path = "worktree_owner_guard_tests.rs"]
mod tests;
