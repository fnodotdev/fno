//! A session joins fno at its first fno skill or command.
//!
//! Joining is opt-in: a session the user opened but never pointed at fno owns
//! no registry row, holds no spawn-gate slot and gets no using-fno preamble.
//! The join is one marker file, `<agents home>/sessions/<harness>/<sid>/joined`,
//! plus the register act `/fno:fno-me` runs. The marker outlives the row, so a
//! joined session whose row went missing mints back at its next session
//! report. `crates/fno/src/backlog/join_marker.rs` reads the same path at the front
//! door; the layout is a wire format between the two crates.
//!
//! Every hook command runs with `FNO_HOOK_CONTEXT=1`. 25 hook scripts run fno
//! commands inside every session, so a join fired from a hook would join every
//! session at its first SessionStart. The join act refuses there. The prompt
//! and Skill hooks that ARE deliberate triggers clear the variable for their
//! one call.

use std::path::{Path, PathBuf};

use crate::paths::AgentsHome;

pub const HOOK_CONTEXT_ENV: &str = "FNO_HOOK_CONTEXT";

/// A look-only fno command sets it for the calls it starts. A long-lived host
/// clears it, or every session it later starts would never join.
pub const NO_JOIN_ENV: &str = "FNO_NO_JOIN";

/// A session id is a path segment here: reject anything that could walk out
/// of the sessions tree.
fn segment_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s != "." && s != ".." && !s.contains(['/', '\\', '\0'])
}

pub fn marker_path(root: &Path, harness: &str, session_id: &str) -> Option<PathBuf> {
    (segment_ok(harness) && segment_ok(session_id)).then(|| {
        root.join("sessions")
            .join(harness)
            .join(session_id)
            .join("joined")
    })
}

pub fn is_joined(root: &Path, harness: &str, session_id: &str) -> bool {
    marker_path(root, harness, session_id).is_some_and(|p| p.exists())
}

