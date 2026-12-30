//! The bounded transport's spawn half: one child spawn, retried while the
//! failure is transient.
//!
//! `run_bounded` owns the wait, the kill, and the pipe drains; this module
//! owns only getting a child to exist. The retry lives here because a spawn
//! failure is the one transport outcome that says nothing about the read
//! itself: on a loaded machine (a CI runner mid-suite, a fleet host near its
//! process limit) `fork` answers EAGAIN for a binary that is perfectly
//! spawnable a millisecond later. The gh probe already retried exactly this
//! class at its own layer; one red CI run surfaced the same failure one layer
//! down, where no retry existed, and a healthy `pr-heal` run exited "unreadable
//! world" instead of refusing on the branch it was asked about. Absence stays
//! immediate: ENOENT is a fact about the disk, not about the moment.

use crate::pid::Pid;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;

/// The auth posture of one spawn: the default installation decision, a
/// token-less child, or the forced placement the rate-limit route retry
/// uses (the refused bucket is the exported token's, so overriding it for
/// that one attempt is the point).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AppAuth {
    Default,
    Without,
    Forced,
}

/// Attempts per spawn, and the pause between them: the same shape as the gh
/// probe's loop, which exists for the same reason (ETXTBSY clears in
/// milliseconds).
const SPAWN_ATTEMPTS: u32 = 3;
const RETRY_PAUSE: std::time::Duration = std::time::Duration::from_millis(5);

/// ENOENT is the one spawn error worth classifying as stable: it says the
/// binary is not there and will still not be there in 5ms, and it is the one
/// the shell fallback in `run_probe` has to see on attempt one. Everything
/// else retries. Most of that set really is moment-shaped (EAGAIN under fork
/// pressure, ETXTBSY while the binary is still being written, EMFILE at the
/// fd ceiling), but not all of it: EACCES on a mode-644 file is as stable as
/// ENOENT and still burns all three attempts. That is the deliberate trade.
/// Enumerating every stable errno is how one gets sorted into the wrong
/// bucket; the bound is what makes guessing wrong cheap - two extra forks and
/// 10ms on a binary that was never going to run.
fn failure_is_transient(kind: std::io::ErrorKind) -> bool {
    kind != std::io::ErrorKind::NotFound
}

/// Spawn `bin args` in `cwd` for the bounded transport: null stdin, piped
/// stdout/stderr, own process group, transient spawn failures retried. The
/// error is the LAST attempt's kind, so a stable failure surfaces as itself.
pub(crate) fn spawn_bounded(
    bin: &OsStr,
    args: &[&str],
    cwd: &Path,
) -> Result<std::process::Child, std::io::ErrorKind> {
    spawn_bounded_flagged(bin, args, cwd, true, &[]).map(|(child, _)| child)
}

/// `spawn_bounded` plus whether the child carries an installation token: a
/// caller that reads the child's result can retry a 404-shaped failure once
/// without the token, which covers a stale installation scope.
pub(crate) fn spawn_bounded_flagged(
    bin: &OsStr,
    args: &[&str],
    cwd: &Path,
    allow_app_token: bool,
    env: &[(&str, &str)],
) -> Result<(std::process::Child, bool), std::io::ErrorKind> {
    spawn_bounded_auth(
        bin,
        args,
        cwd,
        if allow_app_token {
            AppAuth::Default
        } else {
            AppAuth::Without
        },
        env,
    )
}

/// `spawn_bounded_flagged` over the three auth postures. `Forced` places
/// the installation token even over an exported operator token: it is only
/// ever reached from the rate-limit route retry, where the exported
/// token's bucket is the capacity GitHub just refused.
pub(crate) fn spawn_bounded_auth(
    bin: &OsStr,
    args: &[&str],
    cwd: &Path,
    auth: AppAuth,
    env: &[(&str, &str)],
) -> Result<(std::process::Child, bool), std::io::ErrorKind> {
    let mut cmd = crate::pr_status::quota::helper_command(bin, args, cwd);
    cmd.envs(env.iter().copied());
    let injected = match auth {
        AppAuth::Default => crate::github_app::inject(&mut cmd, bin),
        AppAuth::Without => false,
        AppAuth::Forced => crate::github_app::inject_forced(&mut cmd, bin),
    };
    spawn_bounded_command(cmd).map(|child| (child, injected))
}

/// Spawn a fully built `Command` under the same contract: null stdin, piped
/// stdout/stderr, own process group, transient spawn failures retried. A
/// caller that needs env or a non-quota binary builds the Command itself and
/// lands here, so the retry and group rules keep one home.
pub(crate) fn spawn_bounded_command(
    mut cmd: std::process::Command,
) -> Result<std::process::Child, std::io::ErrorKind> {
    use std::os::unix::process::CommandExt;

    let mut attempt = 0;
    loop {
        if crate::bounded_cmd::push_deadline_expired() {
            return Err(std::io::ErrorKind::TimedOut);
        }
        let spawned = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn();
        match spawned {
            Ok(child) => return Ok(child),
            Err(e) if !failure_is_transient(e.kind()) => return Err(e.kind()),
            Err(e) => {
                attempt += 1;
                if attempt >= SPAWN_ATTEMPTS {
                    return Err(e.kind());
                }
                std::thread::sleep(crate::bounded_cmd::push_deadline_remaining(RETRY_PAUSE));
            }
        }
    }
}

/// SIGKILL a process group, ignoring "already gone".
pub(crate) fn killpg(pgid: i32) {
    if let Ok(pgid) = Pid::try_from(i64::from(pgid)) {
        // ESRCH is expected once every member has exited and is deliberately
        // ignored.
        let _ = pgid.signal_group(libc::SIGKILL);
    }
}

/// SIGKILL the child's whole process group, then reap it. A probe pipeline's
/// grandchildren hold the stderr pipe open; killing only the direct child would
/// leave the drain thread blocked on a pipe that never reaches EOF.
pub(crate) fn kill_process_group(child: &mut std::process::Child) {
    killpg(Pid::from_child(child).as_raw());
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether `child` has exited, read without reaping it. `waitid` with
/// `WNOWAIT` leaves the exited leader a zombie, so its pid and group id stay
/// reserved until the caller's own wait, and a group kill in that window
/// cannot reach a process that reused the id. EINTR reads as "not yet" and
/// the next poll asks again: the capture core kills the group on an `Err`,
/// and a stray signal must not kill a running merge. ECHILD stays an error.
pub(crate) fn exited_unreaped(child: &std::process::Child) -> std::io::Result<bool> {
    // SAFETY: siginfo_t is plain old data, and all zeroes is a valid value.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let pid: libc::id_t = Pid::from_child(child).as_u32();
    // SAFETY: `info` is a live siginfo_t that waitid writes through the
    // pointer; WNOWAIT leaves the child waitable.
    let rc = unsafe {
        libc::waitid(
            libc::P_PID,
            pid,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return match err.kind() {
            std::io::ErrorKind::Interrupted => Ok(false),
            _ => Err(err),
        };
    }
    // SAFETY: waitid returned 0, so `info` holds the child's exit record or,
    // under WNOHANG with nothing to report, the zeroes it started with.
    Ok(unsafe { info.si_pid() } != 0)
}

#[cfg(test)]
#[path = "bounded_spawn_tests.rs"]
mod tests;
