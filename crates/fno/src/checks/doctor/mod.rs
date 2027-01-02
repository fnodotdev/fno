//! Native `fno doctor`: the report the deleted `cli/src/fno/doctor.py`
//! answered, the bundle and plugin-file leaves, and the four opt-in flag
//! arms. The per-leaf front-door claim extends the `doctor_cost.rs`
//! classify shape: this module claims the bare report, `bundle`,
//! `plugin-file`, and the hidden op arms; `cost`, `update`, `event`,
//! `lint style|menu-caps`, `skill-diff` and `builds` are claimed by their
//! own classifiers earlier in `decide_role`; every other leaf
//! (`test`, `observer`, ...) returns None so its own classifier answers,
//! or the front door refuses it with a usage line.
//! `--context-audit` execs `fno-agent context-run --audit`: the same
//! in-process audit `context_run.rs` reads.

mod bind_canary;
mod bundle;
mod checkout_move;
mod human;
mod report;

use crate::pid::Pid;
use crate::process_admission::{OutputBounded, LOCAL_SECS};
use std::ffi::OsString;
use std::io::Write;

use serde_json::Value;

pub use bundle::run_bundle;
pub(crate) use report::{find_transcript_op, Blockers, Report};

/// What the front door should do with a `doctor ...` argv.
pub enum Claim {
    /// The native report / bundle / plugin-file / flag arms; the payload is
    /// the argv after `doctor`.
    Home(Vec<OsString>),
    /// `-h`/`--help`: the door answers the family usage itself. Help used to
    /// fall through to the Python forward, whose signpost handed it straight
    /// back; the pair ping-ponged until the process chain ate the machine.
    /// The payload is the usage text: the family's, or a leaf's own.
    Help(&'static str),
    /// A pure transport leaf: exec the fno-agent binary with this argv
    /// (label names the leaf for the exec refusal).
    AgentsExec(&'static str, Vec<OsString>),
}

/// The leaves this classifier never claims: their own classifiers in
/// `decide_role` answer them.
const FOREIGN_LEAVES: &[&str] = &["test", "route", "observer", "fanout"];

/// The usage `fno doctor -h` prints. Shape, not a leaf catalog: the catalog
/// drifts, and `fno --help` is the real menu.
pub const HELP_TEXT: &str = "\
fno doctor [leaf] [flags]

Install health and maintenance. Bare `fno doctor` prints the health
report. Leaves answer here (`fno update`, `fno doctor lint`,
`fno doctor event`, ...) or hand to their owning family; `fno --help`
lists every family.
";

/// The usage `fno doctor footprint --help` prints.
pub const FOOTPRINT_HELP: &str = "\
Usage: fno doctor footprint [--spawn-rate | --disk-writes] [--json] [--secs N]

Measure sustained fleet CPU, process count and spawn rate.

  --spawn-rate     report the process spawn rate
  --disk-writes    report the top disk writers by program with launch counts
  --vault <path>   with --disk-writes: the vault to attribute writes under
  --cause-only     print only the cause line (not with --spawn-rate or --disk-writes)
  --secs N         sampling window in seconds
  --json, -J       machine-readable output
";

pub fn classify(args: &[OsString]) -> Option<Claim> {
    if args.first()?.to_str()? != "doctor" {
        return None;
    }
    let second = args.get(1).and_then(|a| a.to_str());
    match second {
        None => Some(Claim::Home(vec![])),
        Some("-h") | Some("--help") => Some(Claim::Help(HELP_TEXT)),
        Some("schema") => None,
        Some("bundle") | Some("plugin-file") => Some(Claim::Home(args[1..].to_vec())),
        Some(word) if FOREIGN_LEAVES.contains(&word) => None,
        Some("evals") => {
            // The pure transport leaf: the tail rides byte-verbatim to the
            // evals dispatch (the deleted Python leaf inserted no flags),
            // and a bare leaf passes the word alone so the door prints its
            // own usage.
            let mut argv = vec![OsString::from("evals")];
            argv.extend(args[2..].iter().cloned());
            Some(Claim::AgentsExec("fno doctor evals", argv))
        }
        // The opt-in usage report rides the evals events preview door, so
        // it adds no fno-agent command.
        Some("telemetry") => {
            let mut argv = vec![
                OsString::from("evals"),
                OsString::from("events"),
                OsString::from("--report"),
            ];
            argv.extend(args.get(2..).unwrap_or(&[]).iter().cloned());
            Some(Claim::AgentsExec("fno doctor telemetry", argv))
        }
        Some("intel") => Some(Claim::AgentsExec(
            "fno doctor intel",
            vec![OsString::from("intel")],
        )),
        Some("stalls") => {
            let mut argv = vec![OsString::from("stalls")];
            argv.extend(args[2..].iter().cloned());
            // The deleted Python wrapper populated the event journals when the
            // caller named none (doctor_cli.py stalls_command); the fold
            // refuses an argv with no --events.
            let has_events = args[2..].iter().any(
                |a| matches!(a.to_str(), Some(w) if w == "--events" || w.starts_with("--events=")),
            );
            if !has_events {
                for path in stall_event_journals() {
                    argv.push(OsString::from("--events"));
                    argv.push(path.into_os_string());
                }
            }
            Some(Claim::AgentsExec("fno doctor stalls", argv))
        }
        Some("harness") => {
            // `harness-probe rubric <harness> [--live [--home <dir>]] [--json]` (the
            // Python leaf was a pure argv rewriter onto the binary).
            if args.len() < 3 {
                return None;
            }
            let mut argv = vec![OsString::from("harness-probe"), OsString::from("rubric")];
            argv.push(args[2].clone());
            let mut rest = args.iter().skip(3);
            while let Some(a) = rest.next() {
                match a.to_str() {
                    Some("--live") => argv.push(OsString::from("--live")),
                    Some("--json") | Some("-J") => argv.push(OsString::from("--json")),
                    Some("--home") => {
                        argv.push(OsString::from("--home"));
                        argv.push(rest.next()?.clone());
                    }
                    _ => return None,
                }
            }
            Some(Claim::AgentsExec("fno doctor harness", argv))
        }
        Some("harness-matrix") => {
            let mut argv = vec![OsString::from("harness-matrix")];
            for a in &args[2..] {
                match a.to_str() {
                    Some("--write") => argv.push(OsString::from("--write")),
                    _ => return None,
                }
            }
            Some(Claim::AgentsExec("fno doctor harness-matrix", argv))
        }
        // The diag-family leaves: pure transports onto the census op
        // (shrink law d-fe66560a: no new fno-agent client action).
        Some("footprint") => {
            if args
                .iter()
                .skip(2)
                .any(|a| matches!(a.to_str(), Some("-h") | Some("--help")))
            {
                return Some(Claim::Help(FOOTPRINT_HELP));
            }
            let spawn_rate = args.iter().any(|a| a.to_str() == Some("--spawn-rate"));
            let disk_writes = args.iter().any(|a| a.to_str() == Some("--disk-writes"));
            let mut argv = vec![
                OsString::from("census"),
                OsString::from(if disk_writes {
                    "--disk-writes"
                } else if spawn_rate {
                    "--spawn-rate"
                } else {
                    "--footprint"
                }),
            ];
            let mut i = 2;
            while i < args.len() {
                match args[i].to_str() {
                    Some("--json") | Some("-J") => argv.push(args[i].clone()),
                    Some("--cause-only") if !spawn_rate && !disk_writes => {
                        argv.push(OsString::from("--cause"))
                    }
                    Some("--spawn-rate") => {}
                    Some("--disk-writes") => {}
                    Some("--vault") if disk_writes => {
                        let Some(v) = args.get(i + 1) else {
                            return None;
                        };
                        argv.push(OsString::from("--vault"));
                        argv.push(v.clone());
                        i += 1;
                    }
                    Some("--secs") => {
                        let Some(v) = args.get(i + 1) else {
                            return None;
                        };
                        if v.to_str().and_then(|s| s.parse::<u64>().ok()).is_none() {
                            return None;
                        }
                        argv.push(OsString::from("--secs"));
                        argv.push(v.clone());
                        i += 1;
                    }
                    _ => return None,
                }
                i += 1;
            }
            Some(Claim::AgentsExec("fno doctor footprint", argv))
        }
        Some("lanes") => {
            let mut argv = vec![OsString::from("census"), OsString::from("--lanes")];
            for a in &args[2..] {
                match a.to_str() {
                    Some("--json") | Some("-J") => argv.push(a.clone()),
                    _ => return None,
                }
            }
            // The lanes door never prints a lane number past a dark sensor:
            // the census arm owns that refusal (exit 3).
            Some(Claim::AgentsExec("fno doctor lanes", argv))
        }
        Some("disk") => {
            let mut argv = vec![OsString::from("census"), OsString::from("--disk")];
            for a in &args[2..] {
                match a.to_str() {
                    Some("--json") | Some("-J") => argv.push(a.clone()),
                    _ => return None,
                }
            }
            Some(Claim::AgentsExec("fno doctor disk", argv))
        }
        // Pure transports: the Rust side already owns these commands; the
        // deleted Python legs only resolved the binary and copied flags.
        Some("bash-census") => {
            let mut argv = vec![OsString::from("bash-census")];
            let mut i = 2;
            while i < args.len() {
                match args[i].to_str() {
                    Some("--allow") | Some("--json") | Some("-J") => argv.push(args[i].clone()),
                    // The value-taking options ride with their value: a
                    // forwarded flag without it reads as an unknown argument.
                    Some("--days") | Some("--cwd") => {
                        argv.push(args[i].clone());
                        if let Some(v) = args.get(i + 1) {
                            argv.push(v.clone());
                        }
                        i += 1;
                    }
                    _ => return None,
                }
                i += 1;
            }
            Some(Claim::AgentsExec("fno doctor bash-census", argv))
        }
        Some("reclaim") => {
            let mut argv = vec![OsString::from("reclaim")];
            for a in &args[2..] {
                match a.to_str() {
                    Some("--apply") | Some("-v") => argv.push(a.clone()),
                    Some("--verbose") => argv.push(OsString::from("-v")),
                    _ => return None,
                }
            }
            Some(Claim::AgentsExec("fno doctor reclaim", argv))
        }
        // `migrate ids [--check|--dry-run|--apply|--rollback <dir>] [--json]`:
        // the q-/d- hex keys to their numbers, riding `census --ids`.
        Some("migrate") if args.get(2).and_then(|a| a.to_str()) == Some("checkout") => {
            Some(Claim::Home(args.get(1..).unwrap_or_default().to_vec()))
        }
        Some("migrate") => {
            if args.get(2).and_then(|a| a.to_str()) != Some("ids") {
                return None;
            }
            let mut argv = vec![OsString::from("census"), OsString::from("--ids")];
            let mut rest = args.get(3..).unwrap_or(&[]).iter();
            while let Some(a) = rest.next() {
                match a.to_str() {
                    Some("--check") | Some("--dry-run") | Some("--apply") | Some("--json")
                    | Some("-J") => argv.push(a.clone()),
                    Some("--rollback") => {
                        argv.push(a.clone());
                        argv.push(rest.next()?.clone());
                    }
                    _ => return None,
                }
            }
            Some(Claim::AgentsExec("fno doctor migrate ids", argv))
        }
        // `scratch sweep|report ...`: identical flag spellings on the Rust
        // side; the subcommand word routes and everything else passes
        // through byte-verbatim.
        Some("scratch") => {
            match args.get(2).and_then(|a| a.to_str()) {
                Some("sweep") | Some("report") => {}
                _ => return None,
            }
            let mut argv = vec![OsString::from("scratch")];
            argv.extend(args[2..].iter().cloned());
            Some(Claim::AgentsExec("fno doctor scratch", argv))
        }
        // A leading flag: native unless the context-audit family rides along.
        Some(word) if word.starts_with('-') => {
            // The context audit rides context-run --audit: a pure transport
            // like bash-census/reclaim. Combos the deleted Python arm refused
            // (--fix, --cost-check, --codex-hooks, --codex-bind) fall through
            // to the front door's usage refusal, exit 2.
            let context_audit = args[1..]
                .iter()
                .any(|a| a.to_str() == Some("--context-audit"));
            if context_audit {
                let forbidden = args[1..].iter().any(|a| {
                    matches!(
                        a.to_str(),
                        Some("--fix")
                            | Some("--cost-check")
                            | Some("--codex-hooks")
                            | Some("--codex-bind")
                    )
                });
                if forbidden {
                    return None;
                }
                let mut argv = vec![OsString::from("context-run"), OsString::from("--audit")];
                let mut words = args.iter().skip(1);
                while let Some(word) = words.next() {
                    match word.to_str() {
                        Some("--context-audit") => {}
                        Some("--json" | "-J" | "--delivered") => argv.push(word.clone()),
                        // These take a value; the audit parser reads only
                        // the space-separated form.
                        Some("--source" | "--context-budget" | "--days" | "--until") => {
                            argv.push(word.clone());
                            argv.extend(words.next().cloned());
                        }
                        _ => return None,
                    }
                }
                return Some(Claim::AgentsExec("fno doctor --context-audit", argv));
            }
            let claimed = args[1..].iter().any(|a| match a.to_str() {
                Some("--fix")
                | Some("--blockers")
                | Some("--json")
                | Some("-J")
                | Some("--source")
                | Some("--cost-check")
                | Some("--codex-hooks")
                | Some("--codex-bind")
                | Some("--codex-app-server")
                | Some("--find-transcript") => true,
                Some(w) if w.starts_with("--source=") || w.starts_with("--find-transcript=") => {
                    true
                }
                _ => false,
            });
            claimed.then(|| Claim::Home(args[1..].to_vec()))
        }
        // Any other leaf word: not ours until its family ports.
        Some(_) => None,
    }
}

/// `--context-audit`: execs `fno-agent context-run --audit` with the
/// context flags carried over.
fn context_audit_run(
    source: Option<String>,
    context: &std::collections::BTreeMap<&str, String>,
    json: bool,
) -> i32 {
    if context
        .get("budget")
        .is_some_and(|b| b.parse::<usize>().is_err())
    {
        return usage_error("Option '--context-budget' needs a whole number");
    }
    let root = source.unwrap_or_else(|| {
        std::env::current_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|_| ".".into())
    });
    let mut argv = vec![
        "context-run".to_string(),
        "--audit".into(),
        "--source".into(),
        root,
    ];
    for (key, flag) in [
        ("host", "--context-host"),
        ("harness", "--context-harness"),
        ("entry", "--context-entry"),
        ("budget", "--context-budget"),
    ] {
        if let Some(value) = context.get(key) {
            argv.push(flag.into());
            argv.push(value.clone());
        }
    }
    if json {
        argv.push("--json".into());
    }
    match std::process::Command::new(crate::digest_overlay::fno_agent_bin())
        .args(&argv)
        .status()
    {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("fno doctor --context-audit: fno-agent spawn failed: {e}");
            2
        }
    }
}

