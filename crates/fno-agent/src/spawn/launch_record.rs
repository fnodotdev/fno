//! The launch record: who started a session, written by the launcher and
//! claimed by the child.
//!
//! A `claude --bg` child cannot see its launcher. Every bg worker is a child
//! of one claude daemon pid and its env carries no launcher session id, so
//! env intent and the ppid chain both lose the lead. The launcher's own
//! PreToolUse Bash hook does see the launch command, so it writes a record
//! under `<agents home>/launches/pending/`. The child's SessionStart report,
//! which all six harnesses send, claims the record by harness, cwd, name and
//! a short window, and the claim stamps the node's first-launch edge.
//!
//! A record never names a parent it did not observe: no launcher session id,
//! no record. A claim never guesses: two equal candidates claim nothing.

use crate::harness::{AsHarness, Harness};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// How long a pending record stays claimable, and the prune age.
pub const WINDOW_MS: i64 = 10 * 60 * 1000;

/// One observed launch. `cwd` is where the child starts; the `launcher_*`
/// triple is the parent edge the claim writes. `slot` is the grid policy's
/// intended placement, carried by a dispatcher that already knows where the
/// worker should sit; a hook-written record observes none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    /// The lane this launch bills (a routing row's provider axis), carried
    /// by a dispatcher that already resolved the lane. A typed native line
    /// names none and holds no lane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The model the dispatcher's route named, carried so the minted row
    /// records the request before any transcript shows what ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The session a `claude --bg --resume <id>` line continues.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    pub cwd: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    #[serde(flatten)]
    pub launch: Launch,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_basis: Option<String>,
    pub launcher_session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher_harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher_cwd: Option<String>,
    pub launched_at_ms: i64,
    #[serde(default)]
    pub command: String,
    /// Amended by the launcher after the exec: the session head the launch's
    /// own output named (`backgrounded · <head> · <name>`). The one id the
    /// launcher observed the launch producing, so the claim can bind by the
    /// launched session instead of by cwd or recency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_short_id: Option<String>,
    /// Set by the claim: the child that took this record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_at_ms: Option<i64>,
    /// The launcher's merge refusal. A pool-spare worker inherits none of the
    /// launcher's env, so the verdict rides the record the child claims.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_merge: bool,
}

/// The session that starts and wants its launcher.
#[derive(Debug, Clone)]
pub struct Child {
    pub harness: String,
    pub session_id: String,
    pub cwd: String,
    pub name: Option<String>,
    pub started_at_ms: i64,
    /// The child's own claude-bg job head (the `CLAUDE_JOB_DIR` stem): the
    /// launch id the harness itself proves for this process. `None` outside
    /// a bg job. A reported session head that disagrees with it is a marker
    /// the process inherited from the launcher chain, never its identity.
    pub job_short: Option<String>,
}

/// This process's claude-bg job head, when it runs as one: the
/// `CLAUDE_JOB_DIR` stem. It equals the session head at birth; a resume
/// can change the session while keeping this job id.
pub fn claude_job_short() -> Option<String> {
    let dir = std::env::var_os("CLAUDE_JOB_DIR")?;
    let stem = Path::new(&dir).file_name()?.to_str()?.to_ascii_lowercase();
    (!stem.is_empty()).then_some(stem)
}

fn pending_dir(root: &Path) -> PathBuf {
    root.join("launches").join("pending")
}

fn claimed_dir(root: &Path) -> PathBuf {
    root.join("launches").join("claimed")
}

// ---------------------------------------------------------------------------
// parse

