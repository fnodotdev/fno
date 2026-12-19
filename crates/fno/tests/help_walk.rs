use std::io::Read;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Drain both pipes while bounding a help request that might execute a command.
fn run(bin: &str, args: &[&str]) -> std::process::Output {
    let mut command = Command::new(bin);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().expect("spawn the binary");
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).expect("read stdout");
        bytes
    });
    let err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).expect("read stderr");
        bytes
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll the binary") {
            break status;
        }
        if Instant::now() >= deadline {
            #[cfg(unix)]
            // SAFETY: process_group(0) made this child the leader of its own group.
            unsafe {
                if libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) != 0 {
                    let _ = child.kill();
                }
            }
            #[cfg(not(unix))]
            child.kill().expect("kill timed-out help request");
            break child.wait().expect("reap timed-out help request");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    std::process::Output {
        status,
        stdout: out.join().expect("stdout reader"),
        stderr: err.join().expect("stderr reader"),
    }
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
        let expected = format!("fno agent {}", path.join(" "));
        if out.status.code() != Some(0) || !String::from_utf8_lossy(&out.stdout).contains(&expected)
        {
            failures.push(format!(
                "fno agent {} --help exited {:?}; stdout: {}; stderr: {}",
                path.join(" "),
                out.status.code(),
                String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .next()
                    .unwrap_or(""),
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .next()
                    .unwrap_or("")
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "every listed command must answer with its own help and exit 0:\n{}",
        failures.join("\n")
    );
    let nested = run(bin, &["config", "accounts", "show", "--help"]);
    assert_eq!(nested.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&nested.stdout).contains("fno config accounts show"));
    let add = run(bin, &["config", "accounts", "add", "--help"]);
    assert_eq!(add.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&add.stdout).contains("fno config accounts add"));
    let plugins = run(bin, &["config", "plugins", "-h"]);
    assert_eq!(plugins.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&plugins.stdout).contains("Commands:"));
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
    let groups: &[&[&str]] = &[
        &["config"],
        &["config", "plugin"],
        &["config", "plugins"],
        &["config", "accounts", "combos"],
        &["config", "accounts", "benchmarks"],
        &["doctor"],
        &["doctor", "event"],
        &["inbox"],
        &["inbox", "user"],
        &["inbox", "approvals"],
        &["do"],
        &["do", "target"],
        &["mux", "pane"],
    ];
    let mut failures = Vec::new();
    let mut walked = 0;
    for group in groups {
        let mut args = group.to_vec();
        args.push("--help");
        let out = run(bin, &args);
        assert_eq!(out.status.code(), Some(0), "fno {} --help", group.join(" "));
        let menu = String::from_utf8(out.stdout).expect("group help is UTF-8");
        let rows = menu
            .split_once("Commands:")
            .expect("group help has command rows")
            .1;
        for line in rows.lines().skip_while(|line| line.trim().is_empty()) {
            let Some(row) = line.strip_prefix("  ") else {
                break;
            };
            let Some((name, _)) = row.split_once("  ") else {
                continue;
            };
            if name.is_empty() || name == "help" {
                continue;
            }
            let expected = format!("fno {} {name}", group.join(" "));
            let mut args = group.to_vec();
            args.extend([name, "--help"]);
            let out = run(bin, &args);
            let stdout = String::from_utf8_lossy(&out.stdout);
            if out.status.code() != Some(0) || !stdout.contains(&expected) {
                failures.push(format!(
                    "{expected}: exit {:?}, stdout: {}, stderr: {}",
                    out.status.code(),
                    stdout,
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            walked += 1;
        }
    }
    assert!(walked >= 70, "walked only {walked} advertised commands");
    assert!(
        failures.is_empty(),
        "advertised help failures:\n{}",
        failures.join("\n")
    );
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