fn usage_error(message: &str) -> i32 {
    eprintln!("Usage: fno doctor [OPTIONS]\nTry 'fno doctor --help' for help.\n\nError: {message}");
    2
}

/// The three live event journals for the stalls fold's default
/// (`fno.paths.event_journals`' live set, without the retained rotations: the
/// fold's window is days and an explicit --events names archives). Ephemeral
/// siblings ride when they exist, resolved and de-duplicated like Python's.
fn stall_event_journals() -> Vec<std::path::PathBuf> {
    let mut live: Vec<std::path::PathBuf> = vec![
        report::global_events_path(),
        report::agents_events_path(),
        report::project_events_path(),
    ];
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    let mut seen: Vec<std::path::PathBuf> = Vec::new();
    for base in live.drain(..) {
        let resolved = std::fs::canonicalize(&base).unwrap_or_else(|_| base.clone());
        let mut bases = vec![resolved.clone()];
        let ephemeral = resolved.with_file_name(format!(
            "{}.ephemeral",
            resolved.file_name().unwrap_or_default().to_string_lossy()
        ));
        if ephemeral.exists() {
            bases.push(ephemeral);
        }
        for path in bases {
            if !seen.contains(&path) {
                seen.push(path.clone());
                out.push(path);
            }
        }
    }
    out
}

