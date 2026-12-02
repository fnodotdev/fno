use super::*;
use std::time::Instant;

fn stub(body: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    crate::write_exec_stub(dir.path(), "fno", body);
    dir
}

#[test]
fn next_happy_path_enriches_resolved_cwd() {
    let dir = stub(
            "#!/bin/sh\ncase \"$2 $3\" in\n  next*) printf '%s' '{\"id\":\"x-1\",\"cwd\":\"/raw\"}' ;;\n  get*) printf '%s' '{\"id\":\"x-1\",\"_resolved_cwd\":\"/mapped\"}' ;;\nesac\n",
        );
    let args = vec!["--project".to_string(), "fno".to_string()];
    let fno_stub = dir.path().join("fno");
    let receipt = select_read(Kind::Next, &args, fno_stub.as_os_str(), 5);
    assert_eq!(receipt.status, "ok");
    assert_eq!(receipt.bound_s, Some(5));
    assert_eq!(receipt.answer.unwrap()["_resolved_cwd"], "/mapped");
}

#[test]
fn stalled_selection_is_unmeasured_at_the_bound() {
    // No exec: sleep is a grandchild holding the piped stdout, the shape
    // a wrapper-script stand-in produces. The bound must still hold.
    let dir = stub("#!/bin/sh\nsleep 3\n");
    let started = Instant::now();
    let args = vec!["--project".to_string(), "fno".to_string()];
    let fno_stub = dir.path().join("fno");
    let receipt = select_read(Kind::Next, &args, fno_stub.as_os_str(), 1);
    assert!(started.elapsed().as_secs_f32() < 2.5);
    assert_eq!(receipt.status, "unmeasured");
    assert_eq!(receipt.reason.as_deref(), Some("select-unmeasured"));
    assert!(receipt
        .detail
        .as_deref()
        .unwrap()
        .contains("project=fno bound=1s"));
}

#[test]
fn transient_store_failure_is_unmeasured_but_other_failure_is_error() {
    let transient = stub(
            "#!/bin/sh\nprintf '%*s' 200 '' | tr ' ' x >&2\nprintf '%s' ' store keeper unavailable; selection refused: stalled' >&2\nexit 1\n",
        );
    let args = vec!["--project".to_string(), "fno".to_string()];
    let fno_stub = transient.path().join("fno");
    let receipt = select_read(Kind::Next, &args, fno_stub.as_os_str(), 5);
    assert_eq!(receipt.status, "unmeasured");
    assert_eq!(receipt.reason.as_deref(), Some("select-unmeasured"));

    let ordinary = stub("#!/bin/sh\nprintf '%s' 'Error: graph unreadable' >&2\nexit 1\n");
    let fno_stub = ordinary.path().join("fno");
    let receipt = select_read(Kind::Next, &args, fno_stub.as_os_str(), 5);
    assert_eq!(receipt.status, "error");
    assert_eq!(receipt.reason.as_deref(), Some("next-error"));
}
