//! A foreground harness typed into an fno pane proves which pane it runs in,
//! so the session report can bind the registry row there.
//!
//! `FNO_PANE` is inherited by anything a pane process spawns, including a
//! long-lived daemon merely BORN in a pane once. [`from_parts`] tells a real
//! pane-hosted session apart from a stale inherited env: the nearest harness
//! ancestor must not be claude pool machinery
//! ([`crate::spawn_context::session_identity_from_table`] already refuses
//! that), its own parent must be a real process (not a detached shared host,
//! ppid 0 or 1), and no ancestor above that may itself be a harness.

use crate::census::{descendants, ProcRow};
use crate::harness::Harness;
use crate::spawn_context;
use std::collections::BTreeMap;
use std::time::Duration;

/// Mirrors `self_identity::MAX_ANCESTRY_DEPTH` (private there).
const MAX_ANCESTRY_DEPTH: usize = 25;

/// A proven pane claim: the mux session name and pane id a foreground
/// harness is running under right now.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PaneClaim {
    pub session: String,
    pub pane_id: u64,
    /// The harness process in the pane, when the proof saw one.
    #[serde(default)]
    pub pid: Option<u32>,
}

/// True when some process strictly above `parent_pid` is itself a harness:
/// this session is nested inside another harness's pane turn (a Bash tool
/// running `claude -p ...` in the same pane), so the OUTER session owns the
/// pane.
fn nested_in_another_harness(table: &BTreeMap<u32, ProcRow>, parent_pid: u32) -> bool {
    let mut pid = parent_pid;
    for _ in 0..MAX_ANCESTRY_DEPTH {
        let Some(row) = table.get(&pid) else {
            return false;
        };
        if row.ppid == 0 || row.ppid == pid {
            return false;
        }
        let Some(prow) = table.get(&row.ppid) else {
            return false;
        };
        if spawn_context::harness_name_of_command(&prow.command).is_some() {
            return true;
        }
        pid = row.ppid;
    }
    false
}

/// True when `start_pid` runs under OpenCode's background service. OpenCode 2.x
/// runs every terminal's plugin and tool calls in that one server, so an
/// identity env read there names whichever pane started it.
pub(crate) fn in_opencode_service(table: &BTreeMap<u32, ProcRow>, start_pid: u32) -> bool {
    let mut pid = start_pid;
    for _ in 0..MAX_ANCESTRY_DEPTH {
        let Some(row) = table.get(&pid) else {
            return false;
        };
        let has = |word: &str| row.command.split_whitespace().any(|arg| arg == word);
        if spawn_context::harness_name_of_command(&row.command) == Some("opencode")
            && has("serve")
            && has("--service")
        {
            return true;
        }
        if row.ppid == 0 || row.ppid == pid {
            return false;
        }
        pid = row.ppid;
    }
    false
}

/// The pure decision, over an injected env getter and census table (cheaply
/// unit-testable): a claim only when `FNO_PANE` trims to digits only;
/// `FNO_SERVER`, else `FNO_SESSION`, is non-empty (same precedence as the
/// pane-host pin, `hook/session_state.rs`); the ancestry walk names a
/// non-pool-machinery harness; collapsing further ancestors that walk also
/// names as the SAME harness (one launch's own wrapper layers), the topmost
/// one's parent is a real process; and no process above THAT parent is
/// itself a harness.
pub fn from_parts<F: Fn(&str) -> Option<String>>(
    get: F,
    table: &BTreeMap<u32, ProcRow>,
    start_pid: u32,
) -> Option<PaneClaim> {
    let pane_raw = get("FNO_PANE")?;
    let pane_raw = pane_raw.trim();
    if pane_raw.is_empty() || !pane_raw.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let pane_id: u64 = pane_raw.parse().ok()?;

    let session = get("FNO_SERVER")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| get("FNO_SESSION").filter(|s| !s.trim().is_empty()))?;
    if in_opencode_service(table, start_pid) {
        return None;
    }

    let (harness_pid, harness) = spawn_context::session_identity_from_table(table, start_pid)?;

    // Collapse consecutive ancestors the walk also names as this SAME
    // harness: a harness's own wrapper layers are one launch, not nesting.
    let mut collapsed = harness_pid;
    for _ in 0..MAX_ANCESTRY_DEPTH {
        let Some(row) = table.get(&collapsed) else {
            break;
        };
        if row.ppid == 0 || row.ppid == collapsed {
            break;
        }
        let Some(prow) = table.get(&row.ppid) else {
            break;
        };
        if spawn_context::harness_name_of_command(&prow.command) != Some(harness) {
            break;
        }
        collapsed = row.ppid;
    }

    let parent_pid = table.get(&collapsed)?.ppid;
    if parent_pid == 0 || parent_pid == 1 || nested_in_another_harness(table, parent_pid) {
        return None;
    }

    Some(PaneClaim {
        session: session.trim().to_string(),
        pane_id,
        pid: Some(collapsed),
    })
}