/// `python_json`: the report's JSON stdout keeps the
/// byte shape the goldens froze (", " separators, ": " after keys,
/// ensure_ascii escapes, insertion order via serde_json preserve_order).
pub fn python_json(value: &Value) -> String {
    fn esc(s: &str, out: &mut String) {
        out.push('"');
        for unit in s.encode_utf16() {
            match unit {
                0x22 => out.push_str("\\\""),
                0x5c => out.push_str("\\\\"),
                0x0a => out.push_str("\\n"),
                0x0d => out.push_str("\\r"),
                0x09 => out.push_str("\\t"),
                0x08 => out.push_str("\\b"),
                0x0c => out.push_str("\\f"),
                0x20..=0x7e => out.push(unit as u8 as char),
                _ => out.push_str(&format!("\\u{unit:04x}")),
            }
        }
        out.push('"');
    }
    fn render(v: &Value, out: &mut String) {
        match v {
            Value::String(s) => esc(s, out),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Null => out.push_str("null"),
            Value::Number(n) => out.push_str(&n.to_string()),
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    render(item, out);
                }
                out.push(']');
            }
            Value::Object(map) => {
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    esc(k, out);
                    out.push_str(": ");
                    render(v, out);
                }
                out.push('}');
            }
        }
    }
    let mut out = String::new();
    render(value, &mut out);
    out
}