/// Split a shell command into simple-command segments of unquoted words.
/// Quotes and backslashes are honored; `&&`, `||`, `;`, `|`, `&` and
/// newlines end a segment. Redirections and substitutions are not expanded:
/// a launch hidden behind them is not seen, which is the documented gap.
fn segments(cmd: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = cmd.chars().peekable();
    let end_word = |words: &mut Vec<String>, word: &mut String, in_word: &mut bool| {
        if *in_word {
            words.push(std::mem::take(word));
            *in_word = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                for q in chars.by_ref() {
                    if q == '\'' {
                        break;
                    }
                    word.push(q);
                }
            }
            '"' => {
                in_word = true;
                while let Some(q) = chars.next() {
                    match q {
                        '"' => break,
                        '\\' => {
                            if let Some(n) = chars.next() {
                                word.push(n);
                            }
                        }
                        _ => word.push(q),
                    }
                }
            }
            '\\' => {
                if let Some(n) = chars.next() {
                    if n != '\n' {
                        in_word = true;
                        word.push(n);
                    }
                }
            }
            // `2>&1` and `&>` are redirections, not a background separator.
            '&' if (in_word && word.ends_with(['>', '<'])) || chars.peek() == Some(&'>') => {
                in_word = true;
                word.push(c);
            }
            ';' | '&' | '|' | '\n' => {
                end_word(&mut words, &mut word, &mut in_word);
                if !words.is_empty() {
                    out.push(std::mem::take(&mut words));
                }
            }
            c if c.is_whitespace() => end_word(&mut words, &mut word, &mut in_word),
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    end_word(&mut words, &mut word, &mut in_word);
    if !words.is_empty() {
        out.push(words);
    }
    out
}

/// Harnesses whose binary name equals their id, past claude and codex, each
/// with the subcommand words that start no session: a login, a listing, a
/// server host. A word that starts a session or runs a command stays off.
#[rustfmt::skip]
const PROMPT_HARNESSES: &[(&str, &[&str])] = &[
    ("agy", &[
        "acp", "agent", "agents", "changelog", "conversations", "help", "install", "login",
        "logout", "mcp", "mic-serve", "models", "plugin", "plugins", "remote-control", "server",
        "update", "usage",
    ]),
    ("opencode", &[
        "acp", "api", "auth", "debug", "mcp", "models", "pair", "plugin", "reload", "serve",
        "service", "session", "stats", "uninstall", "update", "upgrade",
    ]),
    ("pi", &["auth", "config", "install", "list", "mcp", "remove", "uninstall", "update"]),
    ("gemini", &[
        "extension", "extensions", "gemma", "hook", "hooks", "mcp", "models", "skill", "skills",
    ]),
    ("cursor-agent", &[
        "about", "create-chat", "help", "install-shell-integration", "login", "logout", "ls",
        "mcp", "models", "status", "uninstall-shell-integration", "update", "upgrade",
        "whoami",
    ]),
    ("grok", &[
        "completions", "disk-usage", "doctor", "du", "export", "help", "import", "inspect",
        "leader", "login", "logout", "mcp", "memory", "models", "plugin", "sessions", "setup",
        "share", "trace", "update", "usage", "v", "version", "worktree",
    ]),
    ("zcode", &[
        "agent-server", "app-server", "commands", "doctor", "help", "hooks", "login", "logout",
        "plugin", "plugins", "skills", "storage-migrate", "version",
    ]),
    // `resume` is a rejoin, not a launch.
    ("muse", &[
        "auth", "config", "export", "init", "login", "logout", "mcp", "model-profile", "plugins",
        "resume", "sandbox", "schema", "serve", "session-message", "skills", "trace", "voice",
    ]),
];

/// Flags that take a value, so the value is not read as the prompt.
const VALUE_FLAGS: &[&str] = &[
    "-n",
    "--name",
    "--title",
    "-m",
    "--model",
    "--settings",
    "--permission-mode",
    "--add-dir",
    "--effort",
    "-c",
    "--config",
    "-C",
    "--cd",
    "--cwd",
    "-H",
    "--harness",
    "-P",
    "--provider",
    "--node",
    "--agent",
    "--session-id",
    "--resume",
    "-r",
    "--substrate",
    "--account",
    "--route",
    "--mcp-config",
    "--append-system-prompt",
    "--system-prompt",
    "-s",
    "--sandbox",
    "-a",
    "--ask-for-approval",
    "--output-format",
    "--input-format",
    "--max-turns",
    "--allowedTools",
    "--disallowedTools",
    "--profile",
    "--dir",
    "--attach",
    "--remote",
    "--server",
    "--log-level",
    "--leader-socket",
    "--debug-file",
    "--api-key",
    "--locale",
];

fn flag_value(args: &[String], names: &[&str]) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if names.contains(&a.as_str()) {
            return it.next().cloned();
        }
        for n in names.iter().filter(|n| n.starts_with("--")) {
            if let Some(v) = a.strip_prefix(&format!("{n}=")) {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// The non-flag words, skipping each value-taking flag's value.
fn positionals(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--" {
            out.extend(it.by_ref().cloned());
            break;
        }
        if a.starts_with('-') {
            if VALUE_FLAGS.contains(&a.as_str()) {
                it.next();
            }
            continue;
        }
        if let Some(op_len) = redirection_op_len(a) {
            // A bare operator (`>`, `2>`) takes the next word as its target.
            if op_len == a.len() {
                it.next();
            }
            continue;
        }
        out.push(a.clone());
    }
    out
}

/// The length of a leading redirection operator (`>`, `>>`, `2>`, `&>`,
/// `<`, `2>&1`), or `None` when the word is not a redirection.
fn redirection_op_len(word: &str) -> Option<usize> {
    let digits = word.chars().take_while(char::is_ascii_digit).count();
    let rest = &word[digits..];
    let rest_amp = rest.strip_prefix('&').unwrap_or(rest);
    if !rest_amp.starts_with(['>', '<']) {
        return None;
    }
    let ops = word
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '>' | '<' | '&'))
        .count();
    Some(ops)
}

fn has_any(args: &[String], flags: &[&str]) -> bool {
    args.iter().any(|a| flags.contains(&a.as_str()))
}

/// The id after `--resume`/`-r`. A bare `-r` opens claude's picker and
/// names no session.
fn resume_target(args: &[String]) -> Option<String> {
    flag_value(args, &["-r", "--resume"]).filter(|v| !v.starts_with('-'))
}

