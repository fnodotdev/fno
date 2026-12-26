use super::*;

/// A person has to get out of this with the text alone, so it names the cause,
/// the narrow fix and the option that the start they typed takes.
#[test]
fn a_machine_where_codex_runs_nothing_says_why_and_what_works_for_each_start() {
    let _guard = crate::path_test_guard();
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let path = crate::path_with(cwd);
    let _path = crate::claims::EnvVarGuard::set("PATH", path.to_str().unwrap());
    let home = cwd.canonicalize().unwrap().join("{c}");
    let _home = crate::claims::EnvVarGuard::set("CODEX_HOME", home.to_str().unwrap());
    let rule = cwd.join("rule");
    let ask = |codex: &str, on: &str, reader: Reader| {
        crate::write_exec_stub(cwd, "codex", &format!("#!/bin/sh\n{codex}\n"));
        std::fs::write(&rule, on).unwrap();
        crate::codex_hidden::MOUNTS.set(true);
        let note = note_under(&rule, cwd, reader);
        crate::codex_hidden::MOUNTS.set(false);
        note
    };
    let refused = r#"case "$*" in *danger-full-access*) echo '/n [1]/codex'; exit ;; esac
echo 'bwrap: setting up uid map: Permission denied' >&2; exit 1"#;
    let full = "`--permission-mode danger-full-access:never`";
    for (reader, option) in [
        (Reader::Headless, "`--yolo`"),
        (Reader::Pane, "`--yolo`"),
        (Reader::Thread, full),
    ] {
        let line = ask(refused, "1\n", reader).unwrap();
        for part in ["Ubuntu's rule", "`fno doctor` shows the fix", option] {
            assert!(line.contains(part), "{part} in {line}");
        }
        assert!(!line.contains('\n') && !line.contains("sysctl"), "{line}");
        // Another cause: the file would not help.
        let line = ask(refused, "0\n", reader).unwrap();
        let said = "codex says `bwrap: setting up uid map: Permission denied`";
        assert!(line.contains(said) && line.contains(option), "{line}");
        assert!(!line.contains("fno doctor"), "{line}");
    }
    let shown = ask(refused, "1\n", Reader::Doctor).unwrap();
    for part in [
        FILE,
        r#"profile fno-codex "/n \[1\]/codex" flags=(unconfined) {"#,
        r#"/\{c\}/packages/app-server-daemon/releases/*/bin/codex" flags=(unconfined) {"#,
        // The person can replace only the copy in this home, not `/n [1]/codex`.
        &format!(
            ". You can write `{}/packages/app-server-daemon/releases`, so each program that can",
            home.display()
        ),
    ] {
        assert!(shown.contains(part), "{part} in {shown}");
    }
    let shown = ask(refused, "0\n", Reader::Doctor).unwrap();
    assert!(
        !shown.contains("profile") && shown.contains(full),
        "{shown}"
    );

    // It runs a command, does not know the question, or was ended.
    for codex in ["echo asked", "echo usage >&2; exit 2", "kill -9 $$"] {
        assert_eq!(ask(codex, "1\n", Reader::Thread), None, "{codex}");
    }
}