fn print_json(value: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", python_json(value));
}

fn echo_stderr(line: &str) {
    let _ = writeln!(std::io::stderr().lock(), "{line}");
}

fn echo_stdout(line: &str) {
    let _ = writeln!(std::io::stdout().lock(), "{line}");
}

/// One bounded subprocess capture (the `_bounded_command` shape: a hung
/// probe returns None instead of wedging the report). The pipes drain only
/// after exit, so every caller must run a command with bounded output: a
/// child that fills the OS pipe buffer before exiting blocks on write and
/// dies at the deadline, reading as None.
pub(crate) fn bounded_command_for(argv: &[String], secs: u64) -> Option<(i32, String, String)> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    run_bounded(argv, deadline)
}

/// The 5s default the collectors share.
pub(crate) fn bounded_command(argv: &[String]) -> Option<(i32, String, String)> {
    bounded_command_for(argv, 5)
}

fn run_bounded(argv: &[String], deadline: std::time::Instant) -> Option<(i32, String, String)> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    let mut child = fno_proto::git::argv_in(argv, ".")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // The child leads its own process group, so the deadline kill below
        // can take its descendants with it (the deleted Python leg's
        // start_new_session + killpg contract).
        .process_group(0)
        .spawn()
        .ok()?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = child.stdout.take().unwrap();
                let mut err = child.stderr.take().unwrap();
                use std::io::Read;
                let mut stdout = String::new();
                let mut stderr = String::new();
                let _ = out.read_to_string(&mut stdout);
                let _ = err.read_to_string(&mut stderr);
                return Some((status.code().unwrap_or(-1), stdout, stderr));
            }
            Ok(None) if std::time::Instant::now() >= deadline => {
                Pid::kill_child_group(&child);
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(_) => return None,
        }
    }
}

/// The entry the front door dispatches: the argv after `doctor`.
pub fn run(tail: &[OsString]) -> i32 {
    let words: Vec<String> = tail
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    match words.first().map(String::as_str) {
        Some("bundle") => run_bundle(&words[1..]),
        Some("plugin-file") => run_plugin_file(&words[1..]),
        Some("migrate") => checkout_move::run(words.get(2..).unwrap_or_default()),
        _ => run_home(&words),
    }
}

/// `fno doctor plugin-file <path> [--json]` (doctor.py:218-237).
fn run_plugin_file(args: &[String]) -> i32 {
    let mut json = false;
    let mut positional: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" | "-J" => json = true,
            w if w.starts_with('-') => {
                return usage_error(&format!("Got unexpected extra argument ({w})"))
            }
            w => positional.push(w),
        }
        i += 1;
    }
    let Some(active) = positional.first() else {
        return usage_error("Missing argument 'ACTIVE_SKILL_PATH'.");
    };
    let rep = report::plugin_file_report(active);
    if json {
        // The Python leg froze `json.dumps(report, sort_keys=True)`.
        let mut sorted = rep.clone();
        sort_keys(&mut sorted);
        print_json(&sorted);
    } else {
        echo_stdout(&report::plugin_file_text(&rep));
    }
    match rep.get("record").and_then(|v| v.as_str()) {
        Some("PLUGIN_FILE_STALE") => 3,
        Some("PLUGIN_FILE_UNKNOWN") => 4,
        _ => 0,
    }
}

fn sort_keys(v: &mut Value) {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort();
            let rebuilt: serde_json::Map<String, Value> = keys
                .into_iter()
                .filter_map(|k| {
                    map.remove(&k).map(|mut val| {
                        sort_keys(&mut val);
                        (k, val)
                    })
                })
                .collect();
            *map = rebuilt;
        }
        Value::Array(items) => {
            for item in items {
                sort_keys(item);
            }
        }
        _ => {}
    }
}