/// Whether a real `--dry-run` argument rides a `fno agent spawn` line: the
/// client plans, prints and exits (the spawn preflight), so a record here
/// would sit pending until spawn_watch mailed a false "stalled" at the
/// 4-minute deadline, and the gate's burst and lane reads would hold a
/// phantom seat. The tokens mirror the client's own parse (the
/// normalize_value_flags pass): phone dashes fold, the `--argv` and `--`
/// fences end flag parsing, `=true` folds to the bare flag, `=false` drops
/// it. A quoted prompt keeps `--dry-run` inside one token, so the
/// exact-token match cannot read it as the flag, and an unquoted
/// `$(cat file)` is positional-looking tokens, watched as a real spawn.
/// The value-skip unions this file's table with the client's own
/// value-flag predicate: the client consumes `--plan --dry-run` as a plan
/// value (client.rs `str_arg`), so a table that lacks `--plan` would
/// mistake that line for a dry run and unwatch a real spawn.
fn dry_run_spawn_args(rest: &[String]) -> bool {
    let folded = crate::cli_args::fold_phone_dashes(rest);
    let mut it = folded.iter();
    while let Some(tok) = it.next() {
        let tok = tok.as_str();
        if tok == "--argv" || tok == "--" {
            return false;
        }
        if tok == "--dry-run" || tok == "--dry-run=true" {
            return true;
        }
        if VALUE_FLAGS.contains(&tok) || crate::spawn_admission::is_value_flag(tok) {
            it.next();
            continue;
        }
    }
    false
}

/// Why an agent-typed `claude --bg` line must not run, or `None`.
///
/// A `--resume` of a session that still runs starts a COPY under a new id
/// whose status line shows the old id. `held` answers whether a live process
/// holds a session id. A missing `--name` is no refusal: [`unnamed_claude_bg`]
/// supplies one.
pub fn claude_bg_refusal(launches: &[Launch], held: impl Fn(&str) -> bool) -> Option<String> {
    for launch in launches
        .iter()
        .filter(|l| l.harness.as_harness() == Harness::Claude)
    {
        if let Some(id) = launch.resume.as_deref().filter(|id| held(id)) {
            let short: String = id.chars().take(8).collect();
            return Some(format!(
                "claude --bg --resume {id}: that session is still running, and the resume \
                 would start a copy under a new session id. Mail it with \
                 `fno mail send {short} ...`, attach it with `claude attach {short}`, \
                 or stop it first."
            ));
        }
    }
    None
}

/// What the hook does with an unnamed `claude --bg` line.
#[derive(Debug, PartialEq, Eq)]
pub enum UnnamedBg {
    /// The line with `--name <name>` inserted after its one `claude --bg`.
    Rewrite { command: String, name: String },
    /// The line cannot take one unambiguous insert; it runs as typed.
    Warn(String),
}

/// An unnamed line lets claude title the row from the first prompt, so a
/// recovery prompt that opens "Lead X (id): ..." reads as that lead, and a
/// `--resume` copy keeps the old session's name. The derived name is the
/// node the line names, else its working directory's last component.
pub fn unnamed_claude_bg(cmd: &str, launches: &[Launch]) -> Option<UnnamedBg> {
    let unnamed: Vec<&Launch> = launches
        .iter()
        .filter(|l| l.harness.as_harness() == Harness::Claude && l.name.is_none())
        .collect();
    let launch = unnamed.first()?;
    let derived = launch
        .node
        .clone()
        .or_else(|| {
            Path::new(&launch.cwd)
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
        })
        .map(|n| {
            n.chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '-'
                    }
                })
                .collect::<String>()
        })
        // A leading `-` would read as a flag (`~/.fno` gives `-fno`).
        .map(|n| n.trim_start_matches('-').to_string())
        .filter(|n| !n.is_empty());
    match derived {
        Some(name) if unnamed.len() == 1 && cmd.matches("claude --bg").count() == 1 => {
            Some(UnnamedBg::Rewrite {
                command: cmd.replacen("claude --bg", &format!("claude --bg --name {name}"), 1),
                name,
            })
        }
        _ => Some(UnnamedBg::Warn(
            "claude --bg has no --name, so claude titles the row from the first prompt. \
             Add `--name <worker name>` (the node slug for node work) next time."
                .to_string(),
        )),
    }
}

fn seed_node(seed: Option<&String>) -> Option<String> {
    seed.and_then(|s| crate::node_seed::scan_seed_node(s))
}

fn join_cwd(base: &str, dir: &str) -> String {
    let p = Path::new(dir);
    if p.is_absolute() {
        dir.to_string()
    } else if let Some(rest) = dir.strip_prefix("~/") {
        std::env::var("HOME")
            .map(|h| format!("{h}/{rest}"))
            .unwrap_or_else(|_| dir.to_string())
    } else {
        Path::new(base).join(p).to_string_lossy().into_owned()
    }
}

/// Every launch a shell command starts, with the cwd each child starts in.
pub fn parse_command(cmd: &str, cwd: &str) -> Vec<Launch> {
    // A heredoc body is data, not commands: past its opening line, a
    // document that mentions `claude --bg` must not read as a launch.
    let cmd = if cmd.contains("<<") {
        cmd.lines().next().unwrap_or_default()
    } else {
        cmd
    };
    let mut out = Vec::new();
    let mut here = cwd.to_string();
    for seg in segments(cmd) {
        segment_launches(&seg, &mut here, &mut out);
    }
    out
}

