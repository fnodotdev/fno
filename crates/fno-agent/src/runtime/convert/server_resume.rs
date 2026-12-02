//! The server-resume strategy: the pane TUI exits, the shared app-server
//! resumes the same session.
//!
//! A Codex pane TUI holds its rollout in-process, so nothing can resume that
//! session while the TUI is alive - the resume would open a second reader on
//! one rollout. The pane must be gone first, and "gone" here means ESRCH on
//! the child pid, never a kill that was merely sent.
//!
//! The session id survives, which is the measured basis for the strategy:
//! `docs/architecture/workspace-restore.md` records a Codex resumed under its
//! own id after a SIGKILL.
//!
//! The rollback is the reason the row is snapshotted before anything moves.
//! If the resume refuses after the pane stopped, the row goes back to its
//! pane shape and the pane is relaunched under the same id. If the relaunch
//! also fails, the row is left EXITED and the receipt prints both errors -
//! a row reading `live` with nothing behind it is the one outcome worse than
//! a failed conversion.

use crate::state::RegistryEntry;

/// The pane-shape fields a rollback restores. Only the fields the flip
/// touches: a snapshot of the whole row would restore state that legitimately
/// moved on while the conversion ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowSnapshot {
    pub substrate: Option<String>,
    pub host_mode: Option<String>,
    pub short_id: String,
    pub mux: Option<crate::state::MuxRef>,
    pub pid: Option<u32>,
    pub pid_start_time: Option<u64>,
}

impl RowSnapshot {
    pub fn of(entry: &RegistryEntry) -> Self {
        RowSnapshot {
            substrate: entry.substrate.clone(),
            host_mode: entry.host_mode.clone(),
            short_id: entry.short_id.clone(),
            mux: entry.mux.clone(),
            pid: entry.pid,
            pid_start_time: entry.pid_start_time,
        }
    }

    pub fn restore(&self, entry: &mut RegistryEntry) {
        entry.substrate = self.substrate.clone();
        entry.host_mode = self.host_mode.clone();
        entry.short_id = self.short_id.clone();
        entry.mux = self.mux.clone();
        entry.pid = self.pid;
        entry.pid_start_time = self.pid_start_time;
    }
}

/// Flip a row to the shape `is_codex_thread_entry` recognises: harness codex,
/// host mode interactive, EMPTY short id, no mux ref. The full
/// `harness_session_id` is deliberately untouched - it is the rollout the
/// resume addresses, and it is the whole point of the conversion.
///
/// The pid is cleared because a codex thread owns no process of its own: the
/// shared app-server holds the session, and a leftover pane pid would have
/// the liveness ladder probing a process that is already gone.
pub fn to_codex_thread(entry: &mut RegistryEntry) {
    entry.substrate = Some("thread".to_string());
    entry.host_mode = Some(crate::state::HOST_MODE_INTERACTIVE.to_string());
    entry.short_id = String::new();
    entry.mux = None;
    entry.pid = None;
    entry.pid_start_time = None;
}

#[cfg(test)]
#[path = "server_resume_tests.rs"]
mod tests;
