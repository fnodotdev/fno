//! Whether a pane-substrate worker's process actually stopped.
//!
//! Three stop answerers decided "this pane worker stopped" and none asked
//! the process: the reap asked a roster or a worker socket that never held
//! the pane, and `fno agent session rm` killed the row's STORED pane id and read a
//! missing pane as absent - while a server that re-adopts a keeper re-mints
//! pane ids, so the stored id is not an address for a process. One helper
//! answers the question the same way for every caller: verify the row's
//! pid, find the LIVE pane by child pid, kill it, and confirm on ESRCH
//! only. Extracted from daemon.rs under the file-budget gate; `run_mux_pane_kill`
//! and `mux_pane_is_absent` moved with the code that uses them.

use crate::bounded_cmd::{
    output_with_timeout_result, output_with_timeout_stdin, OutputBounded, LOCAL_SECS,
};
use crate::pid::{Pid, SignalResult};
use crate::runtime::mux_client::{round_trip, NoReply};
use crate::state::RegistryEntry;
use fno_proto::{ControlCommand, ServerMsg};
use std::time::Duration;

/// What stopping one pane worker measured: the process is gone and its
/// remaining pane was removed. With no session identity or recorded pid,
/// a known absent pane is sufficient; an unreadable socket never is.
/// `detail` records the evidence and effects behind the result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaneStop {
    pub confirmed: bool,
    pub detail: String,
}

/// One pane a listing read found live: the session that hosts it, its pane
/// id AT READ TIME, and the child pid the keeper holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaneSighting {
    pub session: String,
    pub pane_id: u64,
    pub child_pid: Option<u32>,
}

/// The seams of [`stop_pane_process_confirmed_with`], injectable so a test
/// stages a stale stored pane id, a pid that survives the pane kill, and a
/// missing pid without spawning anything.
pub(crate) struct PaneStopSeams {
    /// Live panes for `Some(session)`, or every session when the row has no
    /// mux ref. A failed listing never proves a pane absent.
    pub pane_lookup: Box<dyn Fn(Option<&str>) -> Result<Vec<PaneSighting>, MuxCallError>>,
    /// Kill one pane. `Ok(true)` removed, `Ok(false)` already absent.
    pub pane_kill: Box<dyn Fn(&str, u64, u32) -> Result<bool, String>>,
    /// The ownership-checked liveness probe that gates every action.
    pub pid_ours: Box<dyn Fn(u32, Option<u64>) -> bool>,
    /// The existence-specific death probe (ESRCH only) - the one
    /// confirmation.
    pub pid_gone: Box<dyn Fn(u32) -> bool>,
    /// The recorded pid's current start time, for the recycled incarnation
    /// check. `None` when unreadable or unsupported.
    pub pid_start: Box<dyn Fn(u32) -> Option<u64>>,
    /// Whether a live process still holds the row's harness session, read
    /// by the row's own harness.
    pub session_holder: Box<dyn Fn(&RegistryEntry) -> SessionHolder>,
    /// Send a signal to a pid; answer whether it was sent.
    pub signal: Box<dyn Fn(u32, i32) -> bool>,
    /// The poll tick. Production sleeps `POLL_TICK_MS`; a test passes a
    /// no-op so the escalation windows run at loop speed.
    pub sleep: Box<dyn Fn(u64)>,
}

/// Post-kill poll budget: 50 ticks x 100 ms (5 s), then the SIGTERM window
/// 50 x 100 ms (5 s), then the SIGKILL window 20 x 100 ms (2 s) - the
/// escalation shape `stop_worker_confirmed_for_home` uses for socket-held
/// workers.
const KILL_POLL_TICKS: usize = 50;
const TERM_POLL_TICKS: usize = 50;
const KILL9_POLL_TICKS: usize = 20;
const POLL_TICK_MS: u64 = 100;

/// The production seam set, built ONCE so the real stop and the dry-run
/// precheck can never drift into reading two different worlds.
fn production_seams() -> PaneStopSeams {
    PaneStopSeams {
        pane_lookup: Box::new(pane_list_checked),
        pane_kill: Box::new(run_mux_pane_kill),
        pid_ours: Box::new(crate::daemon::pid_is_ours),
        pid_gone: Box::new(crate::daemon::pid_is_gone),
        pid_start: Box::new(crate::daemon::process_start_time),
        session_holder: Box::new(session_holder_live),
        signal: Box::new(signal_pid),
        sleep: Box::new(|ms| std::thread::sleep(Duration::from_millis(ms))),
    }
}

/// The production entry point: stop a pane row's process through the real
/// pane listing, the real pane kill, and the real pid probes.
pub(crate) fn stop_pane_process_confirmed(e: &RegistryEntry) -> PaneStop {
    stop_pane_process_confirmed_with(e, &production_seams())
}

