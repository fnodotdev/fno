//! The per-row liveness classifier: the pid probes and the status ladder.
//! The served window lives in crate::served_liveness. Child of
//! `agents_view`; parent items resolve through the glob.

use super::*;
use crate::pid::Pid;

/// A recorded pid is CONFIRMED gone: ESRCH, or reachable but a zombie (dead,
/// unreaped - it holds no fds and serves nothing). Fails toward
/// "not confirmed" on any other outcome (alive, or unprobeable/EPERM): a
/// falsification must be positive, never inferred from an ambiguous errno.
/// pid 0/1 are never a worker's pid, so a stored 0/1 (corrupt row) also reads
/// as unconfirmed rather than as license to signal the caller's own group or
/// init.
fn pid_confirmed_dead(pid: u64) -> bool {
    let Some(pid) = Pid::try_from(pid).ok().filter(|p| !p.is_init()) else {
        return false;
    };
    // The shared vocabulary; proto's copy owns the zombie-aware read.
    crate::proto::pid_confirmed_dead(pid.as_raw())
}

/// A recorded pid positively EXISTS: `kill(pid, 0)` succeeds, or fails with
/// EPERM (the process is there, just not ours) - and it is not a zombie,
/// which is reachable yet gone. Only ESRCH is an absence, and
/// `pid_confirmed_dead` owns that answer.
fn pid_confirmed_alive(pid: u64) -> bool {
    let Some(pid) = Pid::try_from(pid).ok().filter(|p| !p.is_init()) else {
        return false;
    };
    // EPERM reads alive: there, just not ours to signal.
    pid.exists() && !crate::proto::pid_is_zombie(pid.as_raw())
}

/// The process a row recorded as its own.
#[derive(serde::Deserialize, Default)]
pub(super) struct RecordedProcess {
    #[serde(default)]
    pub(super) pid: Option<u64>,
    #[serde(default)]
    pub(super) pid_start_time: Option<u64>,
}

/// The recorded process is positively gone: no such pid, a zombie, or a pid
/// that now belongs to a process started at another time. An unreadable start
/// on either side proves nothing.
pub(super) fn pane_process_gone(pid: Option<u64>, recorded_start: Option<u64>) -> bool {
    let Some(pid) = pid
        .and_then(|pid| Pid::try_from(pid).ok())
        .filter(|pid| !pid.is_init())
    else {
        return false;
    };
    crate::proto::pid_confirmed_dead(pid.as_raw())
        || matches!(
            (recorded_start, pid.start_time()),
            (Some(recorded), Some(now)) if recorded != now
        )
}

/// Derive [`Liveness`] for one row. `status` is the raw registry string;
/// `pid`/`short_id` are read the same tolerant way `derive_rows` reads every
/// other field. Pure and syscall-free except the `kill(pid, 0)` probe, gated
/// behind an orphaned, failed, or terminal status so a live-ish row never
/// pays it.
pub(super) fn derive_liveness(status: &str, pid: Option<u64>, short_id: &str) -> Liveness {
    if matches!(status, "orphaned" | "failed") {
        return match pid {
            Some(pid) if pid_confirmed_alive(pid) => Liveness::Alive,
            Some(pid) if pid_confirmed_dead(pid) => Liveness::Dead,
            _ => Liveness::Unmeasured,
        };
    }
    let terminal = matches!(status, "exited" | "permanent-dead" | "permanent_dead");
    if !terminal {
        return Liveness::Alive;
    }
    // Mirrors fno-agent' gc.rs::removal_is_corroborated (this crate does not
    // depend on fno-agent; the raw JSON reader restates the same rule): a
    // row with neither a pid nor a short_id owns no identity surface to
    // falsify, so the absence itself is the corroboration -- there is
    // nothing left that COULD be checked and found alive.
    let liveness_surface = pid.is_some() || !short_id.is_empty();
    let corroborated_dead = !liveness_surface || pid.is_some_and(pid_confirmed_dead);
    if corroborated_dead {
        Liveness::Dead
    } else {
        Liveness::Unmeasured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_liveness_pure_function_covers_the_three_states() {
        // A pane row's recorded process: gone or reused is proven, the same
        // start is not, and nothing recorded proves nothing.
        let own = std::process::id() as u64;
        let start = Pid::try_from(own).ok().and_then(Pid::start_time);
        assert!(!pane_process_gone(Some(own), start));
        assert!(!pane_process_gone(Some(own), None));
        assert!(!pane_process_gone(None, start));
        assert!(pane_process_gone(Some(own), start.map(|s| s + 1)));
        assert!(pane_process_gone(Some(0x7fff_fff0), None));
        // Non-terminal status: Alive regardless of pid/short_id.
        assert_eq!(derive_liveness("live", None, ""), Liveness::Alive);
        assert_eq!(derive_liveness("busy", Some(999_999), ""), Liveness::Alive);
        // Orphaned/failed: the recorded pid decides. A live pid is Alive, a
        // pid confirmed gone is Dead, and no pid stays Unmeasured.
        let this_process = std::process::id() as u64;
        assert_eq!(
            derive_liveness("orphaned", Some(this_process), "sid"),
            Liveness::Alive
        );
        assert_eq!(
            derive_liveness("orphaned", Some(0x7fff_fff0), "sid"),
            Liveness::Dead
        );
        assert_eq!(
            derive_liveness("orphaned", None, "sid"),
            Liveness::Unmeasured
        );
        assert_eq!(
            derive_liveness("failed", Some(this_process), "sid"),
            Liveness::Alive
        );
        // Terminal + no identity surface at all: nothing to falsify -> Dead
        // (mirrors gc.rs's !liveness_surface corroboration).
        assert_eq!(derive_liveness("exited", None, ""), Liveness::Dead);
        // Terminal + a pid that is unambiguously gone: a real pid this
        // process does not own. Use a pid in-range but astronomically
        // unlikely to be a live process on the test runner.
        assert_eq!(
            derive_liveness("exited", Some(0x7fff_fff0), ""),
            Liveness::Dead
        );
        // Terminal + THIS test process's own pid (definitely alive): the
        // status/pid contradiction that used to render a confident "x".
        let me = std::process::id() as u64;
        assert_eq!(
            derive_liveness("exited", Some(me), "short"),
            Liveness::Unmeasured
        );
        assert_eq!(
            derive_liveness("permanent-dead", Some(me), ""),
            Liveness::Unmeasured
        );
    }
}
