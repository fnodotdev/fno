//! The wait around an installer child: exit code, bound, and lock-holder parse.

use crate::install::bounded_install::{parse_lock_holders, run_group_bounded, Ended};
use std::process::Command;
use std::time::{Duration, Instant};

#[test]
fn a_child_that_exits_reports_its_code() {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "exit 7"]);
    let ended = run_group_bounded(&mut cmd, Duration::from_secs(30)).expect("spawns");
    assert_eq!(ended, Ended::Exited(7));
    assert_eq!(ended.code(), 7);
}

#[test]
fn a_child_past_the_bound_is_killed_with_its_group() {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "sleep 300 & wait"]);
    let started = Instant::now();
    let ended = run_group_bounded(&mut cmd, Duration::from_millis(300)).expect("spawns");
    assert_eq!(ended, Ended::TimedOut);
    assert_eq!(ended.code(), 1);
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn lock_holders_come_from_cargo_lock_names_only() {
    let lsof = "p42\ncrustc\nn/b/release/.cargo-lock\nn/b/other.rlib\np42\ncrustc\nn/b/release/.cargo-lock\np7\nccargo\nn/c/.cargo-build-lock\n";
    assert_eq!(
        parse_lock_holders(lsof),
        vec![
            "pid 42 (rustc) holds /b/release/.cargo-lock".to_string(),
            "pid 7 (cargo) holds /c/.cargo-build-lock".to_string(),
        ]
    );
}