/// One codex subcommand word that is not a launch: a daemon, a login, a
/// listing. `exec` and `resume` have their own match arms; `review` and
/// `fork` start a session, so they stay off this table.
const CODEX_SUBCOMMANDS: &[&str] = &[
    "app-server",
    "daemon",
    "login",
    "logout",
    "mcp",
    "apply",
    "cloud",
    "completion",
    "debug",
    "thread",
    "usage",
    "doctor",
    "sandbox",
    "features",
    "agents",
    "plugin",
    "remote-control",
    "app",
    "update",
    "queue",
    "archive",
    "delete",
    "migrate-rollouts",
    "migrate-nfs-db",
    "unarchive",
    "exec-server",
    "help",
];

/// The launches one simple-command segment starts. `here` carries the cd
/// across segments; a `fno mux pane run -- <argv>` head recurses into the
/// argv after the fence, which is the command fno only places.
fn segment_launches(seg: &[String], here: &mut String, out: &mut Vec<Launch>) {
    let mut i = 0;
    // Wrapper heads that run the next word as the command.
    while i < seg.len() {
        let w = seg[i].as_str();
        if w.contains('=') && !w.starts_with('-') && !w.starts_with('=') {
            i += 1;
        } else if matches!(w, "env" | "nohup" | "exec" | "command" | "caffeinate") {
            i += 1;
        } else if matches!(w, "timeout" | "gtimeout") {
            i += 2;
        } else {
            break;
        }
    }
    let Some(head) = seg.get(i) else { return };
    let args = &seg[i + 1..];
    if head == "cd" {
        if let Some(dir) = args.first() {
            *here = join_cwd(here, dir);
        }
        return;
    }
    if has_any(args, &["--help", "-h", "--version", "-v", "-V"]) {
        return;
    }
    let bin = Path::new(head)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    // `fno mux pane run [--flags] -- <argv>`: fno places the pane, and the
    // argv after the fence is the launch. Parse it as the command it is.
    if matches!(bin.as_str(), "fno" | "fno-agent")
        && args.first().map(String::as_str) == Some("mux")
        && args.get(1).map(String::as_str) == Some("pane")
        && args.get(2).map(String::as_str) == Some("run")
    {
        if let Some(j) = args.iter().position(|a| a == "--") {
            let inner = &args[j + 1..];
            if !inner.is_empty() {
                // The fence's own cd moves the pane's parse, never the outer
                // command's cwd: a `pane run -- cd /w && claude --bg x` line
                // runs its cd inside the pane.
                let mut inner_here = here.clone();
                let inner_seg: Vec<String> = inner.to_vec();
                segment_launches(&inner_seg, &mut inner_here, out);
            }
        }
        return;
    }
    let launch = match bin.as_str() {
        "claude" => {
            if !has_any(args, &["--bg", "--background"]) {
                return;
            }
            let pos = positionals(args);
            Some(Launch {
                harness: "claude".into(),
                resume: resume_target(args),
                name: flag_value(args, &["-n", "--name"]),
                node: seed_node(pos.last()),
                slot: None,
                provider: None,
                model: None,
                cwd: here.clone(),
            })
        }
        "codex" => {
            // Global options can precede the subcommand (the resume builder
            // emits `--dangerously-bypass-hook-trust --cd /w resume <id>`),
            // so the subcommand is the first positional, past flags and
            // flag values.
            #[rustfmt::skip]
            const CODEX_VALUE_FLAGS: &[&str] = &[
                "-C", "--cd", "-c", "--config", "-m", "--model", "-p", "--profile",
                "-s", "--sandbox", "-a", "--ask-for-approval", "-i", "--image",
                "--enable", "--disable", "--remote", "--remote-auth-token-env",
                "--env", "--local-provider", "--add-dir",
            ];
            let mut sub_pos = None;
            let mut i = 0;
            while i < args.len() {
                let w = args[i].as_str();
                if w.starts_with('-') && w != "-" {
                    i += if CODEX_VALUE_FLAGS.contains(&w) { 2 } else { 1 };
                } else {
                    sub_pos = Some(i);
                    break;
                }
            }
            let sub = sub_pos.and_then(|p| args.get(p)).map(String::as_str);
            let pos_all = positionals(args);
            match sub {
                // `codex exec [flags] <prompt>` - the one-shot; a resume is
                // not a launch.
                Some("exec" | "e") => {
                    let after = sub_pos.map_or(1, |p| p + 1);
                    if args.get(after).map(String::as_str) == Some("resume") {
                        return;
                    }
                    let pos = positionals(&args[after..]);
                    let cwd = flag_value(args, &["-C", "--cd"])
                        .map(|d| join_cwd(here, &d))
                        .unwrap_or_else(|| here.clone());
                    Some(Launch {
                        harness: "codex".into(),
                        resume: None,
                        name: None,
                        node: seed_node(pos.last()),
                        slot: None,
                        provider: None,
                        model: None,
                        cwd,
                    })
                }
                // `codex resume <id>` is a rejoin, not a launch.
                Some("resume") => return,
                Some(s) if CODEX_SUBCOMMANDS.contains(&s) => return,
                // Interactive `codex [flags] "<prompt>"`, `--remote` included:
                // the first non-flag word is the prompt.
                _ => {
                    if pos_all.is_empty() {
                        return;
                    }
                    let cwd = flag_value(args, &["-C", "--cd"])
                        .map(|d| join_cwd(here, &d))
                        .unwrap_or_else(|| here.clone());
                    Some(Launch {
                        harness: "codex".into(),
                        resume: None,
                        name: None,
                        node: seed_node(pos_all.last()),
                        slot: None,
                        provider: None,
                        model: None,
                        cwd,
                    })
                }
            }
        }
        "fno" | "fno-agent" => {
            let rest: &[String] = if bin == "fno" {
                if !matches!(args.first().map(String::as_str), Some("agent" | "agents")) {
                    return;
                }
                &args[1..]
            } else {
                args
            };
            if rest.first().map(String::as_str) != Some("spawn") {
                return;
            }
            let rest = &rest[1..];
            if dry_run_spawn_args(rest) {
                // A dry run seats nothing: writing its record would leave a
                // phantom pending launch that spawn_watch reads as stalled.
                return;
            }
            let pos = positionals(rest);
            let cwd = flag_value(rest, &["-c", "--cwd"])
                .map(|d| join_cwd(here, &d))
                .unwrap_or_else(|| here.clone());
            Some(Launch {
                harness: flag_value(rest, &["-H", "--harness"]).unwrap_or_else(|| "claude".into()),
                resume: None,
                name: flag_value(rest, &["--name"]),
                node: flag_value(rest, &["--node"]).or_else(|| seed_node(pos.first())),
                slot: None,
                provider: None,
                model: None,
                cwd,
            })
        }
        other => {
            let Some((_, management)) = PROMPT_HARNESSES.iter().find(|(h, _)| *h == other) else {
                return;
            };
            let (args, sub) = match args.first().map(String::as_str) {
                Some("run") | Some("exec") => (&args[1..], true),
                _ => (args, false),
            };
            #[rustfmt::skip]
            const SESSION_FLAGS: &[&str] = &[
                "-p", "--print", "--prompt", "-i", "--prompt-interactive", "--single", "--target",
            ];
            // `flag_value` reads the `--prompt=x` spelling, which zcode uses.
            let print = has_any(args, SESSION_FLAGS) || flag_value(args, SESSION_FLAGS).is_some();
            let pos = positionals(args);
            let idle = pos.first().is_none_or(|w| management.contains(&w.as_str()));
            if !sub && !print && idle {
                return;
            }
            let seed = flag_value(args, &["-p", "--print", "--prompt"])
                .filter(|v| !v.starts_with('-'))
                .or_else(|| pos.last().cloned());
            Some(Launch {
                harness: other.to_string(),
                resume: None,
                name: flag_value(args, &["-n", "--name", "--title"]),
                node: seed_node(seed.as_ref()),
                slot: None,
                provider: None,
                model: None,
                cwd: here.clone(),
            })
        }
        _ => None,
    };
    out.extend(launch);
}

