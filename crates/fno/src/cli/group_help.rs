//! The root menu and the `config`, `do` and `doctor` group menus.
//!
//! These pages were the Python CLI's last answers. The root menu reads the
//! live rows of `command-names.tsv`, so it lists exactly what the front door
//! answers and what `fno doctor lint menu-caps` counts. The group menus are
//! plain tables: each word below is claimed by a Rust classifier in
//! `main.rs`, and the classifier's own door prints that command's help.

use std::ffi::OsString;

/// The `config` group's commands.
const CONFIG: &[(&str, &str)] = &[
    ("accounts", "harness accounts, failover and routing"),
    ("doctor", "check the config files and their paths"),
    ("get", "read a config key"),
    ("history", "the config change log"),
    ("plugin", "install and inspect the plugin"),
    ("project", "the project registry"),
    ("remote", "reach this machine from a paired device"),
    ("set", "write a config key"),
    ("setup", "the setup wizard"),
    ("unset", "remove a config key"),
];

/// The `do` group's commands.
const DO: &[(&str, &str)] = &[
    ("ci", "CI runs for a PR"),
    ("delivery", "evaluate a plan's delivery evidence"),
    ("diff", "the diff a review reads"),
    ("docs", "tie doc pages to releases: link, surface, gate"),
    ("feedback", "review feedback on a PR"),
    ("phase", "phase handoff artifacts"),
    ("plan", "plan files: path, parse, validate"),
    ("pr", "the PR lifecycle: create, status, wait, merge"),
    ("research", "research briefs"),
    ("resume", "resume receipts"),
    ("review", "the review lane"),
    ("runbook", "runbook runs: step, check, rollback, close"),
    ("show", "show one revision"),
    ("state", "the target session manifest"),
    ("target", "target sessions: start, init, status"),
    ("think", "the think inspect receipt"),
    ("wizard", "the guided setup flow"),
];

/// The `doctor` group's commands. Bare `fno doctor` prints the health report.
const DOCTOR: &[(&str, &str)] = &[
    ("bash-census", "count Bash calls and permission decisions"),
    ("builds", "build caches and their size"),
    ("bundle", "check skill bundle freshness"),
    ("disk", "size per class with what is safe to delete"),
    ("evals", "golden-task evals"),
    ("event", "the event journal"),
    ("footprint", "fleet CPU, process count and spawn rate"),
    ("harness", "probe one harness"),
    ("harness-matrix", "the harness capability matrix"),
    ("intel", "the intel report"),
    ("lanes", "lane usage"),
    ("lint", "style, menu caps and repo lints"),
    (
        "migrate",
        "question and decision ids to numbers (ids); move the checkout folder (checkout)",
    ),
    ("observer", "skill evals over recorded sessions"),
    ("reclaim", "reclaim disk from stale state"),
    (
        "schema",
        "the config schema: generate or --check committed files",
    ),
    ("scratch", "sweep or report scratch files"),
    ("skill-diff", "skill drift between installs"),
    ("stalls", "stalled sessions"),
    ("telemetry", "the opt-in daily usage report"),
    ("test", "run tests with the worktree's paths"),
    ("update", "update fno"),
];

/// The `do target` group's commands.
const DO_TARGET: &[(&str, &str)] = &[
    ("blast-check", "size a plan's blast radius"),
    ("check-contained", "refuse a node folded into another"),
    ("check-dispatch-hold", "read a plan's dispatch hold"),
    ("check-review-gate", "check the configured reviewers"),
    ("denominator-ratio", "the review denominator ratio"),
    ("init", "write the session manifest and claim the node"),
    ("request-self-review", "request the inline review"),
    ("resolve-model", "the model a stage runs on"),
    ("resolve-owned-identity", "the identity that owns a node"),
    ("review-invocation", "the review command for this run"),
    ("start", "worktree off origin/main, then init"),
    ("status", "the session's state"),
];

fn table(path: &str) -> Option<&'static [(&'static str, &'static str)]> {
    match path {
        "config" => Some(CONFIG),
        "do" => Some(DO),
        "do target" => Some(DO_TARGET),
        "doctor" => Some(DOCTOR),
        _ => None,
    }
}

fn render(head: &str, rows: &[(&str, &str)], foot: &str) -> String {
    let width = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
    let mut out = format!("{head}\n\nCommands:\n");
    for (name, note) in rows {
        out.push_str(&format!("  {name:<width$}  {note}\n"));
    }
    out.push('\n');
    out.push_str(foot);
    out
}

