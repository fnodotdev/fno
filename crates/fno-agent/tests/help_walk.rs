//! The help walk: `fno-agent --help` and one `--help` per help-displayed
//! routable command exit 0, and so does every binary-direct door committed
//! in direct-doors.txt.

use std::process::{Command, Stdio};

/// `Command::output` is disallowed (spawn seams); this reproduces it
/// through spawn + wait_with_output: stdin nulled, stdout/stderr piped.
fn run(bin: &str, args: &[&str]) -> std::process::Output {
    Command::new(bin)
        .args(args)
        .env("FNO_FRONT_DOOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the binary")
        .wait_with_output()
        .expect("wait for the binary")
}

#[test]
fn fno_agent_answers_help_on_every_routable_command() {
    let bin = env!("CARGO_BIN_EXE_fno-agent");
    let mut rows: Vec<&str> = vec!["-h", "help", "version"];
    rows.extend(
        fno_agent::spawn::usage::CLIENT_COMMAND_USAGE
            .iter()
            .map(|usage| {
                usage
                    .split_whitespace()
                    .next()
                    .expect("usage row starts with the command")
            }),
    );
    // One command word may carry several usage rows (rename's label and
    // --from-journal forms); the walk probes each word once.
    let mut commands: std::collections::BTreeSet<&str> = rows.into_iter().collect();
    commands.extend(
        include_str!("direct-doors.txt")
            .lines()
            .filter(|l| !l.is_empty()),
    );
    let mut failures = Vec::new();
    for command in &commands {
        let out = run(bin, &[command, "--help"]);
        if out.status.code() != Some(0) {
            failures.push(format!(
                "{command} --help exited {:?}; stderr: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .next()
                    .unwrap_or("")
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "every door must answer --help with exit 0:\n{}",
        failures.join("\n")
    );
}

#[test]
fn outstanding_leaves_print_their_own_usage() {
    let bin = env!("CARGO_BIN_EXE_fno-agent");
    let rows: [(&[&str], &str); 2] = [
        (
            &["compaction", "outstanding", "--help"],
            "usage: fno inbox outstanding [--json",
        ),
        (
            &["compaction", "outstanding", "ask", "--help"],
            "usage: fno inbox outstanding ask",
        ),
    ];
    for (args, needle) in rows {
        let out = run(bin, args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(stdout.contains(needle), "{args:?} printed: {stdout}");
    }
}

/// The command lines the rules send an agent to still print. Each argv is the
/// one the `fno` front door hands this binary.
#[test]
fn the_commands_the_rules_name_are_still_listed() {
    let bin = env!("CARGO_BIN_EXE_fno-agent");
    for (args, line) in [
        (&["backlog", "--help"][..], "\n  find "),
        (&["backlog", "--help"][..], "\n  update "),
        (&["do", "pr", "--help"][..], "status <pr>|main"),
        (&["do", "pr", "--help"][..], "wait <pr> [--until settled"),
        (&["target-start"][..], "fno do target start <node"),
    ] {
        let out = run(bin, args);
        let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        assert!(text.contains(line), "{args:?} lost {line:?}:\n{text}");
    }
}