/// The cheap first test the hook runs on every Bash call: no harness word,
/// no parse.
/// Whether the line runs `fno agent spawn`, in either root spelling.
pub(crate) fn names_fno_spawn(cmd: &str) -> bool {
    cmd.contains("agent spawn") || cmd.contains("agents spawn")
}

pub fn may_launch(cmd: &str) -> bool {
    ["claude", "codex", "spawn"]
        .into_iter()
        .chain(PROMPT_HARNESSES.iter().map(|(h, _)| *h))
        .filter(|w| *w != "pi")
        .any(|w| cmd.contains(w))
        || cmd.split_whitespace().any(|w| w == "pi")
}

// ---------------------------------------------------------------------------
// write

fn canonical(cwd: &str) -> String {
    std::fs::canonicalize(cwd)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| cwd.trim_end_matches('/').to_string())
}

/// The record's file key, public so the adopt can name the record it claimed
/// as the birth event's `spawn_id`.
pub(crate) fn file_key(r: &Record) -> String {
    let mut h = Sha256::new();
    h.update(r.launcher_session.as_bytes());
    h.update(b"\0");
    h.update(r.launch.harness.as_bytes());
    h.update(b"\0");
    h.update(r.launch.cwd.as_bytes());
    h.update(b"\0");
    match &r.launch.name {
        // One named launch is one file, whichever writer saw it first.
        Some(n) => h.update(n.as_bytes()),
        None => h.update(r.launched_at_ms.to_string().as_bytes()),
    }
    let digest = h.finalize();
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{}-{hex}.json", r.launched_at_ms)
}