/// The bare-doctor flag arms (the `doctor_command` body, in its own arm
/// order: context-audit already fell through at classify).
fn run_home(args: &[String]) -> i32 {
    let mut fix = false;
    let mut blockers_only = false;
    let mut json = false;
    let mut source: Option<String> = None;
    let mut cost_check = false;
    let mut codex_hooks = false;
    let mut codex_bind = false;
    let mut codex_app_server = false;
    let mut find_transcript: Option<String> = None;
    let mut context_audit = false;
    let mut context: std::collections::BTreeMap<&str, String> = Default::default();
    let mut i = 0;
    while i < args.len() {
        let word = args[i].as_str();
        match word {
            "--fix" => fix = true,
            "--blockers" => blockers_only = true,
            "--json" | "-J" => json = true,
            "--cost-check" => cost_check = true,
            "--codex-hooks" => codex_hooks = true,
            "--codex-bind" => codex_bind = true,
            "--codex-app-server" => codex_app_server = true,
            "--context-audit" => context_audit = true,
            "--find-transcript" => {
                i += 1;
                match args.get(i) {
                    Some(v) => find_transcript = Some(v.clone()),
                    None => return usage_error("Option '--find-transcript' requires an argument"),
                }
            }
            "--source" => {
                i += 1;
                match args.get(i) {
                    Some(v) => source = Some(v.clone()),
                    None => return usage_error("Option '--source' requires an argument"),
                }
            }
            // The context arms feed --context-audit; a bare report ignores them.
            "--context-harness" | "--context-entry" | "--context-budget" | "--context-host" => {
                i += 1;
                match args.get(i) {
                    Some(v) => {
                        context.insert(&word[10..], v.clone());
                    }
                    None => return usage_error(&format!("Option '{word}' requires an argument")),
                }
            }
            w if w.starts_with("--source=") => source = Some(w["--source=".len()..].to_string()),
            w if w.starts_with("--find-transcript=") => {
                find_transcript = Some(w["--find-transcript=".len()..].to_string())
            }
            w if w.starts_with("--context-harness=")
                || w.starts_with("--context-entry=")
                || w.starts_with("--context-budget=")
                || w.starts_with("--context-host=") =>
            {
                let (key, value) = w[10..].split_once('=').unwrap_or_default();
                context.insert(key, value.to_string());
            }
            other => return usage_error(&format!("Got unexpected extra argument ({other})")),
        }
        i += 1;
    }

    if context_audit {
        if fix || cost_check || codex_hooks || codex_bind {
            return usage_error(
                "--context-audit cannot be combined with --fix, --cost-check, --codex-hooks, or --codex-bind",
            );
        }
        return context_audit_run(source, &context, json);
    }
    // The hidden op doors the surviving Python callers read (change 4).
    if codex_app_server {
        print_json(&report::codex_app_server_report());
        return 0;
    }
    if let Some(session_id) = find_transcript {
        // The op door already prints {"path": ...} in the parity format; the
        // flag and the Python importers share one impl.
        return find_transcript_op(&session_id);
    }

    if codex_hooks {
        if cost_check || codex_bind {
            return usage_error("--codex-hooks may only be combined with --json (and --fix)");
        }
        let mut fix_code = 0;
        if fix {
            // fno-agent owns the daemon protocol: it writes the trust rows
            // through `config/batchWrite`, so the daemon stays the one
            // writer of its own config. Its output carries before/after.
            if let Some(bin) = crate::doctor_update::cargo_installed_bin() {
                let args = vec![
                    "plugin-install".to_string(),
                    "codex".to_string(),
                    "--trust-hooks".to_string(),
                ];
                fix_code = crate::doctor_update::run_inherit(&bin, &args);
            } else {
                eprintln!("fno doctor: --codex-hooks --fix needs the installed fno-agent binary; run `fno update`");
                fix_code = 1;
            }
        }
        let result = report::codex_hooks_report();
        if json {
            print_json(&result);
            human::emit_codex_hooks_report(&result, true);
        } else {
            human::emit_codex_hooks_report(&result, false);
        }
        return fix_code;
    }
    if codex_bind {
        if fix || cost_check {
            return usage_error("--codex-bind may only be combined with --json");
        }
        let result = bind_canary::codex_bind_report();
        if json {
            print_json(&result);
        } else {
            human::emit_codex_bind_report(&result);
        }
        let bound = result
            .get("bound")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return if bound { 0 } else { 1 };
    }
    if cost_check {
        return cost_check_report();
    }

    let auto_mode_settings = crate::cli_hooks::user_claude_settings_path();
    let must_enable = crate::must_enable::doctor_report();
    let (otel_status, otel_finding) = report::claude_otel_env(&auto_mode_settings);
    let (daemon_missing_pid, daemon_finding) = if otel_status == "disabled" {
        (None, None)
    } else {
        let (pid, finding) = report::claude_daemon_otel();
        (pid, Some(finding))
    };
    let mut rep = Report::build(source.as_deref());
    if let Value::Object(report) = &mut rep.value {
        report.insert(
            "auto_mode_rules".into(),
            report::auto_mode_rules(&auto_mode_settings),
        );
        report.insert(
            "worktree_remove_hook".into(),
            report::wired_worktree_remove(
                &auto_mode_settings,
                &crate::cli_hooks::plugin_script_durable(crate::cli_hooks::WORKTREE_REMOVE_SCRIPT),
            ),
        );
        report.insert("claude_otel_env".into(), otel_finding);
        if let Some(finding) = daemon_finding {
            report.insert("claude_daemon_otel".into(), finding);
        }
        report.insert(
            "must_enable_rules".into(),
            serde_json::to_value(&must_enable).unwrap_or(Value::Null),
        );
    }
    let blockers = Blockers::of(&rep.value);
    let source_blocked = rep
        .value
        .get("source_checkout_sync")
        .and_then(|s| s.get("status"))
        .and_then(Value::as_str)
        == Some("behind");
    let src = report::resolve_source(source.as_deref());
    let cargo_present = report::cargo_bin_present();

    if blockers_only {
        human::emit_blockers(&blockers.0, false);
        return if blockers.0.is_empty() { 0 } else { 1 };
    }

    if json {
        print_json(&rep.value);
        if !blockers.0.is_empty() {
            human::emit_blockers(&blockers.0, true);
            echo_stderr("fno doctor: advisory findings follow.");
        }
        human::emit_human(&rep.value, src.as_deref(), true, cargo_present);
    } else {
        if !blockers.0.is_empty() {
            human::emit_blockers(&blockers.0, false);
            echo_stdout("fno doctor: advisory findings follow.");
        }
        human::emit_human(&rep.value, src.as_deref(), false, cargo_present);
        match rep
            .value
            .get("auto_mode_rules")
            .and_then(|v| v.get("status"))
            .and_then(Value::as_str)
        {
            Some("missing") => echo_stdout(&format!(
                "fno doctor: Claude Code Auto Mode rules are missing from {}. Fix: `fno doctor --fix` or `fno config setup run --only claude-auto-mode`.",
                auto_mode_settings.display()
            )),
            Some("unknown") => echo_stdout(&format!(
                "fno doctor: Claude Code Auto Mode settings could not be read at {}.",
                auto_mode_settings.display()
            )),
            _ => {}
        }
        if otel_status == "missing" {
            echo_stdout(&format!(
                "fno doctor: Claude Code telemetry env is missing from {}, so sessions fno did not start send no usage. Fix: `fno doctor --fix`.",
                auto_mode_settings.display()
            ));
        }
        if let Some(pid) = &daemon_missing_pid {
            echo_stdout(&format!(
                "fno doctor: the running claude daemon (pid {pid}) was born without the telemetry env, so its sessions send no usage. Restart it: `claude daemon stop --any`, then start any `claude --bg` command."
            ));
        }
        for line in crate::must_enable::doctor_lines(&must_enable) {
            echo_stdout(&line);
        }
        if let Some(line) = report::busy_primary_line(&report::graph_store_path()) {
            echo_stdout(&line);
        }
        if !fix {
            if let Some(line) = report::preamble_budget_line(src.as_ref().and_then(|p| p.to_str()))
            {
                echo_stdout(&line);
                if let Some(line) = report::session_start_bytes_line(&line) {
                    echo_stdout(&line);
                }
            }
        }
    }

    let dead_agents = rep
        .value
        .get("launch_agents")
        .map(|a| {
            a.get("dead")
                .map(|d| !d.is_null() && !d.as_array().map(|a| a.is_empty()).unwrap_or(true))
                .unwrap_or(false)
        })
        .unwrap_or(false);
    let stage_stale = rep
        .value
        .get("plugin_cache")
        .map(|pc| {
            pc.get("kind").and_then(Value::as_str) == Some("stage")
                && pc.get("status").and_then(Value::as_str) == Some("stale")
        })
        .unwrap_or(false);

    if fix && source_blocked {
        echo_stderr(
            "fno doctor: --fix refused: resolved source checkout is behind origin/main; sync the checkout before repairing.",
        );
        return 1;
    }
    let mut auto_mode_fixed = false;
    let mut auto_mode_fix_failed = false;
    let auto_mode_status = rep
        .value
        .get("auto_mode_rules")
        .and_then(|v| v.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if let Some(repaired) =
        report::repair_auto_mode_rules(&auto_mode_settings, auto_mode_status, fix, json)
    {
        if let Some(error) = repaired.error {
            echo_stderr(&format!("fno doctor: --fix Auto Mode rules: {error}"));
            auto_mode_fix_failed = true;
        } else if repaired.changed {
            echo_stderr(&format!(
                "fno doctor: --fix Auto Mode rules: repaired {}",
                auto_mode_settings.display()
            ));
            auto_mode_fixed = true;
        } else {
            echo_stderr("fno doctor: --fix Auto Mode rules: already present");
            auto_mode_fixed = true;
        }
    } else if fix && !json && auto_mode_status == "unknown" {
        echo_stderr(
            "fno doctor: --fix Auto Mode rules: settings could not be read; left unchanged",
        );
        auto_mode_fix_failed = true;
    }
    if let Some(repaired) =
        report::repair_claude_otel_env(&auto_mode_settings, otel_status, fix, json)
    {
        match repaired.error {
            Some(error) => {
                echo_stderr(&format!("fno doctor: --fix Claude telemetry env: {error}"));
                auto_mode_fix_failed = true;
            }
            None if repaired.changed => echo_stderr(&format!(
                "fno doctor: --fix Claude telemetry env: wrote {}",
                auto_mode_settings.display()
            )),
            None => echo_stderr("fno doctor: --fix Claude telemetry env: already present"),
        }
    }
    if fix {
        // Heal a dead/wedged pr-watch first; the stale --fix path below
        // execs `fno update` and never returns (doctor.py:4526+).
        let pw_verdict = rep
            .value
            .get("pr_watch")
            .and_then(|pw| pw.get("verdict"))
            .and_then(Value::as_str)
            .map(str::to_string);
        if matches!(pw_verdict.as_deref(), Some("dead") | Some("wedged")) && !json {
            let (cure, argv): (&str, Vec<String>) = if pw_verdict.as_deref() == Some("wedged") {
                (
                    "refresh",
                    vec![
                        "refresh".into(),
                        "--force-bounce".into(),
                        "--caller".into(),
                        "doctor-fix".into(),
                    ],
                )
            } else {
                (
                    "heal",
                    vec!["heal".into(), "--caller".into(), "doctor-fix".into()],
                )
            };
            let binary = report::resolve_binary();
            let said = match binary {
                None => "skipped; fno-agent binary not found".to_string(),
                Some(bin) => {
                    let mut argv_full = vec![bin.clone()];
                    argv_full.push("pr-watch".to_string());
                    argv_full.extend(argv);
                    match std::process::Command::new(&argv_full[0])
                        .args(&argv_full[1..])
                        .output_bounded(LOCAL_SECS)
                    {
                        Ok(out) => {
                            let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                            if text.is_empty() {
                                format!("rc={}", out.status.code().unwrap_or(-1))
                            } else {
                                text
                            }
                        }
                        Err(_) => "rc=-1".to_string(),
                    }
                }
            };
            echo_stderr(&format!("fno doctor: --fix pr-watch {cure}: {said}"));
        }
        let gr = rep.value.get("groom").cloned().unwrap_or(Value::Null);
        let gr_stale = gr.get("stale").and_then(Value::as_bool).unwrap_or(false);
        let gr_agent = gr
            .get("agent_installed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if cfg!(target_os = "macos") && gr_stale && !gr_agent && !json {
            let receipt = report::groom_install_agent();
            let status = receipt.get("status").and_then(Value::as_str).unwrap_or("");
            let detail = receipt
                .get("detail")
                .and_then(Value::as_str)
                .or_else(|| receipt.get("plist").and_then(Value::as_str))
                .unwrap_or("");
            echo_stderr(&format!(
                "fno doctor: --fix groom agent: {status} ({detail})"
            ));
        }
        if json {
            echo_stderr(
                "fno doctor: --fix skipped under --json (would pollute the JSON stdout); run `fno doctor --fix` without --json to repair.",
            );
        } else {
            let marker_stale = rep
                .value
                .get("marker_stale")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let rust_stale = rep
                .value
                .get("rust_stale")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if marker_stale || rust_stale {
                match report::front_door() {
                    None => {
                        echo_stderr(
                            "fno doctor: --fix needs the native front door `fno` on PATH; none found.",
                        );
                        return 1;
                    }
                    Some(door) => {
                        echo_stderr("fno doctor: --fix running `fno update`...");
                        let mut argv = vec![door.clone(), "update".to_string()];
                        if let Some(src) = &source {
                            argv.push("--source".to_string());
                            argv.push(src.clone());
                        }
                        match std::process::Command::new(&argv[0])
                            .args(&argv[1..])
                            .status()
                        {
                            Ok(status) => return status.code().unwrap_or(1),
                            Err(_) => return 1,
                        }
                    }
                }
            } else if let Some(message) =
                nothing_to_fix_message(auto_mode_fixed, auto_mode_fix_failed)
            {
                echo_stderr(message);
            }
        }
    }

    if rep.value.get("status").and_then(Value::as_str) == Some("stale")
        || source_blocked
        || dead_agents
        || stage_stale
        || auto_mode_fix_failed
    {
        1
    } else {
        0
    }
}

fn nothing_to_fix_message(
    auto_mode_fixed: bool,
    auto_mode_fix_failed: bool,
) -> Option<&'static str> {
    if auto_mode_fixed || auto_mode_fix_failed {
        None
    } else {
        Some("fno doctor: nothing to fix.")
    }
}

