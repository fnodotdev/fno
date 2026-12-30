//! The stop pane-row refusal text, one builder for every pane reading.
//!
//! Named by the question it answers: what `fno agent session stop` tells an operator
//! about a pane-hosted row. A pane row's ONE live ref is the mux pane
//! (state.rs invariant: mux XOR worker-socket identity XOR bg thread), and
//! `stop` reaches no pane. Answering it with a success would report work this
//! command did not perform over a live pane - the zombie shape. Refuse and name
//! the working command with the row's own ref, in handle_rm's refusal voice.
//! Keys on the row's mux ref, never the harness, so it covers claude, codex,
//! opencode, and agy pane rows in one branch.
//!
//! The refusal used to key on the stored mux ref alone and advise
//! `fno mux pane kill` even when the pane was already gone - the operator did
//! the named thing and the row still would not clear. When a probe proves the
//! pane absent, this builder runs the shared pane-stop precheck (the one rm
//! and the reap dry run consult) and names the command that works next, with
//! the reading that decides it. The refusal itself is unchanged: stop still
//! refuses every pane row, performs nothing, and releases no claims (ruling
//! d-658e6834).

use super::pane_presence::{keeper_list, read_mux_pane, ListedKeeper};
use super::PaneProbe;
use crate::pane_stop::{MuxCallError, PanePrecheck};
use crate::state::RegistryEntry;

/// A zombie has ended. A reused pid is told apart only when the row still
/// records that pid and its start time; no pane listing carries one, so a
/// reused pid on a swept row reads as running.
fn child_running(
    entry: &RegistryEntry,
    pane: &str,
    pid: Option<u32>,
) -> Result<Option<u32>, MuxCallError> {
    let Some(pid) = pid else {
        return Err(format!("pane {pane} names no child pid").into());
    };
    let ended = super::pid_confirmed_dead(pid)
        || (entry.pid == Some(pid) && super::pid_recycled(pid, entry.pid_start_time));
    Ok((!ended).then_some(pid))
}

/// The pid of the row's pane child while it still runs; `Ok(None)` once the
/// child has ended or no pane and no keeper holds it. The probe answers
/// presence only, so a present pane is read again for its child pid. A pane
/// reads absent when its server is gone too, while the keeper keeps the
/// child, so absence is checked against the keeper list. `Err` is an
/// unreadable pane, never proof that the child ended.
pub(super) fn pane_child_running(
    entry: &RegistryEntry,
    session: &str,
    pane_id: u64,
) -> Result<Option<u32>, MuxCallError> {
    let pane = format!("{session}:{pane_id}");
    // The child of another worker's pane at the stored id.
    let mut others_child = None;
    match read_mux_pane(session, pane_id) {
        PaneProbe::Unknown => {
            return Err(format!("the pane probe for {pane} did not answer").into())
        }
        PaneProbe::Present => {
            let panes = crate::pane_stop::listed_panes(session)?;
            if let Some(listed) = panes.iter().find(|listed| listed.pane_id == pane_id) {
                // The mux names a pane by the row's `fno_id`; a restored pane
                // can carry a raw session id.
                let ours = listed.fno_id.as_ref().is_none_or(|id| {
                    [&entry.fno_id, &entry.session_id, &entry.harness_session_id]
                        .iter()
                        .any(|own| own.as_ref() == Some(id))
                });
                if ours {
                    return child_running(entry, &pane, listed.child_pid);
                }
                others_child = listed.child_pid;
            }
        }
        PaneProbe::Absent => {}
    }
    let keepers = keeper_list()?;
    let key = pane_id.to_string();
    // That other worker's keeper can carry the same key and proves nothing
    // about this row.
    match keepers.iter().find(|keeper| {
        keeper.session == session
            && keeper.pane_key == key
            && keeper.child_pid.is_none_or(|pid| others_child != Some(pid))
            && !keeper.left_by_an_earlier_boot()
    }) {
        // A refused connection is not an ended child: the keeper drops its
        // listener on one accept error while the child runs, and a killed
        // keeper leaves a child that can ignore the hangup.
        Some(ListedKeeper {
            child_pid: None,
            stale: Some(reason),
            ..
        }) => Err(format!("pane {pane} names no child pid, its keeper reads: {reason}").into()),
        Some(keeper) => child_running(entry, &pane, keeper.child_pid),
        None => Ok(None),
    }
}

