//! The one reader of claude's `derived-from` transcript record, and the bind
//! it drives when a claude session id changes.
//!
//! `/clear` and a fork mint a new id. The new transcript names the old one in
//! a `derived-from` line, and nothing else links them: a bg worker runs as
//! `claude bg-spare`, so no argv names a parent. `resume` and `compact` name
//! the same id, and `launch` and `subprocess` name the session that started
//! this one. The ancestors list is a set, not an order: a third `/clear`
//! listed the direct parent, then the root, then the middle.
//!
//! Only `clear` continues a conversation, so only `clear` moves a row, role
//! or claim. A fork is a copy: claude forks only a session that still runs,
//! so the parent keeps its row even after it stops. The move also needs a
//! parent a row already holds and that no live claude process records. An
//! unknown parent, a live parent and an unreadable roster move nothing.
//!
//! The worktree owner guard only allows, so it reads wider: a writer the
//! owner cleared, forked, launched or ran as a subprocess is the owner's own
//! helper and writes in its tree.

use crate::events::EventEmitter;
use crate::harness::Harness;
use crate::paths::AgentsHome;
use crate::state::{RegistryEntry, SessionTransition};
use serde::Deserialize;
use serde_json::json;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How many `derived-from` hops `derives_from` follows.
const LINEAGE_DEPTH: usize = 8;
/// claude writes the record after the SessionStart hooks return (2.1.358:
/// absent through a 4.3s poll inside the hook, present about 1s after it).
const RECORD_WAIT: Duration = Duration::from_secs(15);
const RECORD_POLL: Duration = Duration::from_millis(250);

#[derive(Deserialize)]
struct Record {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    sessions: Vec<Origin>,
}

#[derive(Deserialize)]
struct Origin {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    via: String,
}

fn records(transcript: &Path) -> Vec<Record> {
    let Ok(file) = std::fs::File::open(transcript) else {
        return Vec::new();
    };
    std::io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter(|line| line.contains("derived-from"))
        .filter_map(|line| serde_json::from_str::<Record>(&line).ok())
        .filter(|record| record.kind == "derived-from")
        .collect()
}

