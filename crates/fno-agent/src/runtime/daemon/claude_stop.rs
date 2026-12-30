//! The claude arm of the stop command: `stop_claude`, its no-transport-id pid
//! escalation, and the ownership proof every signal in this module rests on.
//! Claude is shellout-managed (LD8): there is no worker PTY to signal, so the
//! daemon shells out to the claude supervisor's `stop` on the agent's short id
//! and marks the registry row exited on success. A stop exit is a receipt, not
//! a proof: the process set comes from claude's own daemon roster and any
//! survivor is ended here, so a live worker is never reported stopped. Moved
//! out of `daemon.rs` for the file budget, beside `rm_teardown`.

use crate::pid::Pid;
use serde_json::json;
use std::time::{Duration, Instant};

use super::blocking_bound::off_executor;
use super::{
    now_rfc3339_like, pid_gone_within, pid_is_ours, process_start_time, state_error_code,
    update_registry_offloaded, Ctx, Request, Response,
};
use crate::claude_roster::ClaudeRoster;
use crate::harness::Harness;
use crate::protocol::ErrorCode;
use crate::state::{self, RegistryEntry};
use crate::AgentStatus;

/// How long a member gets to exit on its own after the ask, before the first
/// signal. A process that exits inside the grace is reported `shellout`: the
/// ask (or claude's own teardown) did the work.
const STOP_ASK_GRACE: Duration = Duration::from_secs(5);

/// True only when the process at `pid` is PROVABLY the recorded incarnation:
/// signalable, in pid range, AND its live start time reads back exactly
/// `start`. `pid_is_ours` alone trusts bare existence when either start time
/// is unreadable (its `_ => true` arm); that is tolerable for a probe but not
/// as the sole basis for a signal, so every kill here re-proves through this.
fn proved_ours(pid: u32, start: u64) -> bool {
    pid_is_ours(pid, Some(start)) && process_start_time(pid) == Some(start)
}

/// The one process set a stop may end: the roster worker claude names for the
/// session, every direct child (the `bg-pty-host` and its `bg-spare` are
/// separate process groups, so a group kill of the host would orphan the
/// session), and every deeper descendant. Pure, so tests inject the roster,
/// the process table and the start-time reader. Refuses on any doubt about
/// the worker or a direct child, and a refusal means no caller in this module
/// signals anything.
fn capture_target(
    roster: &ClaudeRoster,
    short: &str,
    session_id: Option<&str>,
    table: &[crate::census::ProcRow],
    start_of: &dyn Fn(u32) -> Option<u64>,
) -> Result<Vec<(u32, u64)>, String> {
    let matches: Vec<_> = match session_id {
        Some(sid) => roster
            .workers
            .values()
            .filter(|w| w.session_id == sid)
            .collect(),
        None => roster
            .workers
            .values()
            .filter(|w| w.short_id() == short)
            .collect(),
    };
    let worker = match matches.as_slice() {
        [one] => *one,
        [] => {
            let wanted = session_id.unwrap_or(short);
            return Err(format!("no roster worker names {wanted}"));
        }
        [_, _, ..] => return Err("two roster workers match; the target is ambiguous".to_string()),
    };
    let Some(pid) = worker.pid else {
        return Err("the roster worker reports no pid".to_string());
    };
    if pid <= 1 {
        return Err(format!("worker pid {pid} is not a signalable target"));
    }
    if roster.supervisor_pid == Some(pid) {
        return Err("the worker pid is the roster's supervisor pid".to_string());
    }
    if pid == std::process::id() {
        return Err("the worker pid is this daemon".to_string());
    }
    let mut members = vec![pid];
    members.extend(
        table
            .iter()
            .filter(|row| row.ppid == pid)
            .map(|row| row.pid),
    );
    // Claude runs each Bash command in its own process group, so neither a
    // group kill nor the session's exit reaches a cargo it started: left
    // alone, the cargo runs on under pid 1 and keeps its admission slot.
    // Deeper descendants join the set. One that exits between the table
    // read and its start-time read is skipped, not refused.
    let mut deeper: Vec<u32> = crate::census::descendants(table, pid)
        .into_iter()
        .filter(|member| !members.contains(member))
        .collect();
    // A run_in_background shell can leave the tree (reparented to pid 1)
    // before the stop, so the tree walk misses it and it keeps polling.
    // Claude stamps the full session id into such a shell's command line
    // as an env assignment (`NAME=<sid>`), so those rows join too. A bare
    // argv mention is not enough: `fno agent session stop <sid>` or a
    // mail send to the session names it too and is not the session's.
    if let Some(sid) = session_id.filter(|sid| sid.len() >= 32) {
        let me = std::process::id();
        let assigned = format!("={sid}");
        deeper.extend(
            table
                .iter()
                .filter(|row| row.command.contains(&assigned))
                .map(|row| row.pid)
                .filter(|p| {
                    *p != me
                        && roster.supervisor_pid != Some(*p)
                        && !members.contains(p)
                        && !deeper.contains(p)
                })
                .collect::<Vec<_>>(),
        );
    }
    let mut proved = Vec::with_capacity(members.len() + deeper.len());
    for member in members {
        if member <= 1 {
            return Err(format!("pid {member} is not a signalable target"));
        }
        match start_of(member) {
            Some(start) => proved.push((member, start)),
            None => return Err(format!("no readable start time for pid {member}")),
        }
    }
    for member in deeper.into_iter().filter(|member| *member > 1) {
        if let Some(start) = start_of(member) {
            proved.push((member, start));
        }
    }
    Ok(proved)
}

