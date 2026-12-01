//! The `target-status` door at the command boundary. The contract lives in
//! the door's stdin discrimination, so the proof spawns the real binary:
//! an empty pipe is the argv door, bytes are the transport parse.

use std::io::Write;
use std::process::{Command, Stdio};

fn status_stdin(payload: &str) -> (i32, String, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut child = Command::new(env!("CARGO_BIN_EXE_fno-agent"))
        .arg("target-status")
        .env("FNO_REPO_ROOT", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fno-agent");
    child
        .stdin
        .as_mut()
        .expect("piped stdin")
        .write_all(payload.as_bytes())
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn an_empty_pipe_renders_the_argv_report_at_the_command_boundary() {
    // The shipped refusal: a bare non-TTY call arrived with zero bytes on
    // inherited stdin, the transport mode parsed them, and the door answered
    // `bad payload: EOF` at exit 3. A human terminal never saw it, so every
    // agent shell was locked out of the orientation report. The empty pipe
    // must render the argv report: exit 0, no parse refusal, the report
    // lines on stdout. Whitespace is the same bare call.
    let (code, stdout, stderr) = status_stdin("");
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(!stderr.contains("bad payload"), "{stderr}");
    assert!(stdout.contains("node:"), "{stdout}");

    let (code, stdout, stderr) = status_stdin("  \n\t\n");
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("node:"), "{stdout}");

    // A real command_call payload keeps the transport contract: one JSON
    // object naming the lines back.
    let (code, stdout, _stderr) = status_stdin(r#"{"root": "/"}"#);
    assert_eq!(code, 0);
    assert!(stdout.contains("\"lines\""), "{stdout}");

    // A payload with bytes that is not JSON still refuses: the parse error
    // is the payload path's own contract, not the empty pipe's.
    let (code, _stdout, stderr) = status_stdin("not json");
    assert_eq!(code, 3);
    assert!(stderr.contains("bad payload"), "{stderr}");
}