fn write_atomic(path: &Path, value: &Record) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, &serde_json::to_vec(value)?)?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// The launcher's post-exec amendment: stamp the session head the launch's
/// own output named onto this launch's pending record. Scans the pending
/// dir for records named `name` and rewrites the newest one that does not
/// carry a head yet; a False return is one stderr line for the launcher,
/// never a launch failure. `claude --bg` prints the head on its first
/// stdout line, so the launcher learns it while the child still boots.
pub fn amend_launch_short_id(root: &Path, name: &str, short: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(pending_dir(root)) else {
        return false;
    };
    let mut best: Option<(std::fs::DirEntry, Record)> = None;
    for entry in entries.flatten() {
        let Some(record) = read_record(&entry.path()) else {
            continue;
        };
        if record.launch.name.as_deref() != Some(name) || record.launch_short_id.is_some() {
            continue;
        }
        match &best {
            Some((_, current)) if current.launched_at_ms >= record.launched_at_ms => {}
            _ => best = Some((entry, record)),
        }
    }
    let Some((entry, record)) = best else {
        return false;
    };
    let mut record = record;
    record.launch_short_id = Some(short.to_string());
    write_atomic(&entry.path(), &record).is_ok()
}

/// Delete pending records older than the window. Best effort.
fn prune(root: &Path, now_ms: i64) {
    let Ok(entries) = std::fs::read_dir(pending_dir(root)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let born = name.split('-').next().and_then(|t| t.parse::<i64>().ok());
        if born.is_some_and(|b| now_ms - b > WINDOW_MS) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Write one pending record per launch the command starts. Returns how many
/// were written. A missing launcher session writes nothing: a record that
/// names no parent proves nothing.
pub fn record_command(
    root: &Path,
    cmd: &str,
    cwd: &str,
    launcher_session: Option<&str>,
    launcher_harness: Option<&str>,
    now_ms: i64,
) -> std::io::Result<usize> {
    let Some(session) = launcher_session.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(0);
    };
    let launches = parse_command(cmd, cwd);
    if launches.is_empty() {
        return Ok(0);
    }
    prune(root, now_ms);
    let command: String = cmd.chars().take(300).collect();
    for launch in launches.iter().cloned() {
        write_record_with(
            root,
            launch,
            session,
            launcher_harness,
            Some(cwd),
            Some(&command),
            now_ms,
        )?;
    }
    Ok(launches.len())
}

/// Write one pending record for a dispatcher that has no Bash hook (a daemon
/// dispatch, an advance). Same shape, window and claim rules as a
/// hook-written record; the `Launch` carries the intended `slot`.
pub fn write_record(
    root: &Path,
    launch: Launch,
    launcher_session: &str,
    launcher_harness: Option<&str>,
    launcher_cwd: &str,
    now_ms: i64,
) -> std::io::Result<()> {
    prune(root, now_ms);
    write_record_with(
        root,
        launch,
        launcher_session,
        launcher_harness,
        Some(launcher_cwd),
        None,
        now_ms,
    )
}

fn write_record_with(
    root: &Path,
    mut launch: Launch,
    launcher_session: &str,
    launcher_harness: Option<&str>,
    launcher_cwd: Option<&str>,
    command: Option<&str>,
    now_ms: i64,
) -> std::io::Result<()> {
    launch.cwd = canonical(&launch.cwd);
    let node_basis = if launch.node.is_none() {
        launch.node = crate::state::load_registry(&root.join("registry.json"))
            .ok()
            .and_then(|registry| {
                parent_node(&registry.entries, launcher_session, launcher_harness)
            });
        launch.node.as_ref().map(|_| "parent".to_string())
    } else {
        None
    };
    let record = Record {
        launch,
        node_basis,
        launcher_session: launcher_session.to_string(),
        launcher_harness: launcher_harness.map(str::to_string),
        launcher_cwd: launcher_cwd.map(str::to_string),
        launched_at_ms: now_ms,
        command: command.unwrap_or_default().to_string(),
        launch_short_id: None,
        child_session: None,
        claimed_at_ms: None,
        no_merge: false,
    };
    write_atomic(&pending_dir(root).join(file_key(&record)), &record)
}

/// Stamp the launcher's merge refusal onto the newest pending record named
/// `name`, before the child can claim it. False when no record matched.
pub fn amend_launch_no_merge(root: &Path, name: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(pending_dir(root)) else {
        return false;
    };
    let newest = entries
        .flatten()
        .filter_map(|e| read_record(&e.path()).map(|r| (e.path(), r)))
        .filter(|(_, r)| r.launch.name.as_deref() == Some(name))
        .max_by_key(|(_, r)| r.launched_at_ms);
    let Some((path, mut record)) = newest else {
        return false;
    };
    record.no_merge = true;
    write_atomic(&path, &record).is_ok()
}

/// Whether the launch record a session claimed carries the launcher's merge
/// refusal.
pub fn claimed_no_merge(root: &Path, session_id: &str) -> bool {
    claimed_edge(root, session_id).is_some_and(|r| r.no_merge)
}

/// A launcher's node is inherited only when its full session and harness
/// agree. Conflicting registry rows cannot assign work to the child.
pub(crate) fn parent_node(
    entries: &[crate::state::RegistryEntry],
    session: &str,
    harness: Option<&str>,
) -> Option<String> {
    let harness = harness.filter(|h| !h.is_empty())?;
    let mut nodes = entries
        .iter()
        .filter(|row| {
            row.harness_name() == harness
                && row.harness_session_id.as_deref().is_some_and(|sid| {
                    !session.is_empty() && crate::claims::same_session_id(sid, session)
                })
        })
        .filter_map(|row| row.node.as_deref().filter(|node| !node.is_empty()));
    let node = nodes.next()?;
    nodes.all(|other| other == node).then(|| node.to_string())
}

// ---------------------------------------------------------------------------
// claim

fn read_record(path: &Path) -> Option<Record> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The record a child already claimed, if any.
pub fn claimed_edge(root: &Path, session_id: &str) -> Option<Record> {
    if session_id.is_empty() || session_id.contains('/') {
        return None;
    }
    read_record(&claimed_dir(root).join(format!("{session_id}.json")))
}

/// Every pending and claimed record written since `since_ms`, with its path.
/// The first-turn watch reads both: a pending record is a launch no child
/// has claimed yet, a claimed one names the child's session. Claimed records
/// are kept for good, so the file time bounds the read before any parse.
pub(crate) fn records(root: &Path, since_ms: i64) -> Vec<(PathBuf, Record)> {
    let recent = |e: &std::fs::DirEntry| {
        e.metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .is_none_or(|d| d.as_millis() as i64 >= since_ms)
    };
    [pending_dir(root), claimed_dir(root)]
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .filter(recent)
        .filter_map(|e| read_record(&e.path()).map(|r| (e.path(), r)))
        .collect()
}

/// The names of pending records holding `provider`'s lane: a dispatcher's
/// record stands between the gate pass and the session report, where no
/// registry row exists to count, so the record itself is the seat. Records
/// past the claim window have lapsed (the prune deletes them on the next
/// write) and hold nothing; a record with no provider rides no lane.
pub fn pending_for_provider(root: &Path, provider: &str, now_ms: i64) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(pending_dir(root)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| read_record(&entry.path()))
        .filter(|record| {
            record.launch.provider.as_deref() == Some(provider)
                && now_ms - record.launched_at_ms <= WINDOW_MS
        })
        .filter_map(|record| record.launch.name)
        .collect();
    names.sort();
    names
}