/// The ambient wrapper: reads the table only after `FNO_PANE` is present, so
/// a session outside any pane pays no census cost.
pub fn ambient() -> Option<PaneClaim> {
    std::env::var("FNO_PANE")
        .ok()
        .filter(|v| !v.trim().is_empty())?;
    let table = spawn_context::ancestry_table();
    let start_pid = unsafe { libc::getppid() } as u32;
    from_parts(|k| std::env::var(k).ok(), &table, start_pid)
}

/// One keeper-hosted pane's observation: the mux session and pane id a bind
/// would name, the keeper's child pid (the root of that pane's process
/// tree), and the pane's working directory in both recorded forms (the
/// shell's PWD spelling and the resolved one, `/tmp` vs `/private/tmp`;
/// either may be empty).
pub struct PaneRow {
    pub session: String,
    pub pane_id: u64,
    pub child_pid: u32,
    pub cwd: String,
    pub alt_cwd: String,
    /// How long ago an Enter went into the pane; `None` when not asked for.
    pub submit_age: Option<Duration>,
}

/// A turn-start hook runs right behind the Enter that started the turn.
const SUBMIT_WINDOW: Duration = Duration::from_secs(10);
/// Two Enters closer together than this cannot be told apart.
const SUBMIT_MARGIN: Duration = Duration::from_secs(1);

/// The one pane just submitted to, when its Enter stands clear of the rest.
fn just_submitted(mut panes: Vec<(&PaneRow, u32)>) -> Option<(&PaneRow, u32)> {
    panes.retain(|(pane, _)| pane.submit_age.is_some());
    panes.sort_by_key(|(pane, _)| pane.submit_age);
    let first = *panes.first()?;
    let age = first.0.submit_age?;
    let clear = panes
        .get(1)
        .and_then(|(pane, _)| pane.submit_age)
        .is_none_or(|next| next >= age + SUBMIT_MARGIN);
    (age <= SUBMIT_WINDOW && clear).then_some(first)
}

/// The TUI process of `harness` at or under `root`: a command the
/// harness-name reader calls that harness, and not its daemon typed into a
/// pane (see [`is_daemon`]).
fn subtree_tui(table: &[ProcRow], root: u32, harness: &str) -> Option<u32> {
    let mut pids = vec![root];
    pids.extend(descendants(table, root));
    pids.into_iter().find(|pid| {
        table.iter().find(|row| row.pid == *pid).is_some_and(|row| {
            spawn_context::harness_name_of_command(&row.command) == Some(harness)
                && !is_daemon(&row.command, harness)
        })
    })
}

/// True when the first non-flag argument after the binary names the harness's
/// daemon. Only that word counts: a prompt may say "serve" anywhere.
fn is_daemon(command: &str, harness: &str) -> bool {
    let daemon = if harness == "codex" {
        "app-server"
    } else {
        "serve"
    };
    command
        .split_whitespace()
        .skip_while(|arg| {
            !arg.rsplit('/')
                .next()
                .is_some_and(|base| base.starts_with(harness))
        })
        .skip(1)
        .find(|arg| !arg.starts_with('-'))
        == Some(daemon)
}