/// A headless one-shot row is never a pane row, whoever minted it and
/// whatever stale mux ref it carries: the one-shot contract ends the run,
/// so the stop arm has nothing to prove and rm retires it without --force.
pub(crate) fn requires_pane_stop(e: &RegistryEntry) -> bool {
    !e.is_headless_once()
        && (e.substrate.as_deref() == Some("pane")
            || (e.substrate.is_none()
                && e.mux.is_some()
                && e.harness_session_id.as_deref().is_none_or(str::is_empty)))
}

/// The one pane-stop body, shared by the reap and `fno agent session rm`. Resolves
/// the process to end once, then requires both its death and removal of
/// any pane still hosting that child.
pub(crate) fn stop_pane_process_confirmed_with(
    e: &RegistryEntry,
    seams: &PaneStopSeams,
) -> PaneStop {
    match resolve_stop_target(e, seams) {
        StopTarget::Stopped(detail) => match stopped_pane_cleanup(e, seams) {
            Ok(pane) => PaneStop {
                confirmed: true,
                detail: pane.map_or(detail.clone(), |pane| format!("{detail}; {pane}")),
            },
            Err(pane) => PaneStop {
                confirmed: false,
                detail: format!("{detail}; {pane}"),
            },
        },
        StopTarget::Refuse(detail)
            if e.harness_session_id.as_deref().is_none_or(str::is_empty)
                && e.mux.is_some()
                && (e.pid.is_some_and(|pid| (seams.pid_gone)(pid))
                    || (e.status == crate::AgentStatus::Exited && e.exited_at.is_some())) =>
        {
            match stopped_pane_cleanup(e, seams) {
                Ok(Some(pane)) => PaneStop {
                    confirmed: true,
                    detail: pane,
                },
                outcome => PaneStop {
                    confirmed: false,
                    detail: outcome
                        .err()
                        .map_or(detail.clone(), |pane| format!("{detail}; {pane}")),
                },
            }
        }
        StopTarget::Refuse(detail) => PaneStop {
            confirmed: false,
            detail,
        },
        StopTarget::Kill(t) => kill_target_confirmed(t, e, seams),
    }
}

/// A mux read or call that failed, carrying the command's own words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MuxCallError(pub String);

impl std::fmt::Display for MuxCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for MuxCallError {
    fn from(detail: &str) -> Self {
        Self(detail.to_string())
    }
}

impl From<String> for MuxCallError {
    fn from(detail: String) -> Self {
        Self(detail)
    }
}

impl From<MuxCallError> for String {
    fn from(error: MuxCallError) -> Self {
        error.0
    }
}

fn stopped_pane_cleanup(
    e: &RegistryEntry,
    seams: &PaneStopSeams,
) -> Result<Option<String>, MuxCallError> {
    let panes = (seams.pane_lookup)(e.mux.as_ref().map(|m| m.session.as_str()))?;
    let owned: Vec<&PaneSighting> = match e.pid {
        Some(pid) if (seams.pid_gone)(pid) => panes
            .iter()
            .filter(|pane| pane.child_pid == Some(pid))
            .collect(),
        Some(_) => Vec::new(),
        None => match e.mux.as_ref() {
            Some(mux) => match panes
                .iter()
                .find(|p| p.session == mux.session && p.pane_id == mux.pane_id)
            {
                None => {
                    return Ok(Some(format!(
                        "pane {}:{} already absent",
                        mux.session, mux.pane_id
                    )))
                }
                Some(pane) if pane.child_pid.is_some_and(|pid| (seams.pid_gone)(pid)) => vec![pane],
                Some(_) => {
                    return Err(format!(
                    "pane {}:{} has no proven-dead child; refusing to remove a possible successor",
                    mux.session, mux.pane_id
                )
                    .into())
                }
            },
            None => Vec::new(),
        },
    };
    let mut details = Vec::new();
    for pane in owned {
        let pid = pane.child_pid.expect("owned panes name a dead child");
        // A stored coordinate may now belong to a successor; only the
        // freshly listed dead child is permission to remove this pane.
        if !(seams.pid_gone)(pid) {
            return Err(format!(
                "pane {}:{} child {pid} no longer reads dead",
                pane.session, pane.pane_id
            )
            .into());
        }
        let removed = (seams.pane_kill)(&pane.session, pane.pane_id, pid).map_err(|err| {
            format!(
                "pane {}:{} (child {pid}) removal failed: {err}",
                pane.session, pane.pane_id
            )
        })?;
        details.push(format!(
            "pane {}:{} (child {pid}) {}",
            pane.session,
            pane.pane_id,
            if removed { "removed" } else { "already absent" }
        ));
    }
    Ok((!details.is_empty()).then(|| details.join("; ")))
}

