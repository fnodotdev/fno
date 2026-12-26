//! Proves fno's own real daemon lane raises its open-file soft limit, not a
//! stand-in for it.
//!
//! The daemon runs inside the `fno` binary's own process (`fno agent
//! internal runtime daemon`, dispatched in process by `run_runtime_lane` in
//! src/main.rs) and never passes through fno-agent's own bin entry. This
//! test starts that real daemon lane and reads its own process's limit:
//! RLIMIT_NOFILE is process-wide, so every thread its tokio runtime spawns
//! shares the one value read here.

#![cfg(target_os = "linux")]
// Test harness: this child is the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
mod common;
use common::Scratch;

use std::fs;
use std::io::Read;
use std::process::Stdio;
use std::time::{Duration, Instant};

struct DaemonGuard(u32);

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        // SAFETY: this test owns the pid it recorded, and a signal to one's
        // own child by pid takes no pointer.
        unsafe {
            libc::kill(self.0 as libc::pid_t, libc::SIGKILL);
        }
    }
}

#[test]
fn the_real_daemon_starts_with_the_raised_nofile_limit() {
    let mut rlim = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: an out-param read into a stack-local rlimit.
    let got = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rlim) };
    assert_eq!(got, 0, "this test process reads its own rlimit");
    let hard = rlim.rlim_max;
    // Lower only OUR soft limit to a known value below the floor, so the
    // daemon's starting point (inherited at fork) is known low: the raise
    // must visibly move it, not just happen to already sit above the floor.
    rlim.rlim_cur = 1024;
    // SAFETY: same stack-local rlimit, lowering only this process's own soft limit.
    let set = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &rlim) };
    assert_eq!(set, 0, "this test process lowers its own soft limit");
    let expected = if hard == libc::RLIM_INFINITY {
        65536
    } else {
        hard.min(65536)
    };

    let scratch = Scratch::new("nofile-cap-linux");
    let child = scratch
        .command()
        .args(["agent", "internal", "runtime", "daemon"])
        .current_dir(&scratch.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the real daemon lane starts");
    let _guard = DaemonGuard(child.id());

    let soft = poll_for_soft_limit(child.id(), expected, Duration::from_secs(10));

    assert_eq!(
        soft,
        Some(expected),
        "the real daemon's own process must carry the raised soft limit"
    );
    // `_guard` kills the daemon on drop. No `wait()` here: reaping it would
    // free its pid for reuse before the guard's own kill fires on it.
}

/// Polls `/proc/<pid>/limits` until it reads `expected` or `bound` elapses.
/// The file is readable from the moment the process forks, before its own
/// `main` has run far enough to raise the limit: a read that stops at the
/// first readable value, rather than the expected one, can catch that
/// pre-raise window and report a false negative.
fn poll_for_soft_limit(pid: u32, expected: u64, bound: Duration) -> Option<u64> {
    let deadline = Instant::now() + bound;
    let mut last = None;
    loop {
        last = read_soft_limit(pid).or(last);
        if last == Some(expected) {
            return last;
        }
        if Instant::now() >= deadline {
            return last;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Parses the `Max open files <soft> <hard> files` line of `/proc/<pid>/limits`.
fn read_soft_limit(pid: u32) -> Option<u64> {
    let mut text = String::new();
    fs::File::open(format!("/proc/{pid}/limits"))
        .ok()?
        .read_to_string(&mut text)
        .ok()?;
    text.lines()
        .find(|line| line.starts_with("Max open files"))?
        .split_whitespace()
        .nth(3)?
        .parse()
        .ok()
}