/// The pane-side decision, over injected keeper rows and a census table.
/// `from_parts` walks UP from the reporter, which can never work for a
/// harness that reports from a per-machine daemon (opencode's `serve`,
/// codex's `app-server`), parented by pid 1. This walks DOWN instead. The
/// panes whose subtree runs that harness's TUI and whose recorded working
/// directory holds `report_cwd` are candidates. For opencode the one just
/// submitted to ([`just_submitted`]) wins, so a new session in a held pane
/// stays there.
/// `claimed` names the panes other live sessions' rows hold: without a fresh
/// Enter the one candidate outside it binds, else the one candidate at all (a
/// new session in a pane whose old row lingers).
/// Anything else refuses, because a silent guess would point the row at the
/// wrong pane. A dead `child_pid` (absent from the table) is never a
/// candidate.
pub fn from_pane_side(
    panes: &[PaneRow],
    table: &[ProcRow],
    report_cwd: &str,
    harness: &str,
    claimed: &[(String, u64)],
) -> Option<PaneClaim> {
    let report_cwd = report_cwd.trim();
    if report_cwd.is_empty() {
        return None;
    }
    let candidates: Vec<(&PaneRow, u32)> = panes
        .iter()
        .filter(|pane| pane.cwd == report_cwd || pane.alt_cwd == report_cwd)
        .filter_map(|pane| Some((pane, subtree_tui(table, pane.child_pid, harness)?)))
        .collect();
    let free: Vec<&(&PaneRow, u32)> = candidates
        .iter()
        .filter(|(pane, _)| {
            !claimed
                .iter()
                .any(|(session, id)| *session == pane.session && *id == pane.pane_id)
        })
        .collect();
    // OpenCode only: it opens a session on an Enter, where a codex turn can
    // start with none.
    let entered = (harness == "opencode")
        .then(|| just_submitted(candidates.clone()))
        .flatten();
    let (pane, tui) = match entered {
        Some(hit) => hit,
        None => match (free.as_slice(), candidates.as_slice()) {
            ([one], _) => **one,
            (_, [one]) => *one,
            ([], _) => return None,
            (some, _) => just_submitted(some.iter().map(|c| **c).collect())?,
        },
    };
    Some(PaneClaim {
        session: pane.session.clone(),
        pane_id: pane.pane_id,
        pid: Some(tui),
    })
}

/// What a guessed (pane-side) claim finds on its pane.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Seat {
    /// The worker spawned there has no session id yet: the report is its own.
    Fill(usize),
    /// A spawned worker there already answers to another session.
    Taken,
    Open,
}

/// How long after its birth an unbound worker row still takes a guessed
/// report. A session opened by hand later must not inherit the worker's row,
/// or its mail would be typed into the worker's pane.
const FILL_WINDOW_SECS: i64 = 60;

/// A pane-side claim rests on harness and cwd only, and one daemon reports for
/// every terminal in that folder. So a guess never puts a second session on a
/// spawned worker's pane, where mail would refuse both.
pub(crate) fn guessed_seat(
    entries: &[crate::state::RegistryEntry],
    claim: &PaneClaim,
    session_id: &str,
) -> Seat {
    let mut unbound = None;
    for (i, e) in entries.iter().enumerate() {
        let on_pane = e
            .mux
            .as_ref()
            .is_some_and(|m| m.session == claim.session && m.pane_id == claim.pane_id);
        if !on_pane
            || e.origin.as_deref() != Some("spawn")
            || !crate::spawn_gate::status_is_liveish(&e.status)
        {
            continue;
        }
        match e.harness_session_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) if id != session_id => return Seat::Taken,
            Some(_) => {}
            None if born_within(&e.created_at, FILL_WINDOW_SECS) => unbound = Some(i),
            None => return Seat::Taken,
        }
    }
    unbound.map_or(Seat::Open, Seat::Fill)
}

fn born_within(created_at: &str, secs: i64) -> bool {
    chrono::DateTime::parse_from_rfc3339(created_at)
        .is_ok_and(|born| (chrono::Utc::now() - born.to_utc()).num_seconds() <= secs)
}

/// The panes that other live sessions' rows hold.
pub(crate) fn claimed_panes(
    entries: &[crate::state::RegistryEntry],
    session_id: &str,
) -> Vec<(String, u64)> {
    entries
        .iter()
        .filter(|e| e.harness_session_id.as_deref() != Some(session_id))
        .filter(|e| crate::spawn_gate::status_is_liveish(&e.status))
        .filter_map(|e| e.mux.as_ref().map(|m| (m.session.clone(), m.pane_id)))
        .collect()
}

/// The join doors' claim: the ancestry proof, else the pane this session's
/// turn start proved, else the pane-side proof for a harness whose tool calls
/// run under its per-machine daemon. Run it before any registry lock: the
/// proofs read the process table.
pub(crate) fn join_claim(harness: &str, session_id: &str, cwd: &str) -> Option<PaneClaim> {
    ambient().or_else(|| {
        daemon_hosted(harness)
            .then(|| remembered(session_id).or_else(|| lookup(harness, session_id, cwd, false)))
            .flatten()
    })
}

/// The claim at a turn start, the one moment an Enter names the pane. It is
/// kept for the doors that run later, when another pane may hold the newest.
pub(crate) fn turn_start_claim(harness: &str, session_id: &str, cwd: &str) -> Option<PaneClaim> {
    ambient().or_else(|| {
        if !daemon_hosted(harness) {
            return None;
        }
        let found = lookup(harness, session_id, cwd, true);
        if let Some(claim) = &found {
            remember(session_id, claim);
        }
        found.or_else(|| remembered(session_id))
    })
}

fn daemon_hosted(harness: &str) -> bool {
    matches!(Harness::parse(harness), Harness::Codex | Harness::Opencode)
}