/// The one process a stop may end, resolved once so the dry-run precheck
/// and the real stop can never answer from two different worlds.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StopTarget {
    /// The harness session is already stopped; the string is the evidence.
    Stopped(String),
    /// A pid must end: `pid` to kill, `start` the incarnation check rides
    /// on, `found` naming how the pid was found when it is not the row's
    /// own recorded pid.
    Kill(KillTarget),
    /// Nothing can be proven. Holds the row; the string is the refusal.
    Refuse(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KillTarget {
    pid: u32,
    start: Option<u64>,
    found: Option<String>,
    /// An open-file holder carries no start-time proof, so the signal
    /// escalation may not reach it directly: its pane kill (or a confirmed
    /// death) is the whole case. The row's own pid keeps today's path.
    require_pane: bool,
}

/// Resolve what one pane stop must end. Rules, in order: the row's own
/// recorded pid when it is live and provably ours; the harness holder when
/// the pid is gone, recycled, or never recorded - the sweep wipes pid and
/// pid_start_time when it writes Exited, so a swept pane row carries none
/// and the holder read is the only witness left.
fn resolve_stop_target(e: &RegistryEntry, seams: &PaneStopSeams) -> StopTarget {
    let Some(pid) = e.pid else {
        // A pid-less row is a proven stop only when the sweep itself
        // proved the row's process dead; anything else is a gap no probe
        // recorded. The footnote reader is its own proof: its NotHeld is the
        // session's own heartbeat pid probed gone.
        let proven = (e.status == crate::AgentStatus::Exited && e.exited_at.is_some())
            || e.harness_name() == "footnote";
        return ask_holder(e, seams, "pane row carries no verified pid", proven);
    };
    if (seams.pid_gone)(pid) {
        return ask_holder(e, seams, &format!("pid {pid} is gone (ESRCH)"), true);
    }
    if let (Some(rec), Some(now)) = (e.pid_start_time, (seams.pid_start)(pid)) {
        if rec != now {
            return ask_holder(
                e,
                seams,
                &format!("pid {pid} was recycled (start time {now} != recorded {rec})"),
                true,
            );
        }
    }
    if (seams.pid_ours)(pid, e.pid_start_time) {
        return StopTarget::Kill(KillTarget {
            pid,
            start: e.pid_start_time,
            found: None,
            require_pane: false,
        });
    }
    StopTarget::Refuse(format!(
        "pid {pid} is alive and not provably ours (unsignalable, or its start time is \
         unreadable); the stop cannot be proven"
    ))
}

/// Map the harness-holder answer onto a stop target. `fact` spells the pid
/// fact; `history_proven` says the row's recorded process is already proven
/// dead (probed gone, recycled past doubt, or swept to Exited with a stamp).
fn ask_holder(
    e: &RegistryEntry,
    seams: &PaneStopSeams,
    fact: &str,
    history_proven: bool,
) -> StopTarget {
    match (seams.session_holder)(e) {
        SessionHolder::NotHeld(why) => {
            if history_proven {
                StopTarget::Stopped(format!("{fact}; {why}"))
            } else {
                StopTarget::Refuse(format!(
                    "{fact} and no exit is recorded; {why}; the stop cannot be proven"
                ))
            }
        }
        SessionHolder::Held {
            pid: Some(holder),
            proven,
            why,
        } => {
            // An unproven holder (an open-file read) is signalled only
            // through a live pane that hosts it: the pane kill is what
            // proves the pid is ours, because a bare open-file holder can
            // be a shared host process.
            if !proven {
                let panes = match (seams.pane_lookup)(e.mux.as_ref().map(|m| m.session.as_str())) {
                    Ok(panes) => panes,
                    Err(detail) => return StopTarget::Refuse(format!("{fact}; {why}; {detail}")),
                };
                let hosted = panes.iter().any(|p| p.child_pid == Some(holder));
                if !hosted {
                    return StopTarget::Refuse(format!(
                        "{fact}; {why}, and no live pane hosts pid {holder}. A holder read from \
                         an open file carries no start-time proof and can be a shared host \
                         process, so it is never signalled"
                    ));
                }
            }
            StopTarget::Kill(KillTarget {
                pid: holder,
                start: (seams.pid_start)(holder),
                found: Some(why),
                require_pane: !proven,
            })
        }
        SessionHolder::Held { pid: None, why, .. } => StopTarget::Refuse(format!(
            "{fact} but {why}; the session outlived the row's process"
        )),
        SessionHolder::Unmeasured(why) => StopTarget::Refuse(format!(
            "{fact}; {why}; the pid evidence alone does not prove the harness session stopped"
        )),
    }
}

/// The kill steps, run against the resolved target pid: find the live pane
/// by child pid, kill it, poll, escalate, and confirm on ESRCH only.
fn kill_target_confirmed(t: KillTarget, e: &RegistryEntry, seams: &PaneStopSeams) -> PaneStop {
    let pid = t.pid;
    let mut ran: Vec<String> = Vec::new();
    // When the pid is not the row's own record, how it was found leads.
    if let Some(found) = &t.found {
        ran.push(found.clone());
    }
    // 2. Find the live pane by child pid. Never address the stored
    //    mux.pane_id alone: the server re-mints pane ids when it re-adopts a
    //    keeper, and the cascade that trusted the stored id killed a stale
    //    id and read the missing pane as absent.
    let sightings = match (seams.pane_lookup)(e.mux.as_ref().map(|m| m.session.as_str())) {
        Ok(panes) => panes,
        Err(detail) => {
            return PaneStop {
                confirmed: false,
                detail: detail.into(),
            }
        }
    };
    let pane_hosts = sightings.iter().any(|p| p.child_pid == Some(pid));
    let mut pane_killed = false;
    let mut pane_failed = false;
    match sightings.iter().find(|p| p.child_pid == Some(pid)) {
        Some(pane) => match (seams.pane_kill)(&pane.session, pane.pane_id, pid) {
            Ok(true) => {
                pane_killed = true;
                ran.push(format!(
                    "pane {}:{} (child {pid}) killed",
                    pane.session, pane.pane_id
                ));
            }
            Ok(false) => {
                ran.push(format!(
                    "pane {}:{} (child {pid}) already absent",
                    pane.session, pane.pane_id
                ));
            }
            Err(err) => {
                pane_failed = true;
                ran.push(format!(
                    "pane {}:{} (child {pid}) kill failed: {err}",
                    pane.session, pane.pane_id
                ));
            }
        },
        None => {
            // A keeper can hold the child with no pane at all (a server
            // restart between listing and kill). The pid is still ours; the
            // escalation reaches it directly.
            match &e.mux {
                Some(mux) => ran.push(format!(
                    "no live pane hosts pid {pid} (stored {}:{} is stale or re-minted)",
                    mux.session, mux.pane_id
                )),
                None => ran.push(format!("no live pane hosts pid {pid}")),
            }
        }
    }
    // 3. Poll for death after the pane kill.
    if poll_gone(seams, pid, KILL_POLL_TICKS) {
        return stopped(ran, pid, !pane_failed);
    }
    // 4. Escalate while the pid lives, re-checking ownership before every
    //    signal: a recycled pid is never ours to signal. An open-file
    //    holder never reaches the signal directly: its pane proof is the
    //    kill itself, so a pane that vanished between resolve and kill
    //    holds the row for a retry instead of gambling on a host process.
    if t.require_pane && !pane_killed {
        return PaneStop {
            confirmed: false,
            detail: format!(
                "{}; pid {pid} outlived its pane, and an open-file holder is never \
                 signalled without the pane kill as its proof",
                ran.join("; ")
            ),
        };
    }
    // A pid whose incarnation is unproven - no recorded start time and no
    // live pane hosting it - is never signalled: guessing costs someone
    // else's process (mirrors stop_claude_pid_confirmed).
    if !pane_hosts && t.start.is_none() {
        return PaneStop {
            confirmed: false,
            detail: format!(
                "{}; pid {pid} has no recorded start time and no live pane hosts it; \
                 refusing to signal a pid whose incarnation cannot be proven",
                ran.join("; ")
            ),
        };
    }
    if (seams.pid_ours)(pid, t.start) && (seams.signal)(pid, libc::SIGTERM) {
        ran.push(format!("SIGTERM sent to {pid}"));
        if poll_gone(seams, pid, TERM_POLL_TICKS) {
            return stopped(ran, pid, !pane_failed);
        }
    }
    if (seams.pid_ours)(pid, t.start) && (seams.signal)(pid, libc::SIGKILL) {
        ran.push(format!("SIGKILL sent to {pid}"));
        if poll_gone(seams, pid, KILL9_POLL_TICKS) {
            return stopped(ran, pid, !pane_failed);
        }
    }
    // 5. Only ESRCH confirms; anything else holds the caller's row.
    PaneStop {
        confirmed: false,
        detail: format!("{}; pid {pid} still alive", ran.join("; ")),
    }
}

fn stopped(ran: Vec<String>, pid: u32, pane_removed: bool) -> PaneStop {
    PaneStop {
        confirmed: pane_removed,
        detail: format!("{}; pid {pid} gone", ran.join("; ")),
    }
}

fn poll_gone(seams: &PaneStopSeams, pid: u32, ticks: usize) -> bool {
    for _ in 0..ticks {
        if (seams.pid_gone)(pid) {
            return true;
        }
        (seams.sleep)(POLL_TICK_MS);
    }
    (seams.pid_gone)(pid)
}

/// The verdict a pane stop's precheck reaches before any pane kill or
/// signal. `pid_is_ours` fuses three different facts into one
/// `false` - gone, recycled, foreign - and the fused refusal made a gone
/// pid unreapable: the reaper waited to prove a stop it could no longer
/// observe. The classifier separates them and consults the harness's own
/// reader before declaring anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanePrecheck {
    /// The recorded process no longer runs AND the harness's own reader
    /// finds no live holder of the session.
    AlreadyStopped(String),
    /// The recorded pid is running and ours: a real stop must kill it.
    NeedsKill,
    /// Nothing can be proven. Holds the row; the string is the refusal.
    Unprovable(String),
}

