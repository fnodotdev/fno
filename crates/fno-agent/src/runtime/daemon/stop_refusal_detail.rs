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

use super::PaneProbe;
use crate::pane_stop::{MuxCallError, PanePrecheck};
use crate::state::RegistryEntry;

/// The pid of the pane's child while it still runs; `Ok(None)` once the pane
/// is absent or its child has ended. The probe answers presence only, so a
/// present pane is read again for its child pid. `Err` is an unreadable
/// pane, never proof that the child ended.
pub(super) fn pane_child_running(session: &str, pane_id: u64) -> Result<Option<u32>, MuxCallError> {
    match super::run_mux_pane_probe(session, pane_id) {
        PaneProbe::Absent => return Ok(None),
        PaneProbe::Unknown => {
            return Err(format!("the pane probe for {session}:{pane_id} did not answer").into())
        }
        PaneProbe::Present => {}
    }
    let panes = crate::pane_stop::pane_list_for_session(session)?;
    let Some(pane) = panes.iter().find(|p| p.pane_id == pane_id) else {
        return Ok(None);
    };
    let Some(pid) = pane.child_pid else {
        return Err(format!("pane {session}:{pane_id} names no child pid").into());
    };
    Ok((!super::pid_confirmed_dead(pid)).then_some(pid))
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