fn lookup(harness: &str, session_id: &str, cwd: &str, by_submit: bool) -> Option<PaneClaim> {
    let entries = crate::state::load_registry(&crate::paths::AgentsHome::shared_registry_json())
        .ok()?
        .entries;
    let claimed = claimed_panes(&entries, session_id);
    crate::session_report::pane_side_lookup(harness, cwd, &claimed, by_submit)
}

fn claim_path(session_id: &str) -> Option<std::path::PathBuf> {
    let key: String = session_id
        .chars()
        .map(|c| if c == '/' || c == '.' { '_' } else { c })
        .collect();
    Some(crate::hook::session_state::runtime_pin_dir()?.join(format!("claim-{key}")))
}

/// A failed write only costs the later doors their tie-break.
fn remember(session_id: &str, claim: &PaneClaim) {
    if let (Some(path), Ok(json)) = (claim_path(session_id), serde_json::to_vec(claim)) {
        std::fs::write(path, json).ok();
    }
}

/// The remembered claim, while the TUI it named still runs.
pub(crate) fn remembered(session_id: &str) -> Option<PaneClaim> {
    let claim: PaneClaim =
        serde_json::from_slice(&std::fs::read(claim_path(session_id)?).ok()?).ok()?;
    claim
        .pid
        .is_some_and(|pid| crate::agent_lock::pid_is_alive(pid.into()))
        .then_some(claim)
}

/// The join and register doors' bind: a hand session's row takes the pane it
/// proved. Without it the pane carries no row, so its label cannot follow the
/// session's own turn reports. A spawned row's pane stays the keeper's.
pub(crate) fn bind_row(
    entries: &mut [crate::state::RegistryEntry],
    idx: usize,
    claim: Option<&PaneClaim>,
) {
    let Some(claim) = claim else {
        return;
    };
    if entries
        .get(idx)
        .is_none_or(|e| e.origin.as_deref() == Some("spawn"))
    {
        return;
    }
    let moved = bind(entries, idx, claim).is_some();
    let Some(entry) = entries.get_mut(idx) else {
        return;
    };
    // A row with a pane is not a thread row, whatever a dead ref left behind.
    if entry.substrate.as_deref() == Some("thread") {
        entry.substrate = None;
    }
    record_pid(entry, Some(claim), moved);
}

/// Binds `entries[idx]` to `claim`: sets its `mux` and clears `short_id` (the
/// one-live-ref invariant, `state::validate_single_live_ref`) in one write,
/// and clears `mux` on every OTHER non-`spawn` row already on the same
/// claim (a later foreground session takes the pointer from a stale one; a
/// spawned row's mux is never touched). Returns `(old, new)` only when the
/// target row's mux changed, so a repeat report writes nothing new.
pub fn bind(
    entries: &mut [crate::state::RegistryEntry],
    idx: usize,
    claim: &PaneClaim,
) -> Option<(Option<crate::state::MuxRef>, crate::state::MuxRef)> {
    let new_mux = crate::state::MuxRef {
        session: claim.session.clone(),
        pane_id: claim.pane_id,
    };
    if entries[idx].mux.as_ref() == Some(&new_mux) {
        return None;
    }
    let old = entries[idx].mux.clone();
    for (i, entry) in entries.iter_mut().enumerate() {
        if i != idx
            && entry.origin.as_deref() != Some("spawn")
            && entry.mux.as_ref() == Some(&new_mux)
        {
            entry.mux = None;
        }
    }
    entries[idx].mux = Some(new_mux.clone());
    entries[idx].short_id.clear();
    Some((old, new_mux))
}

/// Keep a pane row's recorded process true after a report. A report that
/// moved the row, or arrives while the recorded process is gone, takes the
/// claim's pid with its start time, or clears both when no pid is known. A
/// stale pid would read this live session as dead.
pub(crate) fn record_pid(
    entry: &mut crate::state::RegistryEntry,
    claim: Option<&PaneClaim>,
    moved: bool,
) {
    if entry.mux.is_none() {
        return;
    }
    let gone = entry
        .pid
        .is_some_and(|pid| !crate::daemon::pid_is_ours(pid, entry.pid_start_time));
    if !moved && !gone {
        return;
    }
    let fresh = claim
        .and_then(|claim| claim.pid)
        .and_then(|pid| Some((pid, crate::daemon::process_start_time(pid)?)));
    entry.pid = fresh.map(|(pid, _)| pid);
    entry.pid_start_time = fresh.map(|(_, start)| start);
}

#[cfg(test)]
#[path = "pane_claim_tests.rs"]
mod tests;
