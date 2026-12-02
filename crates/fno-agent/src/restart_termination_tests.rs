use super::*;
use std::process::{Child, Command, Stdio};

/// Spawn a victim that ignores TERM (when `ignore_term`) and dies as an
/// ORPHAN: the perl parent forks and exits immediately, so the victim is
/// reparented to launchd, which reaps it the moment it dies. A direct
/// child of the test would sit as a zombie (its parent, the test, is
/// alive), and a zombie still answers kill(pid, 0), so the production
/// death probe would read it as alive forever. The old daemon's real
/// parent is a long-exited client, so production never sees this; the
/// orphan reproduces the launchd-reaped shape the probe expects.
/// The pid line is printed by the victim itself AFTER the disposition is
/// installed, so reading it races nothing.
fn spawn_victim(ignore_term: bool) -> (Child, u32) {
    // No arg at all for the default-disposition case: an empty-string arg
    // is still an @ARGV element, and one element is truthy in perl.
    let mut cmd = Command::new("perl");
    cmd.arg("-e")
            .arg("$|=1; my $pid=fork(); die \"fork: $!\" unless defined $pid; if(!$pid){ $SIG{TERM}='IGNORE' if @ARGV; print \"$$\\n\"; sleep 60; exit 0 } exit 0")
            .stdout(Stdio::piped());
    if ignore_term {
        cmd.arg("ignore");
    }
    let mut perl = cmd.spawn().expect("spawn victim parent");
    // One LINE, never read_to_string: the victim inherits the pipe write
    // end, so EOF arrives only when the victim itself exits.
    use std::io::BufRead;
    let mut out = String::new();
    std::io::BufReader::new(perl.stdout.take().unwrap())
        .read_line(&mut out)
        .expect("read victim pid");
    let pid: u32 = out.trim().parse().expect("victim pid is a number");
    (perl, pid)
}

fn cleanup(perl: &mut Child, pid: u32) {
    if let Some(pid) = Pid::new(pid) {
        pid.signal(libc::SIGKILL);
    }
    let _ = perl.wait();
}

#[tokio::test]
async fn terminate_confirmed_escalates_when_sigterm_is_ignored() {
    let (mut midman, pid) = spawn_victim(true);
    let start = crate::daemon::process_start_time(pid);
    let t = terminate_confirmed(
        Pid::new(pid).expect("victim pid in range"),
        start,
        Duration::from_secs(1),
    )
    .await
    .unwrap();
    assert!(matches!(t, Termination::Escalated), "got {t:?}");
    let waited = midman.wait().is_ok();
    assert!(
        waited,
        "the midman exits once the SIGKILLed victim is reaped"
    );
}

#[tokio::test]
async fn terminate_confirmed_never_escalates_a_pid_whose_start_time_no_longer_matches() {
    // AC1-ERR: the recorded start time no longer matches at the grace
    // bound -> the pid was recycled; no SIGKILL for a stranger.
    let (mut midman, pid) = spawn_victim(true);
    let t = terminate_confirmed(
        Pid::new(pid).expect("victim pid in range"),
        Some(1),
        Duration::from_secs(1),
    )
    .await
    .unwrap();
    let untouched = Pid::new(pid).is_some_and(|p| p.probe());
    cleanup(&mut midman, pid);
    assert!(matches!(t, Termination::Exited), "got {t:?}");
    assert!(untouched, "the recycled-pid occupant was never signalled");
}
