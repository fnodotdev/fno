use super::*;

#[test]
fn kill_bounds_a_forking_sleeper() {
    let dir = tempfile::tempdir().unwrap();
    // No exec: sleep is a grandchild holding the piped stdout. The group
    // kill must still return the read inside its bound.
    let stub = crate::write_exec_stub(dir.path(), "s", "#!/bin/bash\nsleep 30\n");
    let started = std::time::Instant::now();
    let out = output_with_timeout_result(std::process::Command::new(&stub), 1)
        .expect("bash stub must spawn");
    let elapsed = started.elapsed();
    assert!(!out.status.success(), "killed child must read failed");
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "elapsed {elapsed:?}"
    );
}

#[test]
fn missing_binary_is_an_err_not_none() {
    let cmd = std::process::Command::new("/nonexistent/fno-binary-for-tests");
    let err = output_with_timeout_result(cmd, 5).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
}
