//! The free-disk floor: the spawn gate refuses a new build worker while the
//! data volume holds less than `agents.min_free_disk_gb`, and the janitor
//! runs when free space crosses it instead of on its own clock.
//!
//! A fleet of cargo builds filled the volume to 153 MiB and every build died
//! with "No space left on device"; the gate had read RAM and CPU but never
//! disk.

use std::path::Path;
use std::time::Duration;

use crate::paths::AgentsHome;

/// Gap between two low-disk janitor runs. The refusal path and the daemon
/// arm share one stamp, so a burst of refused spawns sweeps once.
const LOW_DISK_SWEEP_GAP: Duration = Duration::from_secs(10 * 60);

/// Free GB on the volume holding `path`, as an unprivileged writer sees it.
pub fn free_disk_gb(path: &Path) -> Option<f64> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut buf: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is NUL-terminated and `buf` is a valid out pointer.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut buf) } != 0 || buf.f_frsize == 0 {
        return None;
    }
    Some(buf.f_bavail as f64 * buf.f_frsize as f64 / 1e9)
}

/// The decision core, pure so a test needs no full disk. `<= 0` disables the
/// floor; an unreadable volume passes (fail open, as the RAM term does).
pub(crate) fn disk_floor_term(free_gb: Option<f64>, floor_gb: f64) -> Option<String> {
    if floor_gb > 0.0 && free_gb.is_some_and(|f| f < floor_gb) {
        return Some(format!(
            "free disk {:.1}GB is below the min_free_disk_gb floor {floor_gb:.1}GB",
            free_gb.unwrap()
        ));
    }
    None
}

/// What a refused spawn tells the caller about the janitor.
pub const JANITOR_NOTE: &str = "the daemon janitor (fno doctor reclaim --apply) runs now that free space is under the floor, at most once per 10 minutes; run it by hand to free space sooner";

/// The daemon arm: read the volume each tick and run the janitor when it is
/// under the floor. Runs on the off-loop sweep thread, never on a spawn.
pub fn maybe_sweep(home: &AgentsHome, floor_gb: f64) {
    if disk_floor_term(free_disk_gb(home.root()), floor_gb).is_some() {
        let _ = crate::reclaim::run_low_disk_sweep(home, LOW_DISK_SWEEP_GAP);
    }
}

#[cfg(test)]
#[path = "disk_floor_tests.rs"]
mod tests;