/// `--cost-check`: cross-check our session cost against the reference tool
/// for one recent session (doctor.py:978-1016).
fn cost_check_report() -> i32 {
    // A pricing door: the stale-gated book fetch fires best-effort so the
    // cost read prices against live rates; a fresh book costs one stat.
    crate::model_catalog::refresh_if_stale(&crate::model_catalog::state_dir());
    let skip = |reason: &str| -> i32 {
        echo_stdout(&format!("fno doctor: cost-check skipped ({reason})."));
        0
    };
    let Some((session_id, _)) = report::find_recent_session_with_transcript() else {
        return skip("no completed session with a surviving transcript");
    };
    let Some(ours) = report::run_session_cost(&session_id) else {
        return skip(&format!(
            "session cost leg unavailable or failed for {session_id}"
        ));
    };
    let (theirs, reason) = report::run_ref_cost_tool(&session_id);
    let Some(theirs) = theirs else {
        return skip(
            reason
                .as_deref()
                .unwrap_or("reference cost tool unavailable"),
        );
    };
    let divergence = if theirs == 0.0 {
        if ours == 0.0 {
            0.0
        } else {
            f64::INFINITY
        }
    } else {
        (ours - theirs).abs() / theirs
    };
    const THRESHOLD: f64 = 0.10;
    let pct = if divergence.is_infinite() {
        "inf".to_string()
    } else {
        format!("{:.1}%", divergence * 100.0)
    };
    if divergence <= THRESHOLD {
        echo_stdout(&format!(
            "fno doctor: cost-check OK: session {session_id} ours=${ours:.2} reference=${theirs:.2} divergence={pct}"
        ));
        return 0;
    }
    echo_stdout(&format!(
        "fno doctor: cost-check WARN: session {session_id} ours=${ours:.2} reference=${theirs:.2} divergence={pct} (> 10% - catalog pricing or dedup drift; see crates/fno-agent/src/spawn/model_price.rs)"
    ));
    1
}