/// The refusal when the mux has no such pane and a keeper still holds its
/// child: `pane kill` needs the server, so it is not the command to name.
pub(super) fn orphaned_pane_refusal(name: &str, session: &str, pane_id: u64) -> Option<String> {
    let (pid, held) = super::orphaned_pane_child(session, pane_id)?;
    let next = match pid {
        Some(pid) => format!(
            "Check with `ps -p {pid}` that it is this worker, end it with `kill {pid}`, then \
             clear the row with `fno agent session rm {name}`."
        ),
        None => format!(
            "Try again. If it stays, look for the worker with `ps`, check with `ps -p <pid>` \
             that it is this worker, and only then run `fno agent session rm {name} --force`."
        ),
    };
    Some(format!(
        "agent {name} is a pane worker; `stop` reaches no pane. The mux has no pane \
         {session}:{pane_id}, but {held}. {next}"
    ))
}

/// Probe the row's pane, then run the shared pane-stop precheck when the pane
/// is already gone. Each read is a blocking subprocess, so each runs through
/// `off_executor` like handle_rm_with's chain; a present pane never pays for
/// the lsof/holder read.
pub(crate) fn pane_verdict(entry: &RegistryEntry) -> (PaneProbe, Option<PanePrecheck>) {
    let Some(mux) = entry.mux.as_ref() else {
        return (PaneProbe::Unknown, None);
    };
    let probe = super::off_executor(|| super::run_mux_pane_probe(&mux.session, mux.pane_id));
    let precheck = (probe == PaneProbe::Absent).then(|| {
        let owned = entry.clone();
        super::off_executor(move || crate::pane_stop::precheck_pane_stop(&owned))
    });
    (probe, precheck)
}

/// Build the InvalidParams detail for a pane-hosted row's stop refusal.
/// `pane` is the probe verdict over the row's mux ref; `precheck` is the
/// shared pane-stop precheck answer, carried only when the probe answered
/// `Absent` (a present pane never pays for the holder read).
pub fn pane_row_refusal(
    name: &str,
    session: &str,
    pane_id: u64,
    pane: PaneProbe,
    precheck: Option<&PanePrecheck>,
) -> String {
    if pane == PaneProbe::Absent {
        if let Some(PanePrecheck::AlreadyStopped(d)) = precheck {
            // The three independent readings agree: the pid is gone, the
            // harness's own reader finds no holder. `rm` proceeds on this
            // verdict with no override, so name it as the next command.
            return format!(
                "agent {name} is a pane worker; `stop` reaches no pane. Its pane \
                 {session}:{pane_id} is already gone and the stop is proven: {d}. \
                 Clear the row with `fno agent session rm {name}`."
            );
        }
        if let Some(PanePrecheck::Unprovable(d)) = precheck {
            // The pane is gone but the stop cannot be proven; rm refuses on
            // the same reading, so say that instead of sending the operator
            // into the loop this node filed.
            return format!(
                "agent {name} is a pane worker; `stop` reaches no pane. Its pane \
                 {session}:{pane_id} is already gone, but the stop cannot be \
                 proven: {d}. `fno agent session rm {name}` refuses on that same \
                 reading until it changes."
            );
        }
        if let Some(PanePrecheck::NeedsKill) = precheck {
            // The pane is gone but a live pid remains. rm signals the pid only
            // on its pane-substrate arm; a mux-backed row that does not carry
            // substrate pane takes the pane-kill leg instead and can clear the
            // row without signalling, so the text warns rather than promises.
            return format!(
                "agent {name} is a pane worker; `stop` reaches no pane. Its pane \
                 {session}:{pane_id} is already gone, but its pid still runs, so \
                 the stop is not proven. `fno agent session rm {name}` signals that pid \
                 only for a row whose substrate is pane, and only when it can \
                 prove the process is this row's; check the pid before you clear \
                 the row."
            );
        }
    }
    // Present, Unknown, or no precheck answer: today's text byte for byte, so
    // the operator hears the familiar advice whenever absence is not proven.
    format!(
        "agent {name} is a pane worker; `stop` reaches no pane and would report a \
         stop it did not perform. Kill the pane: \
         `fno mux pane kill {session}:{pane_id}`. The registry row survives that; \
         clear it with `fno agent session rm {name}`."
    )
}

#[cfg(test)]
#[path = "stop_refusal_detail_tests.rs"]
mod tests;