/// The pre-signal proof the stop command and the terminal-stop sweep share: load
/// the default roster and the process table (both blocking reads, offloaded
/// from the async handlers) and name the exact process set the stop may end.
/// `Err` means no proof; no caller signals on `Err`. A session under an
/// isolated account root is never proved here, because only the default
/// daemon roster is read.
pub(super) fn prove_target(
    short: &str,
    session_id: Option<&str>,
) -> Result<Vec<(u32, u64)>, String> {
    let short = short.to_string();
    let session_id = session_id.map(str::to_string);
    off_executor(move || prove_target_blocking(&short, session_id.as_deref()))
}

/// The same proof for a caller that already runs OFF the executor (rm's
/// stop leg, whose seam executes under `off_executor`): the identical
/// blocking reads, run directly so the leg never re-enters
/// `off_executor` from blocking context.
pub(super) fn prove_target_blocking(
    short: &str,
    session_id: Option<&str>,
) -> Result<Vec<(u32, u64)>, String> {
    let roster = ClaudeRoster::load_default().map_err(|e| format!("roster unreadable: {e}"))?;
    let (table, _) = crate::census::process_table();
    capture_target(&roster, short, session_id, &table, &process_start_time)
}

/// Does any account root's roster still host this session? The rm stop leg's
/// re-probe and the Exited-row verdict's claude leg share it: the
/// supervisor's own word on whether a respawn or a late-named worker stands
/// behind the session, matched by the same two-key lookup every roster
/// presence reader runs, over the default root merged with every isolated
/// account root. No root names the session while a root failed to read
/// reads as unknown (`Err`), never absence: the union's rule is that a
/// failed root is evidence, never clean absence.
pub(super) fn roster_still_hosts(short: &str, session_id: Option<&str>) -> Result<bool, ()> {
    let (roster, failed) = ClaudeRoster::load_merged_accounts();
    let roster = roster.map_err(|_| ())?;
    let hosted = session_id
        .filter(|sid| !sid.is_empty())
        .and_then(|sid| roster.find(sid))
        .or_else(|| roster.find(short).filter(|_| !short.is_empty()))
        .is_some();
    if hosted {
        return Ok(true);
    }
    if failed {
        return Err(());
    }
    Ok(false)
}

