use std::process::{Command, Stdio};

/// `Command::output` is disallowed (spawn seams); this reproduces it
/// through spawn + wait_with_output: stdin nulled, stdout/stderr piped.
fn run(bin: &str, args: &[&str]) -> std::process::Output {
    let state = tempfile::tempdir().expect("isolated command state");
    Command::new(bin)
        .args(args)
        .env("FNO_HOME", state.path())
        .env("FNO_AGENT_HOME", state.path().join("agents"))
        .env("FNO_STATE_DIR", state.path().join("state"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the binary")
        .wait_with_output()
        .expect("wait for the binary")
}

/// The tail carriers, one per line: a `--help` after a selector is the
/// pane payload's, never the family's. One committed list:
/// scripts/ci/help-walk-tails.tsv, read by both the walk (below) and the
/// unit test that pins the typed tree to it.
fn tail_carriers() -> Vec<String> {
    include_str!("../../../scripts/ci/help-walk-tails.tsv")
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}
#[test]
fn fno_clap_tree_answers_help_everywhere_except_tails() {
    let bin = env!("CARGO_BIN_EXE_fno");
    let mut walked = 0usize;
    for row in fno::cli_args::render_inventory().lines() {
        if row.starts_with('#') || row.is_empty() {
            continue;
        }
        let path = row.split('\t').next().expect("inventory row");
        if path == "(root)" {
            let out = run(bin, &["--help"]);
            assert_eq!(out.status.code(), Some(0), "fno --help must exit 0");
            walked += 1;
            continue;
        }
        let tails = tail_carriers();
        if tails.iter().any(|t| t == path) {
            continue;
        }
        let mut args: Vec<&str> = path.split(' ').collect();
        args.push("--help");
        let out = run(bin, &args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{path} --help must exit 0; stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        walked += 1;
    }
    assert!(walked > 25, "the walk covered only {walked} rows");
    for tail in tail_carriers() {
        assert!(
            fno::cli_args::render_inventory()
                .lines()
                .any(|row| row.split('\t').next() == Some(tail.as_str())),
            "named tail carrier {tail} must exist in the inventory"
        );
    }
}

/// The agents table's non-retired leaves, walked in-process and probed
/// through the real binary: the user path for every command the menu lists.
#[test]
fn fno_agents_table_leaves_answer_help() {
    let bin = env!("CARGO_BIN_EXE_fno");
    let mut failures = Vec::new();
    for (path, node) in fno::cli::agents_menu::walk(&fno::cli::agents_menu::ROOT) {
        if node.retired {
            continue;
        }
        let mut args: Vec<&str> = std::iter::once("agent")
            .chain(path.iter().copied())
            .collect();
        args.push("--help");
        let out = run(bin, &args);
        if out.status.code() != Some(0) {
            failures.push(format!(
                "fno agent {} --help exited {:?}; stderr: {}",
                path.join(" "),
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
        "every listed leaf must answer --help with exit 0:\n{}",
        failures.join("\n")
    );
}

/// Every live command-names row answers --help: the generic arm prints the
/// row's note and exits 0, so a help request never reaches a door that
/// would run real work on it.
#[test]
fn fno_tsv_rows_answer_help() {
    let bin = env!("CARGO_BIN_EXE_fno");
    let rows: Vec<Vec<&str>> = include_str!("../command-names.tsv")
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter(|l| l.split('\t').nth(1) == Some("live"))
        .map(|l| l.split('\t').next().expect("tsv row").split(' ').collect())
        .collect();
    assert!(
        rows.len() >= 20,
        "the tsv walk covered only {} rows",
        rows.len()
    );
    for path in &rows {
        let mut args: Vec<&str> = path.clone();
        args.push("--help");
        let out = run(bin, &args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "fno {} --help must exit 0; stderr: {}",
            path.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let menu = run(bin, &["config", "--help"]);
    assert!(menu.status.success());
    let menu = String::from_utf8_lossy(&menu.stdout);
    let commands: Vec<&str> = menu
        .lines()
        .filter(|line| line.starts_with("  "))
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert_eq!(commands.len(), 10, "{menu}");
    let mut paths: Vec<Vec<&str>> = commands
        .iter()
        .map(|command| vec!["config", *command, "--help"])
        .collect();
    paths.extend([
        vec!["doctor", "observer", "--help"],
        vec!["agent", "admit", "autonomy", "--help"],
    ]);
    for args in paths {
        let out = run(bin, &args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "fno {} must exit 0",
            args.join(" ")
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains(&format!(
                "fno {}",
                args.get(..args.len().saturating_sub(1))
                    .unwrap_or_default()
                    .join(" ")
            )),
            "wrong help for {}: {stdout}",
            args.join(" ")
        );
        assert!(
            !stdout.contains("fno agent overlay"),
            "overlay help leaked for {}",
            args.join(" ")
        );
    }
    for (old, new) in fno::command_names::moved_rows() {
        let mut old_args: Vec<&str> = old.split_whitespace().collect();
        old_args.push("--help");
        let mut new_args: Vec<&str> = new.split_whitespace().collect();
        new_args.push("--help");
        let before = run(bin, &old_args);
        let after = run(bin, &new_args);
        assert_eq!(before.status.code(), after.status.code(), "{old} -> {new}");
        assert_eq!(before.stdout, after.stdout, "{old} -> {new}");
        let notice =
            format!("fno {old} is now fno {new}; the old spelling goes after one release.\n");
        assert_eq!(
            String::from_utf8_lossy(&before.stderr),
            format!("{notice}{}", String::from_utf8_lossy(&after.stderr)),
            "{old}"
        );
    }
    let bad = run(bin, &["config", "paths", "bogus"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("fno config doctor --paths"));
}

/// The transcript door's own command table, walked against the real binary:
/// the advertised leaf and both sub-leaves answer help with exit 0 and usage
/// on stdout. The leaf walk above stops at menu rows; `send` and `receive`
/// live one level beneath them, and that is where `--help` was consumed as
/// data (x-02e6: the leaf exited 2, `send --help` searched for a session
/// literally named "--help").
#[test]
fn fno_transcript_door_answers_help_at_leaf_and_subleaves() {
    let bin = env!("CARGO_BIN_EXE_fno");
    for args in [
        vec!["agent", "registry", "transcript", "--help"],
        vec!["agent", "registry", "transcript", "send", "--help"],
        vec!["agent", "registry", "transcript", "receive", "--help"],
    ] {
        let out = run(bin, &args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "fno {} must exit 0; stderr: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !out.stdout.is_empty(),
            "fno {}: help must print usage to stdout",
            args.join(" ")
        );
    }
}