/// Whether a live process still holds the row's harness session, answered
/// by the row's OWN harness reader. The claude roster cannot see a
/// codex row by construction, and absence from any roster is never death,
/// so the reader resolves the harness first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SessionHolder {
    /// A live process holds the session. `pid` is the process a signal can
    /// end, or None when a signal is not how it stops (a claude bg job
    /// stops through claude, or two holders disagree on which pid).
    /// `proven` is true when the reader matched that process's start to
    /// the session, not only an open file.
    Held {
        pid: Option<u32>,
        proven: bool,
        why: String,
    },
    /// The harness's own reader found no live holder; the string is the
    /// evidence.
    NotHeld(String),
    /// The reader could not answer. Never read as NotHeld.
    Unmeasured(String),
}

/// One `lsof` read of one rollout path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LsofRead {
    /// `p<pid>` lines seen for the path.
    Held(Vec<u32>),
    /// Exit 1, empty stdout, empty stderr: no process holds the file.
    Empty,
    /// A spawn failure, any other exit, or any stderr text.
    Failed(String),
}

/// The one pane-stop precheck, shared by the real stop, the reap dry run,
/// `fno agent session rm`, and the merge trigger. A map of [`resolve_stop_target`],
/// so a dry run can never answer differently from the real stop.
pub(crate) fn precheck_pane_stop_with(e: &RegistryEntry, seams: &PaneStopSeams) -> PanePrecheck {
    match resolve_stop_target(e, seams) {
        StopTarget::Stopped(detail) => PanePrecheck::AlreadyStopped(detail),
        StopTarget::Kill(_) => PanePrecheck::NeedsKill,
        StopTarget::Refuse(detail) => PanePrecheck::Unprovable(detail),
    }
}