/// `fno --help`: the live roots with their notes. `all` adds the retired
/// names and where each one went.
pub fn root(all: bool) -> String {
    let live = crate::command_names::live_root_rows();
    let mut text = render(
        "fno: idea to shipped PR.\n\nUsage: fno <command> [args]",
        &live,
        "Run fno <command> --help for a command's own help.\nIsolate a private fleet: fno --mux-dir <dir> --agent-home <dir> <command> (the flag twins of FNO_MUX_DIR and FNO_AGENT_HOME).\n",
    );
    if all {
        let retired = crate::command_names::retired_root_rows();
        let width = retired.iter().map(|r| r.0.len()).max().unwrap_or(0);
        text.push_str("\nRetired names:\n");
        for (name, now) in retired {
            text.push_str(&format!("  {name:<width$}  {now}\n"));
        }
    } else {
        text.push_str("Run fno --help --all for the retired names.\n");
    }
    text
}

/// The group menu for `fno <group> --help` (and a bare `fno config` or
/// `fno do`), or None when `args` asks for no group menu.
fn basic_help(words: &[&str]) -> Option<String> {
    match words {
        [command @ ("version" | "uninstall"), "--help" | "-h"] => {
            return Some(crate::cli_args::render_path_help(&[*command]));
        }
        ["doctor", "harness", "--help" | "-h"] => {
            return Some("Usage: fno doctor harness <harness> [options]\n\nProbe a harness and report its readiness.\n".into());
        }
        ["doctor", "intel", "--help" | "-h"] => {
            return Some(
                "Usage: fno doctor intel\n\nPrint the session provenance report.\n".into(),
            );
        }
        ["doctor", "lint", "--help" | "-h"] => {
            let mut checks = vec!["style", "menu-caps"];
            checks.extend_from_slice(crate::repo_lint::CHECKS);
            return Some(format!(
                "Usage: fno doctor lint <check> [args]\n\nChecks: {}\n",
                checks.join(", ")
            ));
        }
        ["doctor", command, "--help" | "-h"] => {
            let usage = match *command {
                "bash-census" => "[--days N] [--cwd PATH] [--allow] [--json]",
                "bundle" => "<build|check|lint> [args]",
                "builds" => "[--json]",
                "disk" | "lanes" => "[--json]",
                "evals" => "<run|trend|report|macro|export|qualify|graduate|grade|candidates|drafts|gate-retry|gate-run|connector-gate|events> [args]",
                "harness-matrix" => "[--write]",
                "migrate" => "ids [--check|--dry-run|--apply|--rollback DIR] [--json]\n       fno doctor migrate checkout <new-path> [--from <old-path>] [--apply]",
                "observer" => "<sweep|judge|replay> [args]",
                "reclaim" => "[--apply] [--verbose]",
                "scratch" => "<sweep|report> [args]",
                "skill-diff" => "<tick|reconcile> [args]",
                "stalls" => "[--events FILE]... [--since DATE] [--until DATE] [--json]",
                "telemetry" => "<status|show|on|off>",
                "test" => "[pytest-args...] | rust [cargo-args...] | <smoke|changed|census> [args]",
                _ => return None,
            };
            return Some(format!("Usage: fno doctor {command} {usage}\n"));
        }
        ["config", "paths", "--help" | "-h"] => {
            return Some(
                "Usage: fno config paths <emit-shell|shell-stub|verify|handoff> [args]\n".into(),
            );
        }
        ["config", command @ ("project" | "route"), "--help" | "-h"] => {
            let usage = match *command {
                "project" => "<init|resolve|map|sandbox> [args]",
                "route" => "<ls|set|unset|env|inventory|init|settings> [args]",
                _ => "<command> [args]",
            };
            let (_, note) = CONFIG.iter().find(|(name, _)| name == command)?;
            return Some(format!("Usage: fno config {command} {usage}\n\n{note}\n"));
        }
        _ => None,
    }
}

