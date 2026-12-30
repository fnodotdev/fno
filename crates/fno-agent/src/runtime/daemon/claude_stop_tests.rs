// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use crate::claude_roster::RosterWorker;

fn roster_with(session_id: &str, pid: Option<u32>) -> ClaudeRoster {
    let mut roster = ClaudeRoster {
        proto: 1,
        supervisor_pid: Some(4242),
        updated_at: None,
        workers: Default::default(),
    };
    let worker = RosterWorker {
        job_id: String::new(),
        session_id: session_id.to_string(),
        pid,
        repl_pid: None,
        proc_start: None,
        pty_sock: None,
        pty_auth: None,
        cli_version: None,
        cwd: String::new(),
        worktree_path: None,
    };
    roster.workers.insert(worker.short_id().to_string(), worker);
    roster
}

fn start_of_every(pid: u32) -> Option<u64> {
    Some(u64::from(pid) + 7)
}

/// AC2-ERR: the supervisor pid and this daemon's pid are never targets.
#[test]
fn capture_target_refuses_the_supervisor_and_the_daemon() {
    let roster = roster_with("ee99ff00-7777-8888-9999-aaaabbbbcccc", Some(4242));
    assert!(
        capture_target(&roster, "ee99ff00", None, &[], &start_of_every).is_err(),
        "supervisor pid refuses"
    );
    let roster = roster_with(
        "ee99ff00-7777-8888-9999-aaaabbbbcccc",
        Some(std::process::id()),
    );
    assert!(
        capture_target(&roster, "ee99ff00", None, &[], &start_of_every).is_err(),
        "the daemon's own pid refuses"
    );
}

/// AC3-HP: a detached TERM-ignoring host and its child, captured as the
/// target, both end; the independent ps oracle decides death, and the
/// answer reports the signal.
#[tokio::test]
async fn end_survivors_ends_a_sigterm_ignoring_host_and_its_child() {
    // The host traps TERM and stays alive over a detached sleeper child
    // (the redirect keeps the pipe from holding anything open).
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg("trap '' TERM; sleep 60 >/dev/null 2>&1 & echo $$ $!; wait")
        .output()
        .expect("spawn detached pair");
    let fields: Vec<u32> = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect();
    let (host, child) = (fields[0], fields[1]);
    let start_of = |pid: u32| process_start_time(pid);
    // Both starts must read, or the test reaps both sleepers and skips:
    // an unreadable start would put a bogus token on a member, and that
    // member would then be skipped by the proof at signal time and LEAK.
    let (Some(host_start), Some(child_start)) = (start_of(host), start_of(child)) else {
        if let Some(host) = Pid::new(host) {
            host.signal(libc::SIGKILL);
        }
        if let Some(child) = Pid::new(child) {
            child.signal(libc::SIGKILL);
        }
        return;
    };
    let members = vec![(host, host_start), (child, child_start)];

    let (signalled, survivors) = end_survivors(&members).await;

    let ps_says_alive = |pid: u32| {
        std::process::Command::new("ps")
            .args(["-p", &pid.to_string()])
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .filter(|l| l.split_whitespace().next() == Some(&pid.to_string()))
                    .count()
                    > 0
            })
            .unwrap_or(false)
    };
    assert!(signalled, "an ask that did nothing leaves the signal to us");
    assert!(survivors.is_empty(), "no survivor survives SIGKILL");
    assert!(!ps_says_alive(host), "host gone by the oracle");
    assert!(!ps_says_alive(child), "child gone by the oracle");
}

/// AC3-ERR: a recorded start time that does not match the live process
/// sends no signal; the pid reads as recycled, not killed.
#[tokio::test]
async fn end_survivors_never_signals_a_recycled_pid() {
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg("sleep 60 >/dev/null 2>&1 & echo $!")
        .output()
        .expect("spawn detached sleeper");
    let pid: u32 = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .expect("sleeper pid");
    let Some(start) = process_start_time(pid) else {
        if let Some(pid) = Pid::new(pid) {
            pid.signal(libc::SIGKILL);
        }
        return;
    };
    let members = vec![(pid, start.wrapping_add(1))];

    let (signalled, survivors) = end_survivors(&members).await;

    assert!(!signalled, "a recycled pid takes no signal");
    assert!(survivors.is_empty(), "reported gone as recycled");
    let alive = std::process::Command::new("ps")
        .args(["-p", &pid.to_string()])
        .output()
        .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false);
    assert!(alive, "the process must still be alive");
    if let Some(pid) = Pid::new(pid) {
        pid.signal(libc::SIGKILL);
    }
}
