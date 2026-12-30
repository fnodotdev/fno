//! Whether a row's pane, and the child a keeper holds for it, is gone.
//!
//! A keeper outlives its mux server, so a server that does not answer is not
//! proof that a pane's child ended.

use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use super::{mux_pane_is_absent, CASCADE_TIMEOUT};
use crate::pane_stop::MuxCallError;
use crate::state::RegistryEntry;

/// What a read-only look at the pane referent proved. `Unknown` is the
/// fail-closed posture: a probe that cannot prove absence changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneProbe {
    Present,
    Absent,
    Unknown,
}

/// What the mux alone says about the pane, without touching it: a one-line
/// `pane read` against that session. `Absent` here also covers a server that
/// cannot be reached, so only a caller that reads the keeper list next may
/// use this.
pub(super) fn read_mux_pane(session: &str, pane_id: u64) -> PaneProbe {
    use crate::bounded_cmd::OutputBounded;
    let pane = pane_id.to_string();
    let Ok(out) = std::process::Command::new(crate::scrape::fno_bin())
        .args([
            "mux", "pane", "read", "--server", session, "--lines", "1", &pane,
        ])
        .output_bounded(CASCADE_TIMEOUT.as_secs())
    else {
        return PaneProbe::Unknown;
    };
    if out.status.success() {
        return PaneProbe::Present;
    }
    let mut detail = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
    detail.push_str(&String::from_utf8_lossy(&out.stdout).to_ascii_lowercase());
    if mux_pane_is_absent(&detail) {
        PaneProbe::Absent
    } else {
        PaneProbe::Unknown
    }
}

/// Probe whether the pane a registry row's mux ref names is gone. `Absent`
/// means that the mux has no such pane, or has no server, AND that no keeper
/// holds a running child under that id. A server that answers "no such pane"
/// can still have a keeper it failed to re-adopt. The keeper list is read only
/// then, so a present pane costs one read.
pub(crate) fn run_mux_pane_probe(session: &str, pane_id: u64) -> PaneProbe {
    match read_mux_pane(session, pane_id) {
        PaneProbe::Absent if keeper_hold(session, pane_id).is_some() => PaneProbe::Unknown,
        answer => answer,
    }
}

/// What a keeper still holds for a pane the mux does not have: the running
/// child's pid when one was read, and the words for a refusal.
pub(crate) fn orphaned_pane_child(session: &str, pane_id: u64) -> Option<(Option<u32>, String)> {
    if read_mux_pane(session, pane_id) != PaneProbe::Absent {
        return None;
    }
    keeper_hold(session, pane_id)
}

/// An unreadable keeper list may hold anything. Another worker's keeper under
/// this id reads as a hold too: it proves nothing about the asking row.
fn keeper_hold(session: &str, pane_id: u64) -> Option<(Option<u32>, String)> {
    let keepers = match keeper_list() {
        Ok(keepers) => keepers,
        Err(reason) => return Some((None, reason.to_string())),
    };
    let key = pane_id.to_string();
    keepers
        .iter()
        .filter(|k| k.session == session && k.pane_key == key && !k.left_by_an_earlier_boot())
        .find_map(|k| match k.child_pid {
            Some(pid) if pid > 0 => (!super::pid_confirmed_dead(pid))
                .then(|| (Some(pid), format!("keeper child pid {pid} still runs"))),
            _ => Some((None, "its keeper does not answer".to_string())),
        })
}

/// One `pane keeper list` row. `pane_key` is the birth pane id in the keeper
/// socket's name, the id a row stores.
#[derive(serde::Deserialize)]
pub(super) struct ListedKeeper {
    pub(super) session: String,
    #[serde(default)]
    pub(super) pane_key: String,
    #[serde(default)]
    pub(super) child_pid: Option<u32>,
    /// Why the listing could not read this keeper.
    #[serde(default)]
    pub(super) stale: Option<String>,
    #[serde(default)]
    socket: Option<PathBuf>,
}

impl ListedKeeper {
    /// A socket file a reboot left behind: nobody answers it, and neither its
    /// keeper nor its child can have survived.
    pub(super) fn left_by_an_earlier_boot(&self) -> bool {
        self.child_pid.is_none()
            && self.stale.is_some()
            && self.socket.as_deref().is_some_and(predates_boot)
    }
}

pub(super) fn keeper_list() -> Result<Vec<ListedKeeper>, MuxCallError> {
    let run = crate::pane_stop::run_fno(&["mux", "pane", "keeper", "list", "--json"])?;
    if !run.ok {
        return Err(format!("the pane keeper list failed: {}", run.stderr).into());
    }
    serde_json::from_slice(&run.stdout)
        .map_err(|err| format!("the pane keeper list is unreadable: {err}").into())
}

/// A stepped wall clock moves the boot reading, and reading a running worker's
/// socket as older than the boot would free it. An unknown boot is not earlier.
fn predates_boot(socket: &Path) -> bool {
    let Some(boot_ms) = crate::host_boot_epoch_ms() else {
        return false;
    };
    let margin = Duration::from_secs(crate::boot_revival::BOOT_DRIFT_S);
    let boot = UNIX_EPOCH + Duration::from_millis(boot_ms.unsigned_abs());
    std::fs::symlink_metadata(socket)
        .and_then(|meta| meta.modified())
        .is_ok_and(|made| made + margin < boot)
}

/// Why the row's keeper child cannot be called gone, `None` when it can. No
/// start time is stored for `keeper_child_pid`, so a running pid is neither
/// proof of the child nor proof of a reused number.
pub(super) fn keeper_child_unproven(entry: &RegistryEntry) -> Option<String> {
    let pid = entry.keeper_child_pid?;
    if super::pid_confirmed_dead(pid)
        || super::keeper_thread_sock(entry).is_some_and(|sock| predates_boot(&sock))
    {
        return None;
    }
    Some(format!(
        "pid {pid}, the row's keeper child, runs or was reused (no start time is stored, \
         so fno cannot tell which); check `ps -p {pid}` and end it if it is the worker"
    ))
}