/// Claim the one pending record this child is the launch of. A record whose
/// name equals the child's name wins outright; otherwise exactly one
/// candidate must remain. The claim is a rename, so a lost race moves on.
pub fn claim(root: &Path, child: &Child) -> Option<Record> {
    if let Some(done) = claimed_edge(root, &child.session_id) {
        return Some(done);
    }
    if child.session_id.is_empty() || child.session_id.contains('/') {
        return None;
    }
    // A claude bg child whose own job head disagrees with its reported
    // session head carries a marker it inherited from the launcher chain
    // (the daemon and its spare pass a dead worker's env down the process
    // tree). Nothing it says about which launch it is can be trusted, so it
    // claims nothing: not an amended record, not one its inherited name
    // matches. A fresh bg job's job head IS its session head, so a clean
    // worker passes; resume reports never reach claim at all.
    if child.harness.as_harness() == Harness::Claude {
        if let Some(job) = &child.job_short {
            if crate::identity::canonical_handle(&child.session_id) != *job {
                eprintln!(
                    "launch record: session {} names job head {job}; claiming nothing \
                     (the id is inherited lineage, not this process's identity)",
                    child.session_id
                );
                return None;
            }
        }
    }
    let cwd = canonical(&child.cwd);
    let head = crate::identity::canonical_handle(&child.session_id);
    let mut candidates: Vec<(PathBuf, Record)> = std::fs::read_dir(pending_dir(root))
        .ok()?
        .flatten()
        .filter_map(|e| read_record(&e.path()).map(|r| (e.path(), r)))
        .filter(|(_, r)| {
            r.launch.harness == child.harness
                && r.launch.cwd == cwd
                && r.launched_at_ms <= child.started_at_ms + 5_000
                && child.started_at_ms - r.launched_at_ms <= WINDOW_MS
                // A named record belongs to the child with that name only: an
                // interactive session in the same cwd knows no name, and must
                // never take a bg worker's record.
                // The session head is the identity proof and outranks the
                // label: an amended record the child's own head names needs
                // no name, which can still be unset or stale at this report.
                && (match (&r.launch.name, &child.name) {
                    (Some(a), Some(b)) => a == b,
                    (Some(_), None) => false,
                    (None, _) => true,
                } || r.launch_short_id.as_deref() == Some(head.as_str()))
                // An amended record names the session the launch produced:
                // bind by the launched session id, never by cwd or recency.
                // A record without the amendment keeps today's match.
                && r.launch_short_id.as_deref().is_none_or(|short| short == head)
        })
        .collect();
    candidates.sort_by_key(|(_, r)| r.launched_at_ms);
    let named: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, (_, r))| r.launch.name.is_some() && r.launch.name == child.name)
        .map(|(i, _)| i)
        .collect();
    let pick: Vec<usize> = if !named.is_empty() {
        named
    } else if candidates.len() == 1 {
        vec![0]
    } else {
        if candidates.len() > 1 {
            eprintln!(
                "launch record: {} candidates match {} session {} in {cwd}; none claimed",
                candidates.len(),
                child.harness,
                child.session_id
            );
        }
        return None;
    };
    let dest = claimed_dir(root).join(format!("{}.json", child.session_id));
    std::fs::create_dir_all(claimed_dir(root)).ok()?;
    for i in pick {
        let (path, record) = &candidates[i];
        // The rename is the claim: a racing child that renamed first leaves
        // this path missing, and we try the next one.
        if std::fs::rename(path, &dest).is_ok() {
            let mut record = record.clone();
            record.child_session = Some(child.session_id.clone());
            record.claimed_at_ms = Some(child.started_at_ms);
            let _ = write_atomic(&dest, &record);
            return Some(record);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// the node's first-launch edge

/// The stamp's answer when one read settles it: the node is missing, or its
/// edge is already set. `None` means the locked write must decide.
fn settled(graph: &Path, node: &str) -> Result<Option<Stamp>, String> {
    use rusqlite::OptionalExtension;
    let db = crate::backlog::open(graph)?;
    let exists: Option<i64> = db
        .query_row("SELECT 1 FROM nodes WHERE id = ?1", [node], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Ok(Some(Stamp::NoNode));
    }
    let edge: Option<String> = db
        .query_row(
            "SELECT spawned_by_session FROM node_provenance WHERE node_id = ?1",
            [node],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .flatten()
        .filter(|s: &String| !s.is_empty());
    Ok(edge.map(Stamp::Kept))
}

/// What one stamp did, for receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stamp {
    Wrote,
    Kept(String),
    NoNode,
}

/// Write `spawned_by_*` on `node` when its `spawned_by_session` is empty.
/// First launch wins: an existing edge is never overwritten. The check runs
/// inside the locked single-row transaction, so a racing stamp cannot both
/// write.
pub fn stamp_node(
    graph: &Path,
    node: &str,
    session: &str,
    harness: Option<&str>,
    cwd: Option<&str>,
) -> Result<Stamp, String> {
    // Read before paying the locked write: the write transaction exports the
    // whole graph, and most stamps meet a settled edge or a missing node.
    if let Some(answer) = settled(graph, node)? {
        return Ok(answer);
    }
    let outcome = std::cell::RefCell::new(Stamp::NoNode);
    crate::backlog::mutate_single_row(graph, "launch_edge_stamp", |rows| {
        let Some(row) = rows
            .iter_mut()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(node))
        else {
            outcome.replace(Stamp::NoNode);
            return Ok(false);
        };
        if let Some(existing) = row
            .get("spawned_by_session")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            outcome.replace(Stamp::Kept(existing.to_string()));
            return Ok(false);
        }
        let obj = row.as_object_mut().ok_or("node row is not an object")?;
        let opt = |v: Option<&str>| v.map_or(Value::Null, |s| Value::String(s.to_string()));
        obj.insert(
            "spawned_by_session".into(),
            Value::String(session.to_string()),
        );
        obj.insert("spawned_by_harness".into(), opt(harness));
        obj.insert("spawned_by_cwd".into(), opt(cwd));
        outcome.replace(Stamp::Wrote);
        Ok(true)
    })?;
    Ok(outcome.into_inner())
}

