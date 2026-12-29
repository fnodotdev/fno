use super::*;

#[test]
fn missing_binary_is_an_err_not_none() {
    let cmd = std::process::Command::new("/nonexistent/fno-binary-for-tests");
    let err = output_with_timeout_result(cmd, 5).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn the_method_form_bounds_a_builder_chain() {
    let dir = tempfile::tempdir().unwrap();
    let stub = crate::write_exec_stub(dir.path(), "m", "#!/bin/bash\nsleep 30\n");
    let started = std::time::Instant::now();
    let out = std::process::Command::new(&stub)
        .output_bounded(1)
        .expect("bash stub must spawn");
    assert!(!out.status.success(), "a killed child must read failed");
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}

// Model: 1 child, 1 grandchild.
#[test]
fn a_cut_read_is_an_error_not_a_success() {
    let dir = tempfile::tempdir().unwrap();
    let stub = crate::write_exec_stub(dir.path(), "c", "#!/bin/sh\n(sleep 30) &\nprintf ok\n");
    let started = std::time::Instant::now();
    let err = std::process::Command::new(&stub)
        .output_bounded(1)
        .expect_err("a held pipe must cut the read");
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    let text = err.to_string();
    assert!(text.starts_with("output cut:"), "{text}");
    assert!(text.ends_with("after exit 0"), "{text}");
}

// Model: 1 child that never reads, 256 KiB of input.
#[test]
fn a_child_that_never_reads_its_input_still_returns_at_the_bound() {
    let dir = tempfile::tempdir().unwrap();
    let stub = crate::write_exec_stub(dir.path(), "n", "#!/bin/sh\nexec sleep 30\n");
    let started = std::time::Instant::now();
    let input = "x".repeat(256 * 1024);
    let out = output_with_timeout_stdin(std::process::Command::new(&stub), 1, &input)
        .expect("sh stub must spawn");
    assert!(!out.status.success(), "a killed child must read failed");
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}

// Model: 1 writing child, 1 grandchild, a caller that retries a failed write.
#[test]
fn a_write_cut_after_exit_0_is_not_run_again() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("writes");
    let body = format!(
        "#!/bin/sh\necho w >> '{}'\n(sleep 30) &\nexit 0\n",
        log.display()
    );
    let stub = crate::write_exec_stub(dir.path(), "w", &body);
    let started = std::time::Instant::now();
    for _ in 0..3 {
        let status =
            fno_proto::capture::status_of(std::process::Command::new(&stub).output_bounded(1));
        if status.is_ok_and(|status| status.success()) {
            break;
        }
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    let writes = std::fs::read_to_string(&log).unwrap();
    assert_eq!(writes.lines().count(), 1, "the write ran again: {writes:?}");
}