#[cfg(test)]
mod tests {
    use super::{bounded_command_for, nothing_to_fix_message, report};
    use crate::pid::Pid;

    fn os(args: &[&str]) -> Vec<std::ffi::OsString> {
        args.iter().map(std::ffi::OsString::from).collect()
    }

    /// A daemon born with only some telemetry keys still counts as missing.
    #[test]
    fn daemon_env_with_a_partial_telemetry_set_names_the_absent_keys() {
        let all: Vec<String> = crate::claude_otel_env::KEYS
            .iter()
            .map(|key| format!("{key}=1"))
            .collect();
        let full = format!("claude daemon run HOME=/h {}", all.join(" "));
        assert!(report::missing_otel_keys(&full).is_empty());
        let first: Vec<&str> = all.iter().take(1).map(String::as_str).collect();
        let partial = format!("claude daemon run HOME=/h {}", first.join(" "));
        assert_eq!(
            report::missing_otel_keys(&partial),
            crate::claude_otel_env::KEYS[1..].to_vec()
        );
        assert_eq!(
            report::missing_otel_keys("claude HOME=/h NOT_OTEL_LOGS_EXPORTER=otlp").len(),
            6
        );
        let own_collector = "claude HOME=/h CLAUDE_CODE_ENABLE_TELEMETRY=1 \
            OTEL_EXPORTER_OTLP_LOGS_ENDPOINT=https://otel.example/v1/logs";
        assert!(report::missing_otel_keys(own_collector).is_empty());
    }

    /// A fall-through is the front door usage refusal, exit 2.
    #[test]
    fn context_audit_is_claimed_natively() {
        let delivered = ["doctor", "--context-audit", "--delivered", "--days", "7"];
        for words in [&["doctor", "--context-audit", "--json"][..], &delivered] {
            let Some(super::Claim::AgentsExec(_, argv)) = super::classify(&os(words)) else {
                panic!("a fall-through exits 2: the front door refuses an unclaimed argv");
            };
            assert!(argv.iter().skip(2).eq(os(words).iter().skip(2)));
        }
    }