pub fn classify(args: &[OsString]) -> Option<String> {
    let words: Vec<&str> = args.iter().map(|a| a.to_str()).collect::<Option<_>>()?;
    if let Some(help) = basic_help(&words) {
        return Some(help);
    }
    match words.as_slice() {
        ["do", "delivery", "--help" | "-h"] => {
            return Some("Usage: fno do delivery evaluate [args]\n".into());
        }
        ["do", "phase", "--help" | "-h"] => {
            return Some("Usage: fno do phase kill-check [plan-path]\n".into());
        }
        ["do", "target", command, "--help" | "-h"] => {
            let usage = match *command {
                "denominator-ratio" => "[--since-days N] [--json]",
                "blast-check" => "<plan> [--quiet]",
                "request-self-review" => "[--pr-number N]",
                "resolve-model" => "<node> [--harness HARNESS]",
                "review-invocation" => "[--harness HARNESS]",
                "status" => "[node] [--plan-path PATH] [--json]",
                "check-contained"
                | "check-dispatch-hold"
                | "check-review-gate"
                | "resolve-owned-identity" => "",
                _ => return None,
            };
            let (_, note) = DO_TARGET.iter().find(|(name, _)| name == command)?;
            return Some(format!(
                "Usage: fno do target {command} {usage}\n\n{note}\n"
            ));
        }
        ["do", "state", "--help" | "-h"] => {
            return Some("Usage: fno do state <show|set|init|archive> [--path FILE] [--field NAME] [--value VALUE] [--type TYPE] [--allow-stub] [--force] [--json]\n".into());
        }
        ["mux", "pane", "run", "--help" | "-h"] => {
            return Some(format!(
                "Usage: fno mux pane run [options] [--] <command> [args...]\n       fno mux pane run [options] --shot <file>\n\nOptions: --cwd <dir>, --worker <name>, --fno-id <id>, --session <name>, --json, --claim, --fit, --workspace <name>, --split <direction>, --tab <name>, --at <pane>, --from <anchor>, --max-panes <n>, --size <cols>x<rows>, --width <n>, --height <n>, --rect <x,y,w,h>, --window-id <n>, --timeout <seconds>.\n\n{}\n",
                crate::mux_cli::PANE_RUN_WORKER_HELP
            ));
        }
        ["mux", command @ ("serve" | "where"), "--help" | "-h"] => {
            return Some(crate::cli_args::render_path_help(&["mux", command]));
        }
        ["mux", path @ .., "help", "--help" | "-h"] => {
            let mut full = vec!["mux"];
            full.extend_from_slice(path);
            if !crate::cli_args::render_path_help(&full).is_empty() {
                return Some(format!(
                    "Usage: fno {} help [command]\n\nPrint help for a command.\n",
                    full.join(" ")
                ));
            }
        }
        ["mux", path @ .., "--help" | "-h"] if path.len() >= 2 => {
            let mut full = vec!["mux"];
            full.extend_from_slice(path);
            let body = crate::cli_args::render_path_help(&full);
            if !body.is_empty() {
                return Some(body);
            }
        }
        _ => {}
    }
    let (path, rest) = match words.as_slice() {
        [a, b, rest @ ..] if table(&format!("{a} {b}")).is_some() => (format!("{a} {b}"), rest),
        [a, rest @ ..] => (a.to_string(), rest),
        [] => return None,
    };
    let rows = table(&path)?;
    let help = match rest {
        [] => path != "doctor",
        ["--help" | "-h"] => true,
        ["--help", "--all"] if path == "config" => true,
        _ => false,
    };
    help.then(|| {
        let mut text = render(
            &format!("Usage: fno {path} <command> [args]"),
            rows,
            &format!("Run fno {path} <command> --help for a command's own help.\n"),
        );
        if path == "config" {
            text.push_str("Run fno config --help --all for the moved spellings.\n");
            if rest.contains(&"--all") {
                text.push_str("\nMoved spellings:\n");
                for (old, new) in crate::command_names::moved_rows()
                    .into_iter()
                    .filter(|(old, _)| old.starts_with("config "))
                {
                    text.push_str(&format!("  fno {old} -> fno {new}\n"));
                }
            }
        }
        text
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn root_and_group_menus_answer_natively() {
        let menu = root(false);
        for name in crate::command_names::live_roots() {
            assert!(
                menu.contains(&format!("  {name} ")),
                "{name} missing:\n{menu}"
            );
        }
        assert!(!menu.contains("Retired names"));
        assert!(root(true).contains("Retired names"));
        assert!(classify(&os(&["do", "--help"]))
            .unwrap()
            .contains("  target "));
        assert!(classify(&os(&["config"])).unwrap().contains("  set "));
        // Bare `fno doctor` is the health report, not the menu.
        assert!(classify(&os(&["doctor"])).is_none());
        assert!(classify(&os(&["doctor", "-h"])).is_some());
        assert!(classify(&os(&["do", "target", "--help"]))
            .unwrap()
            .contains("  start "));
        assert!(classify(&os(&["do", "target", "start", "--help"])).is_none());
        assert!(classify(&os(&["backlog", "--help"])).is_none());
    }
}
