use super::*;
use std::process::Command;

fn self_create_ms() -> i64 {
    crate::claims::process_create_time_ms(std::process::id() as i32)
        .expect("the test process must have a readable create time")
}

/// A pid that is certainly absent: spawn `true`, wait for the exit, reuse
/// its number. Never a hard-coded pid, which could be live on some
/// machine and make the test pass by accident.
fn dead_pid() -> i32 {
    let mut child = Command::new("true")
        .spawn()
        .expect("spawn true for a dead pid");
    let pid = child.id() as i32;
    child.wait().expect("reap the true process");
    pid
}

fn ticket_at(dir: &Path, seq: u64, pid: i32, create_time: i64, machine: &str) -> PathBuf {
    let d = dir.join(format!("{seq:06}"));
    std::fs::create_dir_all(&d).expect("mkdir ticket");
    std::fs::write(
        d.join("holder"),
        format!(
            "pid={pid}\ncreate_time={create_time}\nhost=q-host\nmachine={machine}\nstarted=0\n"
        ),
    )
    .expect("stamp ticket");
    d
}

/// AC1-HP: with a live older ticket in the queue, a fresh contender's
/// admission decision is "enqueue behind it", never "attempt acquire".
/// Single-threaded and deterministic: the property under test is the
/// ordering decision, not the scheduler.
#[test]
fn a_fresh_contender_queues_behind_a_live_older_ticket() {
    let dir = queue_dir_for(Path::new("/tmp/claim-q-lap.lock"));
    let _ = std::fs::remove_dir_all(&dir);
    ticket_at(
        &dir,
        1,
        std::process::id() as i32,
        self_create_ms(),
        &crate::claims::machine_id(),
    );
    let t = enter(&dir).expect("enter");
    let pos = position(&t).expect("position");
    assert!(
        pos.index >= 1,
        "a width-1 caller must not attempt acquire: {pos:?}"
    );
    assert_eq!(pos.total, 2, "both live tickets count: {pos:?}");
    leave(t);
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC3-EDGE: a dead contender's ticket is reaped by the scan, and the
/// next live ticket is the front. A dead contender does not wedge the
/// queue.
#[test]
fn a_dead_ticket_is_reaped_and_never_blocks_the_queue() {
    let dir = queue_dir_for(Path::new("/tmp/claim-q-dead.lock"));
    let _ = std::fs::remove_dir_all(&dir);
    let corpse = ticket_at(&dir, 1, dead_pid(), 0, &crate::claims::machine_id());
    let t = enter(&dir).expect("enter");
    let pos = position(&t).expect("position");
    assert_eq!(pos.index, 0, "the live ticket is the front: {pos:?}");
    assert_eq!(pos.total, 1, "the dead ticket does not count: {pos:?}");
    assert!(!corpse.exists(), "the scan reaps the corpse it walks past");
    leave(t);
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC7-EDGE: a ticket stamped on another machine cannot be pid-probed,
/// so it is skipped - it never blocks a local waiter, and it is never
/// reaped (its owner may be live elsewhere).
#[test]
fn a_foreign_machine_ticket_is_skipped_never_ordered() {
    let dir = queue_dir_for(Path::new("/tmp/claim-q-foreign.lock"));
    let _ = std::fs::remove_dir_all(&dir);
    let foreign = ticket_at(
        &dir,
        1,
        std::process::id() as i32,
        self_create_ms(),
        "claim-q-test-foreign-machine",
    );
    let t = enter(&dir).expect("enter");
    let pos = position(&t).expect("position");
    assert_eq!(pos.index, 0, "the foreign ticket never blocks: {pos:?}");
    assert!(foreign.exists(), "an unprobeable ticket is never reaped");
    leave(t);
    let _ = std::fs::remove_dir_all(&dir);
}
