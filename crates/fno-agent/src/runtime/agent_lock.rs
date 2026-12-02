//! The per-agent flock at `<registry-dir>/locks/<name>.lock`.
//!
//! ONE implementation, deliberately. This lived as three byte-identical
//! copies in `claude_ask`, `codex_ask` and `gemini_ask`, and the holder stamp
//! landed on one of them first. A stamp on one of N reachable implementations
//! is decorative: the other two leave a previous holder's JSON in the file, so
//! a waiter reports a dead pid as the live owner. Any harness that takes this
//! lock must take it through here.
//!
//! Not every harness does. `agy_ask` and `opencode_ask` acquire no per-agent
//! lock at all, so concurrent same-agent asks on those two do NOT serialize
//! (pre-existing; unchanged by the consolidation above). Wiring them up is a
//! behavior change for those lanes, not a refactor, so it is not done here.
//!
//! Byte-compatible with the Python side (`fno.agents.lock`), which takes the
//! same flock on the same path and parses the stamp written below.

use std::time::{Duration, Instant};

use crate::paths::AgentsHome;
use crate::pid::Pid;

/// RAII per-agent flock. The lock releases when this drops, and also when the
/// process exits: a POSIX flock belongs to the open file description, never to
/// the file's contents. A stale mtime on this path is not a held lock.
pub(crate) struct AgentLock {
    _file: std::fs::File,
}

fn lock_path(home: &AgentsHome, name: &str) -> std::path::PathBuf {
    home.root().join("locks").join(format!("{}.lock", name))
}

/// `" (held by pid N since T)"`, or `""` when the lock carries no readable
/// stamp. Mirror of Python's `AgentLockTimeout.holder_note`.
///
/// Stamping on every acquire and reading on no timeout path would leave the
/// stamp decorative for every harness that takes the lock through Rust: the
/// waiter that needs the holder's name is exactly the one that never gets it.
pub(crate) fn holder_note(home: &AgentsHome, name: &str) -> String {
    let raw = match std::fs::read_to_string(lock_path(home, name)) {
        Ok(raw) => raw,
        Err(_) => return String::new(),
    };
    let parsed: serde_json::Value = match serde_json::from_str(raw.lines().next().unwrap_or("")) {
        Ok(value) => value,
        Err(_) => return String::new(),
    };
    match (
        parsed.get("pid").and_then(serde_json::Value::as_u64),
        parsed
            .get("acquired_at")
            .and_then(serde_json::Value::as_str),
    ) {
        (Some(pid), Some(at)) if !at.is_empty() && pid_is_alive(pid) => {
            format!(" (held by pid {pid} since {at})")
        }
        _ => String::new(),
    }
}

/// True when `pid` names a live process. `EPERM` means it exists under another
/// uid, so that counts as alive.
///
/// `chokepoint::stamp` cannot clear a stamp when its own `set_len` fails, so a
/// previous holder's line can outlive it. Naming a dead pid is the
/// 31-hour-corpse misreading this stamp exists to end, told with more
/// authority than the bare mtime ever had, so the reader drops it.
pub(crate) fn pid_is_alive(pid: u64) -> bool {
    Pid::try_from(pid).is_ok_and(|pid| pid.exists())
}

/// Gone means the pid is dead, a zombie, or a DIFFERENT process than the
/// recorded incarnation. `pid_is_alive` alone calls a zombie alive (a
/// SIGKILLed-but-unreaped holder answers kill(pid,0) with 0) and a recycled
/// pid alive, so a lock ticket naming either never prunes and every later
/// waiter burns its whole budget behind it. A zombie closed its fds
/// at exit, so it can hold neither a flock nor a ticket. `recorded_start` is
/// the start time stamped when the holder registered (the lockfile's
/// pid + start incarnation contract); a live pid at a different start is a
/// recycled pid. A pid that signals but probes unreadable (another uid,
/// kernel task) stays conservatively alive.
pub(crate) fn pid_is_gone(pid: u64, recorded_start: Option<u64>) -> bool {
    if !pid_is_alive(pid) {
        return true;
    }
    match crate::process_probe::process_bsd(pid as u32) {
        Some((actual_start, zombie)) => {
            zombie || recorded_start.is_some_and(|recorded| recorded != actual_start)
        }
        None => false,
    }
}

impl AgentLock {
    pub(crate) fn acquire(home: &AgentsHome, name: &str, timeout: Duration) -> Result<Self, ()> {
        Self::acquire_inner(home, name, timeout, || {})
    }

    #[cfg(test)]
    fn acquire_with_after_open<F>(
        home: &AgentsHome,
        name: &str,
        timeout: Duration,
        after_open: F,
    ) -> Result<Self, ()>
    where
        F: FnOnce(),
    {
        Self::acquire_inner(home, name, timeout, after_open)
    }

    fn acquire_inner<F>(
        home: &AgentsHome,
        name: &str,
        timeout: Duration,
        after_open: F,
    ) -> Result<Self, ()>
    where
        F: FnOnce(),
    {
        let _ = std::fs::create_dir_all(home.root().join("locks"));
        let path = lock_path(home, name);
        let open = || {
            // truncate(false) so opening never clears a stamp the current holder
            // wrote; the stamp is replaced only after this process wins the lock.
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
                .map_err(|_| ())
        };
        let mut file = open()?;
        after_open();
        let deadline = Instant::now() + timeout;
        loop {
            match file.try_lock() {
                Ok(()) => {
                    if !same_lock_inode(&file, &path) {
                        let _ = file.unlock();
                        if Instant::now() >= deadline {
                            return Err(());
                        }
                        file = open()?;
                        continue;
                    }
                    crate::chokepoint::stamp(&file, crate::chokepoint::AGENT_ASK.name, name);
                    return Ok(Self { _file: file });
                }
                Err(_) => {
                    if Instant::now() >= deadline {
                        let _ = crate::chokepoint::report_expiry(
                            &crate::chokepoint::AGENT_ASK,
                            &path,
                            timeout,
                        );
                        return Err(());
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        }
    }
}

#[cfg(unix)]
fn same_lock_inode(file: &std::fs::File, path: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    let Ok(opened) = file.metadata() else {
        return false;
    };
    let Ok(current) = std::fs::metadata(path) else {
        return false;
    };
    (opened.dev(), opened.ino()) == (current.dev(), current.ino())
}

#[cfg(not(unix))]
fn same_lock_inode(_file: &std::fs::File, _path: &std::path::Path) -> bool {
    true
}

impl Drop for AgentLock {
    fn drop(&mut self) {
        // Clear the stamp BEFORE unlocking, while the flock is still ours. A
        // stamp that outlives its holder is the same lie the bare mtime told:
        // a released lock file that still names a pid and a time reads as
        // ownership, and `pid_is_alive` cannot refuse it while that pid is
        // still running. Mirror of Python's `hold_agent_lock` release.
        let _ = self._file.set_len(0);
        // std's inherent File::unlock (stable since Rust 1.89; the crate pins
        // rust-version = 1.89). Mirrors acquire()'s std locking.
        let _ = self._file.unlock();
    }
}

#[cfg(test)]
#[path = "agent_lock_tests.rs"]
mod tests;
