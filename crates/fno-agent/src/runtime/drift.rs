//! Daemon binary-version drift detection.
//!
//! The `fno-agent` daemon is a long-lived process. A `cargo install` (or any
//! rebuild) replaces the on-disk binary, but the *running* daemon keeps
//! executing its old code until it idle-exits or is killed, silently stranding
//! new features. This module is the drift *signal*: a fingerprint of the
//! executable a process is running, compared against the binary a client would
//! launch right now.
//!
//! The signal is a running-exe fingerprint (canonical path + mtime + size), NOT
//! `CARGO_PKG_VERSION` (Locked Decision #1): the package version rarely bumps in
//! development, where many features land at the same `0.1.0`. The fingerprint
//! catches any reinstall/rebuild, including a same-version dev build.
//!
//! This file holds only the *pure* pieces (fingerprint + classification) so the
//! `DriftState` matrix is unit-testable without a live daemon. The async
//! daemon-status probe that feeds it lives in [`crate::client::check_daemon_drift`].

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// A running-or-on-disk executable's identity, for drift comparison. The path is
/// canonicalized (so symlink vs target, `~/.cargo/bin` vs `target/debug`, are
/// compared apples-to-apples); `mtime_nanos`/`size` are compared only for
/// equality against a fingerprint of the SAME logical binary, so coarse clocks
/// only ever cost an advisory false verdict, never a crash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExeFingerprint {
    /// Canonicalized absolute path of the executable.
    pub path: PathBuf,
    /// File mtime as nanoseconds since the Unix epoch (i64 holds ~year 2262).
    pub mtime_nanos: i64,
    /// File size in bytes.
    pub size: u64,
}

impl ExeFingerprint {
    /// Stat `path` (canonicalizing it) into a fingerprint. Returns `None` on any
    /// error -- a missing file, a stat failure, or an mtime that does not fit an
    /// `i64` of nanoseconds. The caller treats `None` as `Unknown` (silent,
    /// never a false alarm); a drift check must never crash a `status`/`list`.
    pub fn of(path: &Path) -> Option<ExeFingerprint> {
        let canon = std::fs::canonicalize(path).ok()?;
        let meta = std::fs::metadata(&canon).ok()?;
        let mtime = meta.modified().ok()?;
        let nanos = mtime.duration_since(UNIX_EPOCH).ok()?.as_nanos();
        let mtime_nanos = i64::try_from(nanos).ok()?;
        Some(ExeFingerprint {
            path: canon,
            mtime_nanos,
            size: meta.len(),
        })
    }

    /// Fingerprint the current process's own executable. The daemon calls this
    /// once at startup to record what it is running; `None` if `current_exe()`
    /// or the stat fails (the daemon then reports no fingerprint, and every
    /// client check fails safe to `Unknown`).
    pub fn current() -> Option<ExeFingerprint> {
        ExeFingerprint::of(&std::env::current_exe().ok()?)
    }
}

/// The verdict of a drift check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriftState {
    /// The running binary matches the binary a client would launch now.
    Fresh,
    /// The running binary differs (path OR content) from the on-disk launch
    /// target -- the daemon is stale and should be restarted.
    Drifted {
        running: ExeFingerprint,
        on_disk: ExeFingerprint,
    },
    /// No daemon is running; nothing can be stale. (Decided by the async wrapper
    /// before [`classify`] is called.)
    DaemonDown,
    /// The check could not be completed: a stat/`current_exe` error, or the
    /// daemon reported no fingerprint. Silent by design -- never a warning, so a
    /// drift-check failure never cries wolf.
    Unknown,
}

/// Pure classification: compare the daemon's reported `running` fingerprint to
/// the client's fresh `on_disk` fingerprint of the binary it would launch now.
///
/// A `None` on either side yields [`DriftState::Unknown`] (fail-safe). Otherwise
/// any difference in canonical path, mtime, or size is [`DriftState::Drifted`].
/// Path drift and content drift are both "drifted" -- the remedy
/// (`fno agent restart`) is the same either way. [`DriftState::DaemonDown`] is
/// never produced here; the async wrapper decides it from the status probe.
pub fn classify(running: Option<&ExeFingerprint>, on_disk: Option<&ExeFingerprint>) -> DriftState {
    match (running, on_disk) {
        (Some(r), Some(d)) => {
            if r.path != d.path || r.mtime_nanos != d.mtime_nanos || r.size != d.size {
                DriftState::Drifted {
                    running: r.clone(),
                    on_disk: d.clone(),
                }
            } else {
                DriftState::Fresh
            }
        }
        // Daemon reported no fingerprint, or the on-disk stat failed: no basis to
        // prove drift, so stay silent rather than warn on a guess.
        _ => DriftState::Unknown,
    }
}

/// Self-drift for a long-lived process: compare the fingerprint the process
/// captured at startup against what its own executable path holds NOW. This
/// is the census question ("is this running process an older build than the
/// binary it was launched from?"), answered without a daemon round-trip.
pub fn self_drift(startup: &ExeFingerprint) -> DriftState {
    classify(Some(startup), ExeFingerprint::of(&startup.path).as_ref())
}

/// The one-word label every consumer prints. No second rule.
pub fn drift_label(state: &DriftState) -> &'static str {
    match state {
        DriftState::Fresh => "fresh",
        DriftState::Drifted { .. } => "drifted",
        DriftState::DaemonDown | DriftState::Unknown => "unknown",
    }
}

/// The live store keeper's path note (x-aaaa AC13): name the path the keeper
/// runs from, and mark it against the installed release path. The keeper's
/// identity comes from the footprint payload's `top` array - its own argv
/// string - so no new probe is needed. The note always names the path (a
/// positive marker), and marks it "not the installed release path" whenever
/// that equality cannot be proven, not only when drift is proven.
pub fn keeper_path_note(top_commands: &[String], installed_exe: Option<&Path>) -> Option<String> {
    let argv0 = top_commands.iter().find_map(|command| {
        let mut words = command.split_whitespace();
        let program = words.next()?;
        if Path::new(program).file_name()?.to_str()? != "fno-agent" {
            return None;
        }
        if !words.any(|word| word == "--store-keeper") {
            return None;
        }
        Some(program)
    })?;
    let running = ExeFingerprint::of(Path::new(argv0));
    let installed = installed_exe.and_then(ExeFingerprint::of);
    let kind = match (running, installed) {
        (Some(r), Some(d)) if r.path == d.path => "the installed release path",
        _ => "not the installed release path",
    };
    Some(format!("store keeper: {argv0} ({kind})"))
}

/// Format the agent-actionable drift warning, or `None` when there is nothing to
/// warn about (`Fresh`/`DaemonDown`/`Unknown`). The message is advisory and
/// names the exact remedy command. The caller routes it to **stderr** only, so a
/// `--json` stdout consumer is never contaminated (Locked Decision #5).
///
/// `pid` is the running daemon's pid when the caller has it (the `status`
/// surface does); it is woven into the message for a more actionable warning and
/// omitted otherwise.
pub fn drift_warning(state: &DriftState, pid: Option<u32>) -> Option<String> {
    match state {
        DriftState::Drifted { .. } => {
            let who = match pid {
                Some(p) => format!("the running daemon (pid {p})"),
                None => "the running daemon".to_string(),
            };
            Some(format!(
                "fno agent: {who} is an older build than the installed binary; \
                 run `fno agent restart` to pick up the new build (it restarts \
                 the daemon only and keeps PTY workers)."
            ))
        }
        DriftState::Fresh | DriftState::DaemonDown | DriftState::Unknown => None,
    }
}

#[cfg(test)]
#[path = "drift_tests.rs"]
mod tests;