/// [`is_joined`] for a caller that holds a session id and no harness.
pub(crate) fn is_joined_any(root: &Path, session_id: &str) -> bool {
    std::fs::read_dir(root.join("sessions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|harness| harness.file_name().into_string().ok())
        .any(|harness| is_joined(root, &harness, session_id))
}

pub(crate) fn write_marker(
    root: &Path,
    harness: &str,
    session_id: &str,
    trigger: &str,
) -> Result<(), String> {
    let path = marker_path(root, harness, session_id)
        .ok_or_else(|| format!("not a session id: {session_id:?}"))?;
    if path.exists() {
        let existing = std::fs::read_to_string(&path).unwrap_or_default();
        // Escalation-only: a word overwrites only a strictly lower-ranked
        // word; every other rewrite is a no-op, so a later bare command (or
        // a later Adopting word over a Governed one) never strips a
        // session's adoption evidence.
        if rank(trigger) <= rank(existing.trim()) {
            return Ok(());
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("marker dir: {e}"))?;
    }
    std::fs::write(&path, trigger).map_err(|e| format!("marker write: {e}"))
}

/// fno writes this from its own process the moment it learns the session id
/// of a row it spawned. Only a spawned row marks: a session a person opened
/// and fno merely adopted stays without the mark. An empty session id (the
/// thread lane defaults a missing id to one) writes nothing.
pub(crate) fn mark_spawned_session(
    root: &Path,
    origin: Option<&str>,
    harness: &str,
    session_id: &str,
) {
    if origin != Some("spawn") || session_id.is_empty() {
        return;
    }
    if let Err(err) = write_marker(root, harness, session_id, "spawn") {
        eprintln!("fno: spawn mark write failed for {harness} session {session_id}: {err}");
    }
}

/// The three ranks a marker word can carry, lowest first (`Ord` derives the
/// escalation-only compare `write_marker` and `join` both use).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Rank {
    /// Absent, empty/legacy, `command`, or `skill:using-fno` / `prompt:using-fno`.
    Other,
    /// Every other `skill:<name>` / `prompt:<name>`, plus `spawn` and `fno-me`.
    Adopting,
    /// `skill:target` / `prompt:target`, `-lead`, `-blueprint`, `-execute`:
    /// a governed workflow outranks an ordinary adopting skill.
    Governed,
}

const GOVERNED_NAMES: [&str; 4] = ["target", "lead", "blueprint", "execute"];

/// The rank one marker word carries.
fn rank(word: &str) -> Rank {
    match word.split_once(':') {
        Some(("skill" | "prompt", name)) => {
            if name.is_empty() || name == "using-fno" {
                Rank::Other
            } else if GOVERNED_NAMES.contains(&name) {
                Rank::Governed
            } else {
                Rank::Adopting
            }
        }
        _ => {
            if matches!(word, "spawn" | "fno-me") {
                Rank::Adopting
            } else {
                Rank::Other
            }
        }
    }
}

/// The trigger word a join stamps: `spawn` (birth), `fno-me` (the register
/// act), `skill:<name>` / `prompt:<name>` (a deliberate fno carrier naming a
/// skill), or `command` (a bare fno CLI call). Only the law words adopt:
/// user law D2402 names a /fno: skill other than using-fno, or /fno:fno-me -
/// true for both the Adopting and the Governed rank.
fn trigger_is_law(word: &str) -> bool {
    rank(word) != Rank::Other
}

/// Whether this session's join marker carries a Governed word: Target,
/// Lead, Blueprint or Execute named by a skill or a prompt. `tracking::governed`
/// reads this alongside `owner_ladder::role_now`.
pub(crate) fn marker_is_governed(root: &Path, harness: &str, session_id: &str) -> bool {
    let Some(path) = marker_path(root, harness, session_id) else {
        return false;
    };
    std::fs::read_to_string(path)
        .map(|word| rank(word.trim()) == Rank::Governed)
        .unwrap_or(false)
}

/// The law-D2402 read: `Some(trigger word)` only when the session's marker
/// carries a word whose cause adopts - a /fno: skill other than using-fno, a
/// prompt naming one, /fno:fno-me, or spawn birth. Absent, legacy-empty and
/// `command` markers answer None: an unknown cause is not a law cause.
pub fn adoption_trigger(root: &Path, harness: &str, session_id: &str) -> Option<String> {
    let path = marker_path(root, harness, session_id)?;
    let word = std::fs::read_to_string(path).ok()?.trim().to_string();
    trigger_is_law(&word).then_some(word)
}

fn env_set(key: &str) -> bool {
    std::env::var_os(key).is_some_and(|v| !v.is_empty())
}

#[derive(Debug, PartialEq, Eq)]
pub enum JoinOutcome {
    Joined,
    AlreadyJoined,
    /// A spawned worker has its row from the spawn: the marker is the whole act.
    SpawnedWorker,
}

/// The join act: the register `/fno:fno-me` runs, then the marker. Refuses in
/// hook context. The mail-hold register rides only a law trigger (user law
/// D2402): a bare-command or using-fno join writes the marker and mints no
/// row, so a discussion session never holds a worker slot. A law trigger
/// over a non-law marker escalates it, and that escalation is the moment a
/// session whose first fno contact was a bare command adopts.
pub fn join(
    root: &Path,
    harness: &str,
    session_id: &str,
    trigger: &str,
) -> Result<JoinOutcome, String> {
    if env_set(HOOK_CONTEXT_ENV) {
        return Err(format!(
            "{HOOK_CONTEXT_ENV} is set: a hook's fno call never joins its session"
        ));
    }
    marker_path(root, harness, session_id)
        .ok_or_else(|| format!("not a session id: {session_id:?}"))?;
    let new_rank = rank(trigger);
    let existing_rank = marker_path(root, harness, session_id)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| rank(s.trim()))
        .unwrap_or(Rank::Other);
    if is_joined(root, harness, session_id) && new_rank <= existing_rank {
        return Ok(JoinOutcome::AlreadyJoined);
    }
    // The mail-hold register rides only the FIRST rank rise above Other: a
    // later Adopting -> Governed escalation (mail then target) already has
    // its registry row, so it must not register a second time.
    if new_rank != Rank::Other && existing_rank == Rank::Other && !env_set("FNO_AGENT_SELF") {
        crate::mail_cli::hold::register_existing_session(harness, session_id)?;
    }
    write_marker(root, harness, session_id, trigger)?;
    Ok(if env_set("FNO_AGENT_SELF") {
        JoinOutcome::SpawnedWorker
    } else {
        JoinOutcome::Joined
    })
}

/// Whether ANY session on this machine has joined fno: one joined marker
/// anywhere under sessions/<harness>/<sid>/.
fn any_joined(root: &Path) -> bool {
    let Ok(harnesses) = std::fs::read_dir(root.join("sessions")) else {
        return false;
    };
    harnesses.flatten().any(|h| {
        std::fs::read_dir(h.path())
            .map(|sids| {
                sids.flatten()
                    .any(|sid| sid.path().join("joined").is_file())
            })
            .unwrap_or(false)
    })
}

/// A harness hook on a machine where nobody has joined: fno text stays out of
/// the session. Only the install line passes.
pub fn quiet_hook(root: &Path) -> bool {
    env_set(HOOK_CONTEXT_ENV) && !env_set("FNO_AGENT_SELF") && !any_joined(root)
}

/// [`quiet_hook`] for this process. The env read comes first: outside a hook
/// no agents home is resolved.
pub fn quiet_here() -> bool {
    env_set(HOOK_CONTEXT_ENV) && quiet_hook(AgentsHome::from_env().root())
}