/// The production seams of [`precheck_pane_stop_with`].
pub(crate) fn precheck_pane_stop(e: &RegistryEntry) -> PanePrecheck {
    precheck_pane_stop_with(e, &production_seams())
}

/// One `lsof -F p` read of one rollout path. `-w` drops the mount warnings a
/// Linux user always gets (a real error on the path still prints); `-nP` skips
/// name lookups that outlast the restore budget.
fn lsof_holders(path: &std::path::Path) -> LsofRead {
    let Ok(output) = std::process::Command::new("lsof")
        .args(["-w", "-nP", "-F", "p", "--"])
        .arg(path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output_bounded(LOCAL_SECS)
    else {
        return LsofRead::Failed("lsof failed to start".into());
    };
    lsof_read(output.status.code(), &output.stdout, &output.stderr)
}

/// The exit-to-answer mapping of [`lsof_holders`].
fn lsof_read(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> LsofRead {
    if code != Some(0) {
        let stderr = String::from_utf8_lossy(stderr);
        if code == Some(1) && stdout.is_empty() && stderr.trim().is_empty() {
            return LsofRead::Empty;
        }
        return LsofRead::Failed(format!(
            "lsof exited {}: {}",
            code.unwrap_or(-1),
            stderr.trim()
        ));
    }
    let stdout = String::from_utf8_lossy(stdout);
    let pids: Vec<u32> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix('p'))
        .filter_map(|p| p.parse().ok())
        .collect();
    if pids.is_empty() {
        LsofRead::Failed("lsof answered but named no holder pid".into())
    } else {
        LsofRead::Held(pids)
    }
}

/// The output-to-answer mapping for the codex rollout holder read, pure so
/// every branch is testable without a subprocess.
fn holder_from_lsof(reads: &[(std::path::PathBuf, LsofRead)]) -> SessionHolder {
    for (path, read) in reads {
        if let LsofRead::Held(pids) = read {
            let file = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            // One holder names a signalable pid; two or more name none -
            // an open-file read carries no start-time proof, and signalling
            // a shared host process by guess is the failure this shape
            // prevents.
            let names = pids
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let (subject, command) = if pids.len() == 1 {
                (format!("pid {names}"), "holds")
            } else {
                (format!("pids {names}"), "hold")
            };
            return SessionHolder::Held {
                pid: pids.first().copied().filter(|_| pids.len() == 1),
                proven: false,
                why: format!("{subject} {command} codex rollout {file}"),
            };
        }
    }
    for (path, read) in reads {
        if let LsofRead::Failed(detail) = read {
            let _ = path;
            return SessionHolder::Unmeasured(format!("lsof could not answer: {detail}"));
        }
    }
    let file = reads
        .first()
        .and_then(|(path, _)| path.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    SessionHolder::NotHeld(format!("no live process holds codex rollout {file}"))
}

/// Who holds the rollout file of codex session `sid` open. A codex server
/// keeps it open for as long as it has the thread loaded.
pub(crate) fn codex_rollout_holder(sid: &str) -> SessionHolder {
    let mut index = crate::gc_inventory::HarnessStoreIndex::default();
    let paths = match index.matches_id("codex", sid) {
        Some(paths) if !paths.is_empty() => paths,
        _ => {
            return SessionHolder::Unmeasured(format!("no codex rollout located for session {sid}"))
        }
    };
    let reads: Vec<(std::path::PathBuf, LsofRead)> = paths
        .iter()
        .map(|path| (path.clone(), lsof_holders(path)))
        .collect();
    holder_from_lsof(&reads)
}

/// True when `lsof` lists open files of `pid`. A process with no listing at
/// all would otherwise read as holding nothing. Neither asks nor signals it.
/// No `-w` here: without it Linux lsof also lists the rows it cannot read, so
/// another user's server still reads as listed. A normal other user cannot
/// write this session's rollout, so that server is no second writer.
pub(crate) fn open_files_readable(pid: u32) -> bool {
    std::process::Command::new("lsof")
        .args(["-nP", "-a", "-p", &pid.to_string(), "-F", "n"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output_bounded(LOCAL_SECS)
        .is_ok_and(|o| o.status.success() && names_a_path(&o.stdout))
}

/// True when `lsof -F n` output holds a path row, an unreadable one included.
fn names_a_path(stdout: &[u8]) -> bool {
    stdout.split(|b| *b == b'\n').any(|l| l.starts_with(b"n/"))
}

/// Whether a live process still holds the row's harness session, answered
/// by the row's own harness. Reached only for pane rows whose pid
/// already reads gone or recycled, so the hot path spawns nothing new.
fn session_holder_live(e: &RegistryEntry) -> SessionHolder {
    match e.harness_name() {
        "codex" => codex_rollout_holder(e.harness_session_id.as_deref().unwrap_or("")),
        "claude" => {
            // Claude's own per-process records answer for interactive
            // sessions the bg-only roster cannot see; the roster read
            // stays as the fallback for rows the records cannot answer.
            let sid = e.harness_session_id.as_deref().unwrap_or("");
            let answer = crate::claude_sessions::session_record_holder(
                &crate::claude_ask::ClaudeHome::from_env().sessions_dirs(),
                sid,
                &|pid| crate::claims::process_create_time_ms(pid as i32),
            );
            match answer {
                SessionHolder::Unmeasured(why) => {
                    let snapshot = crate::claude_roster::read_all_agents_union_fresh();
                    match crate::daemon::row_death_reason(e, &snapshot) {
                        Some(reason) => SessionHolder::NotHeld(reason),
                        None => SessionHolder::Unmeasured(format!(
                            "{why}; claude roster shows no terminal state and no dead pid for this session"
                        )),
                    }
                }
                answer => answer,
            }
        }
        "footnote" => {
            let sid = e.harness_session_id.as_deref().unwrap_or("");
            let root = crate::footnote_harness::transcript::sessions_root();
            let record = crate::footnote_harness::transcript::find_session_dir(&root, sid)
                .map(|dir| crate::footnote_harness::transcript::transcript_file(&dir, sid));
            let beat = record
                .as_deref()
                .and_then(crate::footnote_harness::transcript::newest_heartbeat);
            let now = crate::daemon::now_epoch_secs().max(0) as u64;
            footnote_holder(sid, beat, now, &crate::daemon::pid_is_gone)
        }
        other => {
            let probe = crate::truth_probe::family1_truth_probe(&crate::gc::row_handle(e));
            let age = probe.and_then(|p| {
                p.last_activity_age_s
                    .map(|a| (a as i64, p.last_activity_basis))
            });
            quiet_session_holder(other, age)
        }
    }
}

/// A harness with no process reader (opencode, pi, agy, ...) answers from
/// its transcript age. Only [`ask_holder`] with the row's process already
/// proven dead turns this NotHeld into a stop, so a quiet store alone never
/// retires a live row.
fn quiet_session_holder(harness: &str, age: Option<(i64, Option<String>)>) -> SessionHolder {
    let window = crate::session_truth::TRANSCRIPT_EVIDENCE_S;
    match age {
        None => SessionHolder::Unmeasured(format!(
            "no session-holder reader for harness {harness} and no transcript age"
        )),
        Some((age, basis)) => {
            let basis = basis.unwrap_or_else(|| "transcript".into());
            if age > window {
                SessionHolder::NotHeld(format!(
                    "harness {harness} session quiet {age}s ({basis}), past the {window}s window"
                ))
            } else {
                SessionHolder::Held {
                    pid: None,
                    proven: false,
                    why: format!("harness {harness} session wrote {age}s ago ({basis})"),
                }
            }
        }
    }
}

/// The footnote harness answers from its own record: a live session writes
/// a heartbeat every 30 s and names its pid in it. A stale heartbeat whose
/// pid reads gone (ESRCH) proves the session ended; a fresh one names the
/// holder, unproven, so only a pane that hosts it is ever signalled.
fn footnote_holder(
    sid: &str,
    beat: Option<(u64, Option<u32>)>,
    now: u64,
    pid_gone: &dyn Fn(u32) -> bool,
) -> SessionHolder {
    let Some((at, pid)) = beat else {
        return SessionHolder::Unmeasured(format!(
            "no footnote heartbeat located for session {sid}"
        ));
    };
    let age = now.saturating_sub(at);
    let Some(pid) = pid else {
        return SessionHolder::Unmeasured(format!("footnote heartbeat {age}s old names no pid"));
    };
    if age < crate::footnote_transcript::HEARTBEAT_STALE_SECS {
        return SessionHolder::Held {
            pid: Some(pid),
            proven: false,
            why: format!("footnote heartbeat {age}s old names pid {pid}"),
        };
    }
    if pid_gone(pid) {
        SessionHolder::NotHeld(format!(
            "footnote heartbeat stale {age}s and its pid {pid} is gone"
        ))
    } else {
        SessionHolder::Unmeasured(format!(
            "footnote heartbeat stale {age}s but pid {pid} still answers"
        ))
    }
}

/// The rm handler's pane-arm mapping: `pane_removed` follows `confirmed`,
/// and the stop's own measurement is the printed reason in every branch.
/// On a confirmed stop the detail rides BESIDE the outcome (`Removed`
/// carries no reason of its own); on an unconfirmed stop the detail IS the
/// failure reason - without `--force` rm refuses on it, with `--force` the
/// row drops and the audit line records which teardown effect failed.
pub(crate) fn rm_pane_outcome(stop: &PaneStop) -> (crate::daemon::CascadeOutcome, Option<String>) {
    if stop.confirmed {
        (
            crate::daemon::CascadeOutcome::Removed,
            Some(stop.detail.clone()),
        )
    } else {
        (
            crate::daemon::CascadeOutcome::Failed(stop.detail.clone()),
            None,
        )
    }
}

fn signal_pid(pid: u32, sig: i32) -> bool {
    Pid::new(pid).is_some_and(|p| matches!(p.signal(sig), SignalResult::Sent))
}

/// What one `fno` invocation answered.
pub(crate) struct FnoRun {
    pub ok: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

/// The ONE door out of this crate into the `fno` CLI for a read that
/// answers and exits. `fno` is a dev-only link here, so a direct call is not
/// available and the shellout is the only lane. Keeping it in one place is
/// what the Rust/Python seam ratchet measures, and what lets a future
/// in-process path replace every caller at once.
///
/// A launch failure is an Err. A nonzero exit is `ok: false` with the
/// stderr, because several callers treat "the command refused" as data rather
/// than as a failure of their own.
pub(crate) fn run_fno(args: &[&str]) -> Result<FnoRun, String> {
    run_fno_with(args, None)
        .map_err(|error| format!("fno {} failed to start: {error}", args.join(" ")))
}

/// The `fno` that [`run_fno`] starts, for a pane that must start the same one.
pub(crate) fn fno_program() -> std::ffi::OsString {
    crate::scrape::fno_bin()
}

/// [`run_fno`], with `input` on stdin.
pub(crate) fn run_fno_with(args: &[&str], input: Option<&str>) -> std::io::Result<FnoRun> {
    let mut cmd = std::process::Command::new(fno_program());
    cmd.args(args);
    let output = match input {
        Some(input) => output_with_timeout_stdin(cmd, LOCAL_SECS, input),
        None => output_with_timeout_result(cmd, LOCAL_SECS),
    }?;
    Ok(FnoRun {
        ok: output.status.success(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        stdout: output.stdout,
    })
}

/// The converter's best-effort listing; stop callers use the checked read.
pub(crate) fn pane_list(session: Option<&str>) -> Vec<PaneSighting> {
    lookup_sessions(session)
        .into_iter()
        .filter_map(|s| pane_list_for_session(&s).ok())
        .flatten()
        .collect()
}

fn lookup_sessions(session: Option<&str>) -> Vec<String> {
    match session {
        Some(s) => vec![s.to_string()],
        None => mux_session_names(),
    }
}

fn pane_list_checked(session: Option<&str>) -> Result<Vec<PaneSighting>, MuxCallError> {
    let mut found = Vec::new();
    for session in lookup_sessions(session) {
        found.extend(pane_list_for_session(&session)?);
    }
    Ok(found)
}

fn pane_list_for_session(session: &str) -> Result<Vec<PaneSighting>, MuxCallError> {
    Ok(listed_panes(session)?
        .into_iter()
        .map(|pane| PaneSighting {
            session: session.to_string(),
            pane_id: pane.pane_id,
            child_pid: pane.child_pid,
        })
        .collect())
}

/// One `pane ls` row, as far as a stop reads it.
pub(crate) struct ListedPane {
    pub pane_id: u64,
    pub child_pid: Option<u32>,
    pub fno_id: Option<String>,
}

/// One session's panes. A session with no listening server hosts none; a server
/// that does not answer is an error, never an empty listing.
pub(crate) fn listed_panes(session: &str) -> Result<Vec<ListedPane>, MuxCallError> {
    let why = match round_trip(Some(session), ControlCommand::PaneLs) {
        Ok(ServerMsg::PaneList { panes }) => {
            return Ok(panes
                .into_iter()
                .map(|pane| ListedPane {
                    pane_id: pane.pane_id,
                    child_pid: pane.child_pid,
                    fno_id: pane.fno_id,
                })
                .collect())
        }
        Err(NoReply::NoServer) => return Ok(Vec::new()),
        Ok(ServerMsg::Err { msg, .. }) => msg,
        Ok(_) | Err(NoReply::Unanswered) => "the mux server did not answer".to_string(),
    };
    Err(format!("pane listing for {session} failed: {why}").into())
}

/// Session names for the all-sessions listing: the `*.sock` stems of the mux
/// dir (`FNO_MUX_DIR`, else the state root's `mux/`). Mirrors the client's
/// own session enumeration; an unreadable dir answers empty.
fn mux_session_names() -> Vec<String> {
    let dir = match std::env::var_os("FNO_MUX_DIR") {
        Some(d) => std::path::PathBuf::from(d),
        None => match crate::paths::AgentsHome::from_env_opt() {
            Some(home) => home
                .root()
                .parent()
                .map(|root| root.join("mux"))
                .unwrap_or_default(),
            None => return Vec::new(),
        },
    };
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().extension().map(|x| x == "sock").unwrap_or(false))
                .filter_map(|e| {
                    e.path()
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names.dedup();
    names
}

/// Kill one pane through the `fno` CLI, tolerating an already-absent pane.
/// Moved from daemon.rs with the callers that share it. `Ok(false)` is the
/// absent-pane word, never a death verdict: the caller confirms on the pid,
/// not on the pane.
fn run_mux_pane_kill(session: &str, pane_id: u64, child_pid: u32) -> Result<bool, String> {
    let pane_id = pane_id.to_string();
    use crate::bounded_cmd::OutputBounded;
    // `fno mux` can start a mux server that keeps the pipes: they get one
    // second after the exit, and a kill that exited 0 is done.
    let output = fno_proto::capture::settled(
        std::process::Command::new(crate::scrape::fno_bin())
            .args(["mux", "pane", "kill", "--server", session, &pane_id])
            .args(["--expect-child-pid", &child_pid.to_string()])
            .output_bounded_after(
                crate::daemon::CASCADE_TIMEOUT.as_secs(),
                Duration::from_secs(1),
            ),
    )
    .map_err(|error| format!("mux pane kill failed to run: {error}"))?;
    if output.status.success() {
        return Ok(true);
    }
    let Some(code) = output.status.code() else {
        return Err("mux pane kill timed out".into());
    };
    let detail = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    if mux_pane_is_absent(&detail) {
        return Ok(false);
    }
    Err(format!("mux pane kill exited {code}: {}", detail.trim()))
}

/// The absence vocabulary the kill cascade and the pane probe both trust.
pub(crate) fn mux_pane_is_absent(detail: &str) -> bool {
    let detail = detail.to_ascii_lowercase();
    detail.contains("no such pane")
        || detail.contains("no live pane owns")
        || (detail.contains("cannot reach session")
            && (detail.contains("no such file or directory")
                || detail.contains("connection refused")))
}

#[cfg(test)]
#[path = "pane_stop_tests.rs"]
mod tests;
