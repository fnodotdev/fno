use super::*;

#[test]
fn head_is_served_in_ticket_order_and_dead_tickets_are_pruned() {
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("graph.json.lock");
    let first = register(&lock).unwrap();
    let second = register(&lock).unwrap();
    assert!(am_head(&first), "earliest ticket is head");
    assert!(!am_head(&second), "later ticket waits behind the head");
    // A dead waiter that registered first must not block the queue: the
    // scan that answers am_head also prunes it. No real process can hold
    // i32::MAX as a pid, so the ticket reads as dead deterministically.
    let dead = queue_dir(&lock).join(format!("{:020}-{:07}-0000", 1u64, i32::MAX as u64));
    std::fs::File::create_new(&dead).unwrap();
    assert!(!am_head(&second), "second waits behind the live first");
    assert!(am_head(&first), "first is head once the dead one is gone");
    assert!(!dead.exists(), "the scan pruned the dead ticket");
}

#[test]
fn recycled_pid_ticket_is_pruned_by_start_mismatch() {
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .expect("sleep spawns");
    let real_start = crate::process_probe::process_bsd(child.id())
        .expect("live child start readable")
        .0;
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("graph.json.lock");
    std::fs::create_dir_all(queue_dir(&lock)).unwrap();
    let stale = queue_dir(&lock).join(format!("{:020}-{:07}-0000", 1u64, child.id() as u64));
    std::fs::write(
        &stale,
        format!(
            "{{\"pid\":{},\"start\":{}}}",
            child.id(),
            real_start.wrapping_add(1)
        ),
    )
    .unwrap();
    let second = register(&lock).unwrap();
    assert!(
        am_head(&second),
        "a recycled pid's stale ticket pins no one"
    );
    assert!(!stale.exists(), "the scan pruned the recycled-pid ticket");
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn live_holder_ticket_with_matching_start_is_never_pruned() {
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .expect("sleep spawns");
    let start = crate::process_probe::process_bsd(child.id())
        .expect("live child start readable")
        .0;
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("graph.json.lock");
    std::fs::create_dir_all(queue_dir(&lock)).unwrap();
    let live = queue_dir(&lock).join(format!("{:020}-{:07}-0000", 1u64, child.id() as u64));
    std::fs::write(
        &live,
        format!("{{\"pid\":{},\"start\":{start}}}", child.id()),
    )
    .unwrap();
    let second = register(&lock).unwrap();
    assert!(
        !am_head(&second),
        "later waiter still waits behind a live head"
    );
    assert!(live.exists(), "the live holder ticket stays");
    let _ = child.kill();
    let _ = child.wait();
}
