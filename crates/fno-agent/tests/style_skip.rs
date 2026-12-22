use std::process::Command;

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "The test runner bounds the local binary and the assertion checks stderr."
)]
fn skipped_inputs_refuse_with_a_recovery_for_the_input_mode() {
    let dir = tempfile::tempdir().unwrap();
    let body = "style-exception: legacy";
    std::fs::write(dir.path().join("note.md"), body).unwrap();
    for (args, expected) in [
        (
            ["--files", "note.md"],
            include_str!("golden/style/files_skipped_by_style_exception_exits_2.err"),
        ),
        (
            ["--text", body],
            include_str!("golden/style/style_exception_line_on_stdin.err"),
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_fno-agent"))
            .current_dir(dir.path())
            .arg("style-check")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(String::from_utf8(output.stderr).unwrap(), expected);
    }
}