/// Claim the one "fno is installed" line. True once per machine, and never
/// after a join.
pub fn claim_install_line(root: &Path) -> bool {
    !env_set("FNO_AGENT_SELF")
        && !any_joined(root)
        && std::fs::create_dir_all(root).is_ok()
        && std::fs::File::create_new(root.join("install-line-shown")).is_ok()
}

/// Whether the using-fno preamble is due: only for a joined session (a
/// spawned worker counts as joined), then once and again after each
/// compaction boundary. `record` stamps it taught.
pub fn preamble_due(
    root: &Path,
    harness: &str,
    session_id: &str,
    transcript: Option<&Path>,
    record: bool,
) -> bool {
    if !is_joined(root, harness, session_id) && !env_set("FNO_AGENT_SELF") {
        return false;
    }
    crate::mail_teach::lesson_due_at(
        root,
        crate::mail_teach::Lesson::UsingFno,
        session_id,
        transcript,
        None,
        record,
    )
}

/// The `--preamble-due` answer. A carrier that fires exactly at a compaction
/// says so with `compacted`: opencode, pi and agy transcripts carry no
/// boundary shape the stamp could read, so any joined session is due there.
pub fn preamble_due_now(
    root: &Path,
    harness: &str,
    session_id: &str,
    transcript: Option<&Path>,
    mark: bool,
    compacted: bool,
) -> bool {
    if !compacted {
        return preamble_due(root, harness, session_id, transcript, mark);
    }
    let joined = is_joined(root, harness, session_id) || env_set("FNO_AGENT_SELF");
    if joined && mark {
        preamble_due(root, harness, session_id, transcript, true);
    }
    joined
}

// ---------------------------------------------------------------------------
// `fno-agent report --kind join --harness <h> --session-id <id>
//      [--trigger <word>] [--check] [--preamble-due [--mark] [--compacted]
//      [--transcript <path>]]`
//
// Without --check it joins (refused in hook context, exit 3). --trigger names
// the join cause the carrier knows: `command` (the default, a bare fno call),
// `spawn`, `fno-me`, `skill:<name>`, `prompt:<name>`. The word is the law
// read's only input, so an old carrier pairing with a new binary stamps the
// non-adopting default: degraded posture is never over-adoption.
// --preamble-due prints `due` when the preamble is due, nothing otherwise;
// with --compacted it is due for any joined session. Rides the report
// action so no command is added.
// ---------------------------------------------------------------------------

pub fn run_join(args: &[String], home: &AgentsHome) -> i32 {
    let mut harness: Option<String> = None;
    let mut session: Option<String> = None;
    let mut transcript: Option<PathBuf> = None;
    let mut trigger = "command".to_string();
    let (mut check, mut due, mut mark, mut compacted) = (false, false, false, false);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let slot = match arg.as_str() {
            "--harness" => &mut harness,
            "--session-id" => &mut session,
            "--transcript" => {
                match it.next() {
                    Some(v) => transcript = Some(PathBuf::from(v)),
                    None => {
                        eprintln!("report --kind join: --transcript needs a value");
                        return 2;
                    }
                }
                continue;
            }
            "--trigger" => {
                match it.next() {
                    Some(v) => trigger = v.clone(),
                    None => {
                        eprintln!("report --kind join: --trigger needs a value");
                        return 2;
                    }
                }
                continue;
            }
            "--check" => {
                check = true;
                continue;
            }
            "--preamble-due" => {
                due = true;
                continue;
            }
            "--mark" => {
                mark = true;
                continue;
            }
            "--compacted" => {
                compacted = true;
                continue;
            }
            other => {
                eprintln!("report --kind join: unexpected argument {other:?}");
                return 2;
            }
        };
        match it.next() {
            Some(v) => *slot = Some(v.clone()),
            None => {
                eprintln!("report --kind join: {arg} needs a value");
                return 2;
            }
        }
    }
    let (Some(harness), Some(session)) = (harness, session) else {
        eprintln!("report --kind join: --harness and --session-id are required");
        return 2;
    };
    let root = home.root();
    if !check {
        match join(root, &harness, &session, &trigger) {
            Ok(JoinOutcome::Joined) => eprintln!(
                "fno: this {harness} session joined fno; skills/using-fno/SKILL.md names both surfaces"
            ),
            Ok(_) => {}
            Err(msg) => {
                eprintln!("report --kind join: {msg}");
                if !due {
                    return 3;
                }
            }
        }
    }
    let due_now = preamble_due_now(
        root,
        &harness,
        &session,
        transcript.as_deref(),
        mark,
        compacted,
    );
    if due && due_now {
        println!("due");
    }
    0
}

#[cfg(test)]
#[path = "join_marker_tests.rs"]
mod tests;
