use std::io::{Read, Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Bound help requests that might accidentally execute the command.
fn run(bin: &str, args: &[&str]) -> std::process::Output {
    let state = tempfile::tempdir().expect("temporary help state");
    let mut stdout = tempfile::tempfile().expect("temporary stdout");
    let mut stderr = tempfile::tempfile().expect("temporary stderr");
    let mut command = Command::new(bin);
    command
        .args(args)
        .current_dir(state.path())
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout.try_clone().expect("clone stdout")))
        .stderr(Stdio::from(stderr.try_clone().expect("clone stderr")))
        .env("HOME", state.path())
        .env("FNO_HOME", state.path())
        .env("FNO_AGENT_HOME", state.path().join("agents"))
        .env("FNO_STATE_DIR", state.path().join("state"))
        .env("FNO_MUX_DIR", state.path().join("mux"))
        .env("GH_CONFIG_DIR", state.path().join("gh"))
        // The guide reads its text from the plugin: this checkout.
        .env(
            "CLAUDE_PLUGIN_ROOT",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../.."),
        )
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env_remove("FNO_AGENT_SELF")
        .env_remove("FNO_SESSION")
        .env_remove("OPENROUTER_API_KEY");
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().expect("spawn the binary");
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll the binary") {
            break status;
        }
        if Instant::now() >= deadline
            || stdout.metadata().expect("stdout metadata").len() > 16 * 1024 * 1024
            || stderr.metadata().expect("stderr metadata").len() > 16 * 1024 * 1024
        {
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
    let mut out = Vec::new();
    let mut err = Vec::new();
    stdout.seek(SeekFrom::Start(0)).expect("rewind stdout");
    stderr.seek(SeekFrom::Start(0)).expect("rewind stderr");
    stdout
        .take(16 * 1024 * 1024)
        .read_to_end(&mut out)
        .expect("read stdout");
    stderr
        .take(16 * 1024 * 1024)
        .read_to_end(&mut err)
        .expect("read stderr");
    // Each run has its own folder, and some answers name it. One name for it
    // lets two runs compare.
    let folder = state.path().display().to_string();
    let named = |text: Vec<u8>| {
        String::from_utf8_lossy(&text)
            .replace(&folder, "STATE")
            .into_bytes()
    };
    std::process::Output {
        status,
        stdout: named(out),
        stderr: named(err),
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

fn usage_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| line.trim_start().to_ascii_lowercase().starts_with("usage:"))
        .collect()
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
        // The mail group sits in this table and is typed at the root.
        let root = (path.first() != Some(&"mail")).then_some("agent");
        let mut args: Vec<&str> = root.into_iter().chain(path.iter().copied()).collect();
        args.push("--help");
        let out = run(bin, &args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let usages = usage_lines(&stdout);
        if out.status.code() != Some(0) || usages.len() != 1 {
            failures.push(format!(
                "fno {} exited {:?}; stdout: {}; stderr: {}",
                args.join(" "),
                out.status.code(),
                stdout.lines().next().unwrap_or(""),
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
    let plugins = run(bin, &["config", "plugin", "-h"]);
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
    for (command, expected) in [("update", "Field operators"), ("get", "--field")] {
        let out = run(bin, &["backlog", command, "--help"]);
        assert_eq!(out.status.code(), Some(0), "backlog {command} help");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(expected),
            "backlog {command} must retain {expected}"
        );
    }
    let unknown_mail = run(bin, &["mail", "bogus", "--help"]);
    assert_ne!(unknown_mail.status.code(), Some(0));
    assert!(
        unknown_mail.stdout.is_empty(),
        "unknown mail command printed stdout: {}",
        String::from_utf8_lossy(&unknown_mail.stdout)
    );
    let seeds: &[&[&str]] = &[
        &[],
        &["mail"],
        &["config", "accounts", "combos"],
        &["config", "accounts", "benchmarks"],
        &["mux", "pane"],
    ];
    let mut groups: Vec<Vec<String>> = seeds
        .iter()
        .map(|group| group.iter().map(|word| (*word).to_string()).collect())
        .collect();
    let mut failures = Vec::new();
    let mut walked = 0;
    let mut index = 0;
    let mut visited = std::collections::HashSet::new();
    while index < groups.len() {
        let group = groups.get(index).expect("group index").clone();
        index += 1;
        if !visited.insert(group.clone()) {
            continue;
        }
        let mut args: Vec<&str> = group.iter().map(String::as_str).collect();
        args.push("--help");
        let out = run(bin, &args);
        assert_eq!(out.status.code(), Some(0), "fno {} --help", group.join(" "));
        let menu = String::from_utf8(out.stdout).expect("group help is UTF-8");
        // These topics list commands that are typed without the topic word.
        let mut typed = group.clone();
        if let ["backlog", "admin" | "link" | "move"] = args.get(..2).unwrap_or_default() {
            typed.truncate(1);
        }
        let rows = menu
            .split_once("Commands:")
            .map_or(menu.as_str(), |(_, rows)| rows);
        for line in rows.lines().skip_while(|line| !line.starts_with("  ")) {
            let Some(row) = line.strip_prefix("  ") else {
                break;
            };
            let Some((name, _)) = row.split_once("  ") else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let expected = format!(
                "fno {}",
                typed
                    .iter()
                    .map(String::as_str)
                    .chain([name])
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            let mut args: Vec<&str> = typed.iter().map(String::as_str).collect();
            args.extend([name, "--help"]);
            let out = run(bin, &args);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let usages = usage_lines(&stdout);
            if out.status.code() != Some(0) || usages.len() != 1 {
                failures.push(format!(
                    "{expected}: exit {:?}, stdout: {}, stderr: {}",
                    out.status.code(),
                    stdout,
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            if name != "help" && out.status.code() == Some(0) && stdout.contains("\nCommands:\n") {
                let mut child = typed.clone();
                child.push(name.into());
                if child.len() > 8 {
                    failures.push(format!("group nesting exceeded eight levels: {expected}"));
                } else {
                    groups.push(child);
                }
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
        let out = run(bin, &old_args);
        assert_eq!(out.status.code(), Some(2), "{old} -> {new}");
        assert!(out.stdout.is_empty(), "{old} ran");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("fno {old} is now fno {new}. Nothing ran. If a script typed this, run fno update.\n"),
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

/// Bare `fno mux app` teaches itself: it names every operation word and a
/// guide, and that guide answers. The word list comes from the tree, so a new
/// word fails here until both texts name it.
#[test]
fn the_bare_app_refusal_names_every_word_and_a_guide_that_answers() {
    let bin = env!("CARGO_BIN_EXE_fno");
    let bare = run(bin, &["mux", "app"]);
    let refusal = String::from_utf8_lossy(&bare.stderr);
    assert_eq!(bare.status.code(), Some(2), "{refusal}");
    assert!(bare.stdout.is_empty());
    assert!(refusal.contains("`fno whoami guide app`"), "{refusal}");

    let guide = run(bin, &["whoami", "guide", "app"]);
    let text = String::from_utf8_lossy(&guide.stdout);
    assert_eq!(
        guide.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&guide.stderr)
    );
    assert!(text.starts_with("## App\n"), "{text}");

    let inventory = fno::cli_args::render_inventory();
    let words: Vec<&str> = inventory
        .lines()
        .filter_map(|row| row.split('\t').next()?.strip_prefix("mux app "))
        .collect();
    assert!(words.len() >= 8, "{words:?}");
    for word in words {
        assert!(refusal.contains(word), "the refusal lacks {word}");
        assert!(text.contains(word), "the guide lacks {word}");
    }
}

/// Every session start names these four. The words after `whoami` must reach
/// its render through the front door, which runs itself again on the way.
#[test]
fn whoami_guide_status_and_json_reach_their_render() {
    let bin = env!("CARGO_BIN_EXE_fno");
    let out = |args: &[&str]| {
        let out = run(bin, args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "fno {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    // The whole guide, its topic index, and no turn receipt after them.
    let guide = out(&["whoami", "guide"]);
    let (body, index) = guide
        .split_once("\nTopics: fno whoami guide <topic>\n")
        .expect("the topic index");
    let topics: Vec<&str> = index
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert_eq!(topics.len(), body.matches("\n## ").count(), "{index}");
    assert!(topics.contains(&"mail"), "{index}");
    // One topic is one section of it.
    let mail = out(&["whoami", "guide", "mail"]);
    assert!(mail.starts_with("## Mail\n"), "{mail}");
    assert_eq!(mail.matches("\n## ").count(), 0);
    assert!(body.contains(mail.trim_end()));

    // Only status carries the events tail, with the flag on either side.
    for (args, is_status) in [
        (&["whoami", "--json"][..], false),
        (&["-J", "whoami"][..], false),
        (&["whoami", "status", "--json"][..], true),
        (&["-J", "whoami", "status"][..], true),
    ] {
        let json: serde_json::Value = serde_json::from_str(&out(args)).expect("a JSON object");
        assert!(json.pointer("/project_root").is_some(), "{args:?}");
        assert_eq!(
            json.pointer("/events_tail").is_some(),
            is_status,
            "{args:?}"
        );
    }
    assert!(out(&["whoami", "status", "--help"]).starts_with("Usage: fno whoami status"));
}