/// The child's own name: a claude --bg job carries it in its job state, a
/// spawned worker in `FNO_AGENT_SELF`.
pub fn child_name_from_env() -> Option<String> {
    if let Some(dir) = std::env::var_os("CLAUDE_JOB_DIR").filter(|d| !d.is_empty()) {
        let state = PathBuf::from(dir).join("state.json");
        if let Some(name) = std::fs::read(&state)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_string))
            .filter(|n| !n.is_empty())
        {
            return Some(name);
        }
    }
    std::env::var("FNO_AGENT_SELF")
        .ok()
        .filter(|n| !n.is_empty())
}

/// The SessionStart leg: claim this child's record and stamp an explicit node launch.
/// Never fails the report; every miss is silent or one stderr line.
pub fn claim_and_stamp(root: &Path, graph: &Path, child: &Child) -> Option<Record> {
    // A worker's SessionStart reports twice; only the first claim stamps.
    if let Some(done) = claimed_edge(root, &child.session_id) {
        return Some(done);
    }
    let record = claim(root, child)?;
    if record.node_basis.as_deref() == Some("parent") {
        return Some(record);
    }
    if let Some(node) = record.launch.node.as_deref() {
        if crate::backlog::workflows::active_backend_name() == "graph" {
            match stamp_node(
                graph,
                node,
                &record.launcher_session,
                record.launcher_harness.as_deref(),
                record.launcher_cwd.as_deref(),
            ) {
                Ok(Stamp::NoNode) => {
                    eprintln!("launch record: node {node} is not in the graph; no edge written")
                }
                Ok(_) => {}
                Err(e) => eprintln!("launch record: edge on {node} not written: {e}"),
            }
        }
    }
    Some(record)
}

/// The host word a natively launched session reports as. `claude --bg` is the
/// thread lane (the daemon's own supervisor). Every other harness is
/// keeper-hosted (fno keeper via spawn, the background form), which is the
/// thread lane's own semantics: no pane until a portal opens one.
pub fn native_substrate_word(harness: &str) -> &'static str {
    if harness.as_harness() == Harness::Claude {
        "thread"
    } else {
        "pane"
    }
}

#[cfg(test)]
#[path = "launch_record_tests.rs"]
mod tests;
