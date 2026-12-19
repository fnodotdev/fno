use super::pid_is_zombie;

#[test]
fn pid_is_zombie_reads_an_unreaped_exit_as_zombie_and_a_live_pid_as_not() {
    let mut child = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("exit 0")
        .spawn()
        .unwrap();
    let pid = child.id();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline && !pid_is_zombie(pid) {
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        pid_is_zombie(pid),
        "an exited, unwaited child reads as zombie"
    );
    assert!(
        !pid_is_zombie(std::process::id()),
        "a live pid is not zombie"
    );
    child.wait().unwrap();
}
