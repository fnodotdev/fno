use super::*;

/// An agents row fixture: state word plus the pid claude reports only
/// while the process lives.
fn row(state: &str, pid: Option<u32>) -> Option<ClaudeAgentRow> {
    Some(ClaudeAgentRow::new("ee99ff00", Some(state)).with_pid(pid))
}

#[test]
fn torn_roster_read_is_unknown_not_gone() {
    let dir = std::env::temp_dir().join(format!("fno-roster-torn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("roster.json")).unwrap();
    assert_eq!(
        roster_lists_in(&dir.join("roster.json"), "ee99ff00", None),
        None,
        "a torn read is not an exited proof"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The survivor path: a `stopped` row still naming a pid takes ONE
/// signal, and when the re-read stops reporting the pid the end is
/// confirmed. The signalled process is one the test itself spawned, with
/// the roster-start closure answering its true start time, so the
/// incarnation proof passes against a real, owned process.
#[test]
fn a_surviving_pid_signals_once_and_confirms_when_it_dies() {
    use std::process::{Command, Stdio};

    let mut sleeper = Command::new("sleep")
        .arg("60")
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn owned sleeper");
    let pid = sleeper.id();
    let Some(start) = crate::daemon::process_start_time(pid) else {
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        return;
    };
    let reads = std::cell::Cell::new(0u32);
    let confirmed = stop_claude_confirmed_with(
        "ee99ff00",
        None,
        &|_| true,
        &|_, _| Some(true),
        &|_| {
            let n = reads.get();
            reads.set(n + 1);
            if n == 0 {
                row("stopped", Some(pid))
            } else {
                row("stopped", None)
            }
        },
        &|_, probed| (probed == pid).then_some(start),
        &|_| {},
        15,
    );
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    assert!(confirmed, "the re-read without a pid is the proof");
    assert_eq!(reads.get(), 2, "one signal, one re-read");
}

/// Doubt refuses: with no recorded start token for the survivor's pid,
/// nothing is signalled and the row holds.
#[test]
fn an_unprovable_pid_refuses_without_a_signal() {
    let reads = std::cell::Cell::new(0u32);
    let confirmed = stop_claude_confirmed_with(
        "ee99ff00",
        None,
        &|_| true,
        &|_, _| Some(true),
        &|_| {
            reads.set(reads.get() + 1);
            row("stopped", Some(999_999_999))
        },
        &|_, _| None,
        &|_| {},
        15,
    );
    assert!(!confirmed, "no record, no signal");
    assert_eq!(reads.get(), 1, "one witness read, no re-read");
}
