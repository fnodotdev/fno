use super::*;

#[test]
fn a_loaded_machines_eagain_is_transient() {
    // EAGAIN maps to WouldBlock, the moment-shaped case. PermissionDenied
    // is the deliberate over-capture: EACCES is stable, and retrying it
    // anyway is what keeps this classifier a one-line rule.
    assert!(failure_is_transient(std::io::ErrorKind::WouldBlock));
    assert!(failure_is_transient(std::io::ErrorKind::PermissionDenied));
}

/// This module is only worth having if `loopcheck` actually routes
/// through it, so the guard for that lives here rather than there. A
/// direct `.spawn()` in the loopcheck module is a transport with no retry
/// beneath it, and a transient EAGAIN there reports the world unreadable
/// on a machine that was merely busy: the exact failure this module
/// exists to delete.
///
/// The bug it retires was the class, not the instance. The retry landed
/// on `run_bounded` while `run_probe` kept its own bare `.spawn()`, so a
/// loaded fleet host still turned a healthy done_probe into BLOCKED and
/// held the stop gate. Both runners now route through the one spawner,
/// and the last direct spawn left the file entirely: the detached
/// notifier's spawn retired with the in-process notify port, and the
/// notify dispatch's one `fno mux notify` seam spawn is bounded (its
/// failures have no caller to retry to). `run_probe` and its tests now
/// live in acceptance_evidence.rs; the guard scans both production
/// halves.
#[test]
fn no_unretried_spawn_outside_the_bounded_spawner() {
    fn production(source: &'static str) -> &'static str {
        source
            .split("\nmod tests {")
            .next()
            .expect("test module marker")
    }
    let loopcheck = crate::loopcheck::production_source();
    let acceptance = production(include_str!("../gate/acceptance_evidence.rs"));
    // run_bounded moved to its own module; the routed call site moved
    // with it, so the guard scans that production half too.
    let bounded_read = production(include_str!("../gate/loopcheck/bounded_run.rs"));
    // Positive control first: a zero-hit scan of the wrong haystack reads
    // identical to a clean one, so prove the routed sites are in view
    // before trusting the count below.
    assert!(
        bounded_read
            .matches("crate::bounded_spawn::spawn_bounded_auth(")
            .count()
            >= 1,
        "run_bounded must route through the one spawner"
    );
    assert!(
        acceptance
            .matches("crate::bounded_spawn::spawn_bounded(")
            .count()
            >= 1,
        "run_probe must route through the one spawner"
    );
    assert_eq!(
        loopcheck.matches(".spawn()").count(),
        0,
        "loopcheck spawns only through bounded_spawn; the crate's one \
             detached direct spawn lives in operator_notice, and a new direct \
             spawn here routes through spawn_bounded or amends this guard"
    );
    assert_eq!(
        bounded_read.matches(".spawn()").count(),
        0,
        "bounded_read spawns only through bounded_spawn; a new direct \
             spawn here routes through spawn_bounded or amends this guard"
    );
    assert_eq!(
        acceptance.matches(".spawn()").count(),
        0,
        "acceptance_evidence spawns only through bounded_spawn; a new \
             direct spawn here routes through spawn_bounded or amends this guard"
    );
}

#[test]
fn a_stable_spawn_error_terminates_as_itself_after_the_bounded_retries() {
    // A regular file with no execute bit answers EACCES on every attempt,
    // so this proves the retry loop TERMINATES and reports the real kind
    // rather than hanging or synthesizing one.
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("not-executable");
    std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
    let err = spawn_bounded(p.as_os_str(), &[], tmp.path())
        .err()
        .expect("a non-executable file cannot spawn");
    assert_eq!(err, std::io::ErrorKind::PermissionDenied);
}

// Model: 1 child, 0 bytes.
#[test]
fn before_reap_runs_while_the_leader_is_a_zombie() {
    use crate::bounded_cmd::OutputBounded;
    use std::os::unix::process::CommandExt;
    let child = std::process::Command::new("sh")
        .args(["-c", "exit 0"])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sh spawns");
    let seen = std::cell::RefCell::new(Vec::new());
    let limits = fno_proto::capture::Limits::until(
        std::time::Instant::now() + std::time::Duration::from_secs(10),
    );
    let got = fno_proto::capture::capture_with(
        child,
        None,
        limits,
        |_| panic!("the child exited"),
        |child| exited_unreaped(child),
        |child| {
            let stat = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &child.id().to_string()])
                .output_bounded(10)
                .expect("ps runs");
            seen.borrow_mut()
                .push(String::from_utf8_lossy(&stat.stdout).trim().to_string());
        },
    )
    .expect("capture");
    let seen = seen.into_inner();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(
        seen.first().is_some_and(|stat| stat.starts_with('Z')),
        "the leader was reaped early: {seen:?}"
    );
    assert!(got.output.status.success());
    assert_eq!(got.cut, None);
}