/// Every ancestor whose `via` is in `vias` and whose id is a full uuid other
/// than `me`, once each.
fn ancestors(me: &str, transcript: &Path, vias: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for origin in records(transcript).into_iter().flat_map(|r| r.sessions) {
        if !vias.contains(&origin.via.as_str()) {
            continue;
        }
        let Some(id) = origin
            .id
            .filter(|id| id != me && fno_mail::session::is_uuid_shape(id))
        else {
            continue;
        };
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// The sessions `me` continues: its `clear` ancestors.
pub(crate) fn continued_from(me: &str, transcript: &Path) -> Vec<String> {
    ancestors(me, transcript, &["clear"])
}

/// True when the session writing `transcript`, or an ancestor it names by
/// `clear`, `fork`, `launch` or `subprocess`, is `owner`. Ancestor
/// transcripts sit beside it.
pub(crate) fn derives_from(transcript: &Path, owner: &str) -> bool {
    let dir = transcript
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let me = transcript
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let mut frontier = vec![(me, transcript.to_path_buf())];
    let mut seen = std::collections::HashSet::new();
    for _ in 0..LINEAGE_DEPTH {
        let mut next = Vec::new();
        for (id, file) in frontier.drain(..) {
            for parent in ancestors(&id, &file, &["clear", "fork", "launch", "subprocess"]) {
                if parent == owner {
                    return true;
                }
                if seen.insert(parent.clone()) {
                    let path = dir.join(format!("{parent}.jsonl"));
                    next.push((parent, path));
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

/// Whether a live claude process on this host records `session`, read from
/// claude's own `<pid>.json` records. `/clear` keeps the pid and flips its
/// record to the new id, so a cleared parent reads `Some(false)`. `None`
/// when the records cannot answer.
pub(crate) fn running(session: &str) -> Option<bool> {
    use crate::pane_stop::SessionHolder;
    let dirs = crate::claude_ask::ClaudeHome::from_env().sessions_dirs();
    let holder = crate::claude_sessions::session_record_holder(&dirs, session, &|pid| {
        crate::claims::process_create_time_ms(pid as i32)
    });
    match holder {
        SessionHolder::Held { .. } => Some(true),
        SessionHolder::NotHeld(_) => Some(false),
        SessionHolder::Unmeasured(_) => None,
    }
}

/// The parent whose row `me` may take: exactly one ancestor that a claude
/// row holds, and that `running` reads as stopped. `None` on any doubt.
pub(crate) fn dead_held_parent(
    entries: &[RegistryEntry],
    me: &str,
    transcript: &Path,
    running: &dyn Fn(&str) -> Option<bool>,
) -> Option<String> {
    let held: Vec<String> = continued_from(me, transcript)
        .into_iter()
        .filter(|id| {
            entries.iter().any(|e| {
                e.harness_kind() == Harness::Claude
                    && e.harness_session_id.as_deref() == Some(id.as_str())
            })
        })
        .collect();
    let [parent] = held.as_slice() else {
        return None;
    };
    let verdict = crate::state::classify_session_transition(parent, me, running(parent));
    (verdict == SessionTransition::Succession).then(|| parent.clone())
}

/// A row a `/clear` successor's own report minted moments ago: no role, no
/// node, no history.
fn disposable(entry: &RegistryEntry) -> bool {
    entry.start_source.as_deref() == Some("clear")
        && entry.role_level.is_none()
        && entry.role_scope.is_none()
        && entry.node.is_none()
        && entry.predecessor_session_ids.is_empty()
}

/// Move the claude row holding `parent` to `me`, under the registry lock. The
/// pid and transport key stay: `/clear` keeps the process and its job id. A
/// row the successor's `/clear` report minted is this same conversation and
/// is dropped; any other row naming `me` refuses the move.
pub(crate) fn succeed(
    entries: &mut Vec<RegistryEntry>,
    parent: &str,
    me: &str,
) -> Option<RegistryEntry> {
    let names_me = |e: &RegistryEntry| {
        e.harness_session_id.as_deref() == Some(me) || e.claude_session_uuid.as_deref() == Some(me)
    };
    if entries.iter().any(|e| names_me(e) && !disposable(e)) {
        return None;
    }
    let row = entries.iter_mut().find(|e| {
        e.harness_kind() == Harness::Claude && e.harness_session_id.as_deref() == Some(parent)
    })?;
    if !row.apply_succession(parent, me) {
        return None;
    }
    row.claude_session_uuid = Some(me.to_string());
    if row.session_id.as_deref() == Some(parent) {
        row.session_id = Some(me.to_string());
    }
    if row.related_session_id.as_deref() == Some(me) {
        row.related_session_id = None;
    }
    let moved = row.clone();
    entries.retain(|e| e.name == moved.name || !names_me(e));
    Some(moved)
}

/// Every target manifest the row's work may sit under: its own cwd's, and
/// each worktree slice of its project space.
fn target_manifests(row: &RegistryEntry) -> Vec<PathBuf> {
    let cwd = Path::new(&row.cwd);
    let mut out: Vec<PathBuf> = crate::gate::target_start::worktree_manifest(cwd)
        .into_iter()
        .collect();
    let slices = crate::paths::space_dir_opt(cwd)
        .and_then(|space| std::fs::read_dir(space.join("worktrees")).ok());
    for slice in slices.into_iter().flatten().flatten() {
        let manifest = slice.path().join("target-state.md");
        if manifest.is_file() && !manifest.is_symlink() {
            out.push(manifest);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Why a node claim stayed with the parent: the claim store's own words.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct ClaimMoveError(String);

/// Hand `node:<node>` from `target-session:<parent>` to `target-session:<me>`.
/// `Ok(false)` when another holder has it.
pub(crate) fn move_node_claim(
    node: &str,
    parent: &str,
    me: &str,
    root: Option<&Path>,
) -> Result<bool, ClaimMoveError> {
    let key = format!("node:{node}");
    let root = root
        .map(Path::to_path_buf)
        .or_else(|| crate::claims_root::claims_root_for(&key));
    let path = crate::claims::claim_path(&key, root.as_deref()).map_err(ClaimMoveError)?;
    let Some(observed) = crate::claim_store::read_at_path(&path).map_err(ClaimMoveError)? else {
        return Ok(false);
    };
    if observed.holder != format!("target-session:{parent}") {
        return Ok(false);
    }
    let mut claim = observed.clone();
    claim.holder = format!("target-session:{me}");
    claim.session_id = Some(me.to_string());
    let replaced = crate::claim_store::replace_observed_at(&path, &observed, &claim)
        .map_err(ClaimMoveError)?;
    Ok(replaced.is_some())
}

/// Re-point each target manifest naming `parent`, and its node claim, at
/// `me`. Each failure is named; none stops the others.
pub(crate) fn repoint_targets(
    manifests: &[PathBuf],
    parent: &str,
    me: &str,
    pid: Option<u32>,
    claims_root: Option<&Path>,
) -> Vec<String> {
    let mut errors = Vec::new();
    for manifest in manifests {
        match crate::gate::target_start::rebind_manifest_to(manifest, parent, me, pid) {
            Ok(false) => continue,
            Ok(true) => {}
            Err(e) => {
                errors.push(format!("{}: {e}", manifest.display()));
                continue;
            }
        }
        let node = std::fs::read_to_string(manifest)
            .ok()
            .and_then(|text| crate::hook::stop::first_raw_field(&text, &["graph_node_id"]))
            .map(|node| node.trim_matches('"').to_string())
            .filter(|node| !node.is_empty() && node != "null");
        let Some(node) = node else {
            continue;
        };
        if let Err(e) = move_node_claim(&node, parent, me, claims_root) {
            errors.push(format!("node:{node}: {e}"));
        }
    }
    errors
}

fn wait_for_record(transcript: &Path, wait: Duration) -> bool {
    let deadline = std::time::Instant::now() + wait;
    loop {
        if !records(transcript).is_empty() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(RECORD_POLL);
    }
}

/// Follow one claude id change, off the report path: the report that names a
/// new id fires before claude writes the record that links it.
pub(crate) fn spawn_follow(
    home: &AgentsHome,
    emitter: &EventEmitter,
    me: &str,
    transcript: &str,
    source: &str,
) {
    if cfg!(test) {
        return;
    }
    let (home, emitter) = (home.clone(), emitter.clone());
    let (me, transcript, source) = (
        me.to_string(),
        PathBuf::from(transcript),
        source.to_string(),
    );
    std::thread::spawn(move || {
        if wait_for_record(&transcript, RECORD_WAIT) {
            follow(&home, &emitter, &me, &transcript, &source, &running);
        }
    });
}

/// The bind: the row first, then the target manifests and claims and the lead
/// manifest the row's work names, then one event naming both ids.
pub(crate) fn follow(
    home: &AgentsHome,
    emitter: &EventEmitter,
    me: &str,
    transcript: &Path,
    source: &str,
    running: &dyn Fn(&str) -> Option<bool>,
) -> Option<RegistryEntry> {
    let registry = home.registry_json();
    let entries = crate::state::load_registry(&registry).ok()?.entries;
    let parent = dead_held_parent(&entries, me, transcript, running)?;
    let moved = crate::state::update_registry(&registry, |r| succeed(&mut r.entries, &parent, me))
        .ok()
        .flatten()?;
    let mut errors = repoint_targets(&target_manifests(&moved), &parent, me, moved.pid, None);
    // A joined parent's successor is joined by the same word.
    let joined = crate::join_marker::is_joined(home.root(), "claude", &parent)
        .then(|| crate::join_marker::marker_path(home.root(), "claude", &parent))
        .flatten()
        .and_then(|path| std::fs::read_to_string(path).ok());
    if let Some(word) = joined {
        if let Err(e) = crate::join_marker::write_marker(home.root(), "claude", me, word.trim()) {
            errors.push(format!("join marker: {e}"));
        }
    }
    let mut arm = None;
    crate::session_report::promoted_first_fill(&moved, &mut arm);
    if let Some(arm) = arm {
        crate::session_report::arm_role_manifest(&arm, &registry, me, Some(&moved.name), emitter);
    }
    let event = json!({
        "name": moved.name,
        "harness": "claude",
        "predecessor_session_id": parent,
        "successor_session_id": me,
        "classification": "succession",
        "source": source,
        "read": "derived-from",
        "errors": errors,
    });
    if let Err(e) = emitter.emit("session_transition_classified", &event) {
        eprintln!("fno: session succession {parent} -> {me} not recorded: {e:?}");
    }
    Some(moved)
}

#[cfg(test)]
#[path = "session_lineage_tests.rs"]
mod tests;