    /// The evals leaf claims natively now (the Python forwarder died with
    /// the residue port): the tail rides to the dispatch byte-verbatim, a
    /// bare leaf passes the word alone, and the other foreign leaves stay
    /// with their families.
    #[test]
    fn the_evals_leaf_claims_and_the_tail_rides_verbatim() {
        let Some(super::Claim::AgentsExec(label, argv)) =
            super::classify(&os(&["doctor", "evals", "report", "--history", "h.jsonl"]))
        else {
            panic!("doctor evals must claim");
        };
        assert_eq!(label, "fno doctor evals");
        let words: Vec<String> = argv
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(words, ["evals", "report", "--history", "h.jsonl"]);
        let Some(super::Claim::AgentsExec(_, argv)) = super::classify(&os(&["doctor", "evals"]))
        else {
            panic!("bare doctor evals must claim");
        };
        assert_eq!(argv.len(), 1, "a bare leaf passes the word alone");
        for foreign in ["test", "route", "observer", "fanout"] {
            assert!(
                super::classify(&os(&["doctor", foreign])).is_none(),
                "{foreign} stays with its family"
            );
        }
    }

    /// Help claims here instead of falling through to the Python forward:
    /// the signpost hands the same argv back, and the pair chains until
    /// killed. Both spellings claim; the bare report keeps its claim.
    #[test]
    fn help_claims_here_and_the_bare_report_still_does() {
        for spelling in ["-h", "--help"] {
            assert!(
                matches!(
                    super::classify(&os(&["doctor", spelling])),
                    Some(super::Claim::Help(_))
                ),
                "{spelling} must claim"
            );
        }
        assert!(matches!(
            super::classify(&os(&["doctor"])),
            Some(super::Claim::Home(_))
        ));
    }

    #[test]
    fn footprint_help_answers_its_own_usage() {
        for spelling in ["-h", "--help"] {
            let Some(super::Claim::Help(text)) =
                super::classify(&os(&["doctor", "footprint", spelling]))
            else {
                panic!("{spelling} must claim help");
            };
            assert!(text.contains("--disk-writes") && text.contains("--spawn-rate"));
        }
    }

    /// The deleted Python transport's contract (its
    /// test_doctor_timeout_kills_gate_descendants fixture): a timed-out
    /// gate's descendant dies with the process group, not orphaned past the
    /// leader.
    /// command_call must close the child's stdin after the write: every
    /// fno-agent door reads stdin to EOF, so a held write end deadlocks the
    /// pair and the round-trip burns its full deadline (the fresh-install
    /// doctor stall). cat answers the moment EOF arrives. The pure core
    /// takes the binary, so no env mutation races the binary's other tests.
    #[test]
    fn command_call_closes_stdin_so_eof_children_answer() {
        let started = std::time::Instant::now();
        let payload = serde_json::json!({"probe": "eof"});
        let answer = report::command_call(&[], payload.clone(), 10, Some("/bin/cat"))
            .expect("cat echoes the payload once stdin closes");
        assert_eq!(answer, payload);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "command_call returned in {:?}; the child starved on stdin EOF",
            started.elapsed()
        );
    }

    #[test]
    fn bounded_command_kills_gate_descendants() {
        let tmp = tempfile::TempDir::new().expect("tmp dir");
        let pid_path = tmp.path().join("child.pid");
        let result = bounded_command_for(
            &[
                "bash".to_string(),
                "-c".to_string(),
                "sleep 30 & child=$!; printf \"%s\" \"$child\" > \"$1\"; wait \"$child\""
                    .to_string(),
                "bash".to_string(),
                pid_path.to_string_lossy().into_owned(),
            ],
            2,
        );
        assert!(result.is_none());
        let child_pid: i32 = std::fs::read_to_string(&pid_path)
            .expect("the grandchild wrote its pid")
            .trim()
            .parse()
            .expect("the pid file holds an int");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let alive = u32::try_from(child_pid)
                .ok()
                .and_then(Pid::new)
                .is_some_and(|p| p.probe());
            if !alive {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed-out gate descendant {child_pid} is still alive"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[test]
    fn auto_mode_doctor_finding_and_repair_preserve_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        std::fs::write(
            &settings,
            r#"{"model":"opus","autoMode":{"allow":["$defaults","My custom Auto Mode rule"]}}"#,
        )
        .unwrap();
        let before = std::fs::read(&settings).unwrap();

        let finding = report::auto_mode_rules(&settings);
        assert_eq!(finding["status"], "missing");
        assert_eq!(std::fs::read(&settings).unwrap(), before);

        assert!(report::repair_auto_mode_rules(&settings, "missing", false, false).is_none());
        assert!(report::repair_auto_mode_rules(&settings, "missing", true, true).is_none());
        assert_eq!(std::fs::read(&settings).unwrap(), before);

        let repaired = report::repair_auto_mode_rules(&settings, "missing", true, false)
            .expect("non-JSON --fix attempts the repair");
        assert!(repaired.changed && repaired.error.is_none(), "{repaired:?}");
        let finding = report::auto_mode_rules(&settings);
        assert_eq!(finding["status"], "present");
        assert!(report::repair_auto_mode_rules(&settings, "present", true, false).is_none());
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(settings).unwrap()).unwrap();
        assert_eq!(written["model"], "opus");
        assert_eq!(written["autoMode"]["allow"][1], "My custom Auto Mode rule");
        assert_eq!(nothing_to_fix_message(false, true), None);
        assert_eq!(
            nothing_to_fix_message(false, false),
            Some("fno doctor: nothing to fix.")
        );
    }
}