/// End whatever survived the ask. The grace phase runs against the whole
/// set at once (a member that exits inside the grace costs the grace once,
/// not once per member); the escalation phase then runs per survivor,
/// SIGTERM -> SIGKILL with the ownership proof re-run before EVERY signal,
/// so a pid recycled inside a window takes nothing. Returns whether any
/// signal was sent and the pids still proved ours at the end.
pub(super) async fn end_survivors(members: &[(u32, u64)]) -> (bool, Vec<u32>) {
    // Grace: the set-level wait. A pid that dies or is recycled counts as
    // gone, the same rule pid_gone_within applies to a single member.
    let deadline = Instant::now() + STOP_ASK_GRACE;
    let mut alive: Vec<(u32, u64)> = members.to_vec();
    while !alive.is_empty() && Instant::now() < deadline {
        alive.retain(|(pid, start)| {
            !super::pid_confirmed_dead(*pid) && !super::pid_recycled(*pid, Some(*start))
        });
        if !alive.is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    alive.retain(|(pid, start)| {
        !super::pid_confirmed_dead(*pid) && !super::pid_recycled(*pid, Some(*start))
    });
    if alive.is_empty() {
        return (false, Vec::new());
    }
    // Escalation: only actual survivors pay the per-member waits.
    let mut signalled = false;
    let mut survivors = Vec::new();
    for (pid, start) in alive {
        if !proved_ours(pid, start) {
            // Died in the gap between the wait and the proof: gone, honestly.
            continue;
        }
        signalled = true;
        // SAFETY: ownership proved directly above; SIGTERM to our own worker.
        if let Some(pid) = Pid::new(pid) {
            pid.signal(libc::SIGTERM);
        }
        if pid_gone_within(pid, Some(start), Duration::from_secs(5)).await {
            continue;
        }
        if proved_ours(pid, start) {
            // SAFETY: ownership re-proved after the grace, so a pid recycled
            // during it takes no signal.
            if let Some(pid) = Pid::new(pid) {
                pid.signal(libc::SIGKILL);
            }
        }
        if !pid_gone_within(pid, Some(start), Duration::from_secs(2)).await
            && proved_ours(pid, start)
        {
            survivors.push(pid);
        }
    }
    (signalled, survivors)
}

/// The one registry write every confirmed claude stop ends in: Exited, the
/// exit stamp, and the stop record that says fno did this (the row's memory
/// the reachability gate reads, so a stopped row is not live for another 20
/// minutes). The error is the caller's response: a persist failure surfaces,
/// it never reads as a clean stop (silent-failure review).
pub(super) async fn mark_claude_stopped(
    ctx: &Ctx,
    req: &Request,
    name: &str,
) -> Result<(), Response> {
    let claude_name = name.to_string();
    let wake_home = ctx.home.clone();
    update_registry_offloaded(ctx.home.registry_json(), move |r| {
        if let Some(e) = r.find_mut(&claude_name) {
            e.status = AgentStatus::Exited;
            e.exited_at = Some(now_rfc3339_like());
            state::record_stop(e, "stop-command", Some("claude".into()));
            // best-effort: a failed stamp costs a later wake its name,
            // never the stop.
            crate::wake_name::stamp_from_row(&wake_home, e);
        }
    })
    .await
    .map_err(|e| {
        Response::err(
            req.id,
            state_error_code(&e),
            format!("claude {name} stopped but registry write failed: {e}"),
        )
    })
}

/// Stop a claude row that has a recorded pid but no transport id, with the same
/// SIGTERM -> SIGKILL escalation `stop_worker_confirmed` uses. Returns true iff
/// the process is confirmed gone.
///
/// A row can carry a live process and no short id at all when the spawn receipt
/// never yielded one. Refusing there left the operator with a running worker and
/// no command that addressed it -- the duplicate-worker half of the wave-boundary
/// handoff failure, which had to be killed by hand to restore one-writer
/// semantics. Unlike a PTY worker there is no socket to probe, so `pid_is_ours`
/// (which rejects pid <= 1, treats an unsignalable pid as not ours, and compares
/// the recorded start time) is both the liveness oracle and the recycle guard.
/// It is re-proved before EVERY signal so a pid recycled inside the grace window
/// is never killed.
pub(super) async fn stop_claude_pid_confirmed(entry: &RegistryEntry) -> bool {
    let Some(pid) = entry.pid else {
        return false;
    };
    // Require the incarnation token. Without it `pid_is_ours` falls back to bare
    // liveness, which cannot tell our worker from an unrelated process that
    // inherited the pid after it died. That is tolerable for a probe; it is not
    // tolerable as the sole basis for SIGKILL. Refusing costs a legacy row an
    // honest "cannot stop" message. Guessing costs someone else's process.
    let Some(start) = entry.pid_start_time else {
        return false;
    };
    if !proved_ours(pid, start) {
        return false;
    }
    // SAFETY: pid ownership proved directly above; SIGTERM to our own worker.
    if let Some(pid) = Pid::new(pid) {
        pid.signal(libc::SIGTERM);
    }
    if pid_gone_within(pid, entry.pid_start_time, Duration::from_secs(5)).await {
        return true;
    }
    if proved_ours(pid, start) {
        // SAFETY: ownership re-proved after the grace window, so a pid recycled
        // during it takes no signal.
        if let Some(pid) = Pid::new(pid) {
            pid.signal(libc::SIGKILL);
        }
    }
    pid_gone_within(pid, entry.pid_start_time, Duration::from_secs(2)).await
}

/// A row with no transport id whose process is provably gone. A recorded pid
/// must be dead or recycled. A recorded session must be hosted by no roster
/// worker and named by no live argv: a respawned job outlives its recorded
/// pid. A row with neither carries no evidence, and an unreadable roster or
/// an unsignalable pid never reads as gone.
pub(super) fn no_transport_row_gone(entry: &RegistryEntry) -> bool {
    let sid = entry
        .harness_session_id
        .as_deref()
        .filter(|s| !s.is_empty());
    if entry.pid.is_none() && sid.is_none() {
        return false;
    }
    let pid_gone = entry.pid.is_none_or(|pid| {
        super::pid_confirmed_dead(pid) || super::pid_recycled(pid, entry.pid_start_time)
    });
    pid_gone
        && sid.is_none_or(|sid| {
            roster_still_hosts(sid, Some(sid)) == Ok(false)
                && !crate::census::live_claude_holds_session(sid)
        })
}

/// What a stored-Exited row's liveness proof found. `Gone` earns the
/// already-exited answer quiet recovery and the claims release read;
/// `Live` names what still runs; `CannotRead` is an unreadable leg -
/// unknown, never absence - and no caller answers `stopped` on it.
pub(super) enum ExitedRowVerdict {
    Gone,
    Live(String),
    /// `Live` proved by the pane child itself, so the row answers as a pane
    /// row whose pane is there.
    PaneLive(String),
    CannotRead(String),
}

/// The proof a stored-Exited row must pass before a stop answers anything:
/// the same legs the startup reconcile's probe and stop_claude's fallback
/// run. The pid leg reads and signals nothing. `Live` is decisive and
/// returns at once; a leg that cannot read is remembered, and downgrades a
/// clean `Gone` to `CannotRead`, because a proof that could not complete
/// never answers `stopped`. A row with no handle at all (no pid, no session
/// id, no transport id, no socket) reads `Gone`: nothing exists to check,
/// so the quiet answer stands.
pub(super) fn exited_row_verdict(
    home: &crate::paths::AgentsHome,
    entry: &RegistryEntry,
) -> ExitedRowVerdict {
    let mut unreadable: Option<String> = None;
    // A recorded pid that is neither confirmed dead nor provably recycled
    // names a running process. No start token reads the same: recycle needs
    // the recorded incarnation to compare (pid_recycled, daemon.rs), and a
    // live-but-unproved pid refuses later on the stop path.
    if let Some(pid) = entry.pid {
        if !super::pid_confirmed_dead(pid) && !super::pid_recycled(pid, entry.pid_start_time) {
            return ExitedRowVerdict::Live(format!("pid {pid} still runs"));
        }
    }
    // A live worker socket is authoritative, pid-reuse-immune liveness - the
    // reconcile probe's fast path in its sync form. Skipped for mux-hosted
    // rows: their one live ref is the pane, proved below.
    if let Some(short) = entry.transport_short().filter(|_| entry.mux.is_none()) {
        if std::os::unix::net::UnixStream::connect(home.worker_sock(short)).is_ok() {
            return ExitedRowVerdict::Live(format!("worker socket for {short} still answers"));
        }
    }
    if let Some(sock) = super::keeper_thread_sock(entry) {
        if std::os::unix::net::UnixStream::connect(sock).is_ok() {
            return ExitedRowVerdict::Live("keeper socket still answers".to_string());
        }
    }
    // A child that ignores the hangup outlives its keeper.
    if let Some(reason) = super::pane_presence::keeper_child_unproven(entry) {
        unreadable = Some(reason);
    }
    // A `Gone` here returns before the pane refusal, so the pane is proved
    // in this verdict. A listed pane is not life: it can outlast its child.
    // An absent pane is not death: a keeper can outlive the mux server.
    if let Some(mux) = entry.mux.as_ref().filter(|_| !entry.is_headless_once()) {
        match super::stop_refusal_detail::pane_child_running(entry, &mux.session, mux.pane_id) {
            Ok(Some(pid)) => {
                return ExitedRowVerdict::PaneLive(format!(
                    "pane {}:{} child {pid} still runs",
                    mux.session, mux.pane_id
                ))
            }
            Ok(None) => {}
            Err(reason) => unreadable = Some(reason.to_string()),
        }
    }
    // A codex thread lives in the shared app-server, so no pid and no socket
    // above can speak for it. Loaded is not a running turn: it sends the stop
    // down the normal path, which reads whether a turn runs.
    if super::is_codex_thread_entry(entry) {
        match super::rm_teardown::codex_thread_id(entry) {
            None => unreadable = Some("the row names no codex thread id".to_string()),
            Some(thread) => match crate::codex_inject::thread_loaded(thread) {
                Ok(true) => {
                    return ExitedRowVerdict::Live(format!("codex has thread {thread} loaded"))
                }
                // A missing or refused socket: the server and its turns are
                // gone.
                Ok(false) | Err("no-daemon") => {}
                Err(reason) => {
                    unreadable = Some(format!("codex's loaded threads did not answer ({reason})"));
                }
            },
        }
    }
    // The claude legs: does any account root's roster host the session, and
    // does a live argv hold it? Other harnesses have no existing helper that
    // answers here.
    if entry.harness_kind() == Harness::Claude {
        let sid = entry
            .harness_session_id
            .as_deref()
            .filter(|s| !s.is_empty());
        let short = entry
            .transport_short()
            .or(entry.session_id.as_deref())
            .filter(|s| !s.is_empty());
        if sid.is_some() || short.is_some() {
            match roster_still_hosts(short.unwrap_or_default(), sid) {
                Ok(true) => {
                    return ExitedRowVerdict::Live(format!(
                        "the claude roster still hosts {}",
                        sid.or(short).unwrap_or_default()
                    ))
                }
                Err(()) => {
                    unreadable = Some("the claude roster is unreadable".to_string());
                }
                Ok(false) => {
                    if let Some(sid) = sid {
                        if crate::census::live_claude_holds_session(sid) {
                            return ExitedRowVerdict::Live(format!(
                                "a live claude process holds session {sid}"
                            ));
                        }
                    }
                }
            }
        }
    }
    match unreadable {
        Some(reason) => ExitedRowVerdict::CannotRead(reason),
        None => ExitedRowVerdict::Gone,
    }
}

/// The ask-success arm's re-check: `claude stop` exited 0 while
/// [`prove_target`] could not read, so nothing yet proves the process is
/// gone. Re-run the verdict inside the same grace a surviving member gets;
/// `Some` names what still runs and the caller refuses. `None` means the
/// verdict reads gone - or still cannot read, which keeps today's
/// ask-receipt answer (`process_proof: unavailable`).
async fn ask_success_still_live(
    home: &crate::paths::AgentsHome,
    entry: &RegistryEntry,
) -> Option<String> {
    let deadline = Instant::now() + STOP_ASK_GRACE;
    loop {
        match off_executor(|| exited_row_verdict(home, entry)) {
            ExitedRowVerdict::Live(reason) | ExitedRowVerdict::PaneLive(reason) => {
                if Instant::now() >= deadline {
                    return Some(reason);
                }
            }
            ExitedRowVerdict::Gone | ExitedRowVerdict::CannotRead(_) => return None,
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Stop a Claude agent (AC7-EDGE). Claude is shellout-managed (LD8): there is no
/// worker PTY to signal, so the daemon shells out to the claude supervisor's
/// `stop` on the agent's short id and marks the registry row exited on success.
pub(super) async fn stop_claude(
    ctx: &Ctx,
    req: &Request,
    name: &str,
    entry: &RegistryEntry,
) -> Response {
    let short = match entry
        .transport_short()
        .or(entry.session_id.as_deref())
        .filter(|s| !s.is_empty())
    {
        Some(s) => s.to_string(),
        None => {
            // No transport id: fall back to signalling the recorded pid rather
            // than refusing a row whose process is still running.
            if stop_claude_pid_confirmed(entry).await {
                if let Err(response) = mark_claude_stopped(ctx, req, name).await {
                    return response;
                }
                let _ = ctx.emitter.emit(
                    "agent_stopped",
                    &json!({"name": name, "backend": "claude", "stopped_by": "pid"}),
                );
                return Response::ok(
                    req.id,
                    json!({"stopped": true, "backend": "claude", "pid": entry.pid}),
                );
            }
            // A row whose process is provably gone is already stopped. The
            // refusal left its claims held until `rm --force`.
            if off_executor(|| no_transport_row_gone(entry)) {
                if let Err(response) = mark_claude_stopped(ctx, req, name).await {
                    return response;
                }
                let _ = ctx.emitter.emit(
                    "agent_stopped",
                    &json!({"name": name, "reason": "already_exited"}),
                );
                return Response::ok(req.id, json!({"already_exited": true, "backend": "claude"}));
            }
            // A live pid with no recorded start time cannot be signalled: the
            // ownership proof needs the recorded incarnation to compare, so
            // the pid can belong to another program that inherited the number
            // after the recorded process died. fno did not signal it, and the
            // refusal says exactly that instead of a generic dead-end text.
            let refusal = match (entry.pid, entry.pid_start_time) {
                (Some(pid), None) if !super::pid_confirmed_dead(pid) => format!(
                    "agent {name} has a live pid {pid} but no recorded start time, so fno \
                     cannot prove the pid is this session's: it can belong to another \
                     program that inherited the number after the recorded process died, \
                     and fno did not signal it. Stop needs that proof."
                ),
                _ => format!(
                    "agent {name} is claude but has no short id and no live process \
                     to stop. `rm` will refuse this row too while it is stored live, so \
                     stopping has no exit here: the row can neither prove liveness \
                     nor be addressed. The override for that case is documented in \
                     `fno agent session rm --help`, not here."
                ),
            };
            return Response::err(req.id, ErrorCode::InvalidStatus, refusal);
        }
    };
    // Capture the target BEFORE the ask, so the start times are the pre-stop
    // incarnations. A refused capture changes nothing: today's ask-only
    // receipt runs, labelled with the reason no proof existed.
    let target = prove_target(&short, entry.harness_session_id.as_deref());
    // Bound the subprocess so a hung `claude` can never wedge this RPC
    // handler, the same way the background-sweep twin is bounded.
    let ask = crate::lifecycle_child::bounded_claude_stop(&short, Duration::from_secs(15)).await;
    match target {
        Ok(members) => {
            // Whatever the ask returned, the proof decides: a process that is
            // gone is gone, and a survivor is never reported stopped.
            let (signalled, survivors) = end_survivors(&members).await;
            let pids: Vec<u32> = members.iter().map(|(pid, _)| *pid).collect();
            if survivors.is_empty() {
                if let Err(response) = mark_claude_stopped(ctx, req, name).await {
                    return response;
                }
                let stopped_by = if signalled { "pid" } else { "shellout" };
                let _ = ctx.emitter.emit(
                    "agent_stopped",
                    &json!({
                        "name": name,
                        "backend": "claude",
                        "stopped_by": stopped_by,
                        "pids": pids,
                    }),
                );
                // Report the id we actually stopped with (`short`), not
                // `entry.short_id`: a row with only a generic session_id and an
                // empty short_id would otherwise print `stopped: <name> ()` and
                // break the stop output contract (Codex P2).
                return Response::ok(
                    req.id,
                    json!({
                        "stopped": true,
                        "backend": "claude",
                        "short_id": short,
                        "stopped_by": stopped_by,
                        "pids": pids,
                    }),
                );
            }
            let listed = survivors
                .iter()
                .map(|pid| pid.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let _ = ctx.emitter.emit(
                "agent_stop_refused",
                &json!({"name": name, "pids": survivors}),
            );
            Response::err(
                req.id,
                ErrorCode::InvalidStatus,
                format!(
                    // retired-ok: reports the shellout that returned, not a step to run.
                    "claude stop {short} returned but pid {listed} for {name} survived \
                     SIGTERM and SIGKILL; the row stays live. The documented override \
                     for a row whose process survives every stop is `fno agent session rm`."
                ),
            )
        }
        Err(reason) => match ask {
            Err(_) => Response::err(
                req.id,
                ErrorCode::Internal,
                // retired-ok: reports which shellout timed out, not a step to run.
                format!("claude stop {short} timed out"),
            ),
            Ok(Ok(o)) if o.status.success() => {
                // The ask exited 0 while the pre-stop proof could not read.
                // Nothing yet says the process is gone, so re-run the verdict
                // inside the grace a survivor gets before writing anything: a
                // success that names a live process is not a stop.
                if let Some(live) = ask_success_still_live(&ctx.home, entry).await {
                    let _ = ctx
                        .emitter
                        .emit("agent_stop_refused", &json!({"name": name, "claude": live}));
                    return Response::err(
                        req.id,
                        ErrorCode::InvalidStatus,
                        // retired-ok: reports the live process the ask left behind.
                        format!("claude stop {short} returned but {live}"),
                    );
                }
                if let Err(response) = mark_claude_stopped(ctx, req, name).await {
                    return response;
                }
                let _ = ctx
                    .emitter
                    .emit("agent_stopped", &json!({"name": name, "backend": "claude"}));
                Response::ok(
                    req.id,
                    json!({
                        "stopped": true,
                        "backend": "claude",
                        "short_id": short,
                        "process_proof": format!("unavailable: {reason}"),
                    }),
                )
            }
            Ok(Ok(o)) => Response::err(
                req.id,
                ErrorCode::Internal,
                format!(
                    // retired-ok: reports which shellout failed, not a step to run.
                    "claude stop {short} failed: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ),
            ),
            Ok(Err(e)) => Response::err(
                req.id,
                ErrorCode::Internal,
                format!("could not exec `claude stop`: {e}"),
            ),
        },
    }
}

#[cfg(test)]
#[path = "claude_stop_tests.rs"]
mod tests;
