//! The git-protection Bash guard. It refuses a push to a protected branch
//! and `--no-verify` with its core.hooksPath twin. Direct GraphQL PR reads
//! are a CI check (`scripts/ci/check-no-direct-graphql-pr-read.sh`), never
//! a hook refusal. It WARNS on a `gh pr create` whose branch names a node
//! and whose command
//! shows no composed closure line (the merge-time closure gate still reds
//! the PR), and on a push that repeats one inside the debounce window or
//! lands while a GitHub run is in flight (the 2026-11-07 guard-purge
//! ruling: process and pacing gates are not one of the four harms). The
//! raw `gh pr merge` gate was removed on 2026-11-10 (the guard-diet
//! ruling): merging is decided by `fno do pr merge` and the server
//! ruleset, never by this hook.
//!
//! A PreToolUse allow approves the whole Bash call, so anything this guard
//! authorizes (an approved `--no-verify`) must stand alone. Its state
//! lives under `${FNO_HOME:-~/.fno}`. Branch reads run in the folder the
//! push runs in: the payload names the tool call's work folder, a plain
//! leading `cd` or a literal `git -C` moves it, and an uncertain folder
//! keeps the work folder (the answer this guard gave before it read
//! payloads).

mod gh_gates;
mod git_gate;
mod script_gate;
mod segments;

use segments::Segment;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Child result of one probe: `(exit code, stderr, stdout)`, or the reason
/// the child could not answer (a timeout, a start failure).
pub(super) type Exec = Result<(i32, String, String), String>;

/// Every read the guard makes outside its own state files. The real side
/// runs git and this binary's own doors; tests answer from a fake.
pub(super) trait Probes {
    fn current_branch_in(&self, dir: &Path) -> Option<String>;
    fn branch_node_ids(&self, head_ref: &str) -> Vec<String>;
    fn in_flight(&self, branch: &str) -> Option<Value>;
    fn push_stamps_dir(&self) -> PathBuf;
    /// The zero-byte `index.lock` of this checkout's git dir when no live
    /// git process can own it, else None.
    fn stale_index_lock(&self) -> Option<PathBuf>;
    fn emit_push_bypass(&self, branch: &str);
}

pub(super) struct Ctx<'a> {
    /// `${FNO_HOME:-~/.fno}`: the root of the guard's state.
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub probes: &'a dyn Probes,
}

/// One guard verdict for a Bash call: refuse, warn-and-proceed, or allow.
#[derive(Debug)]
pub(super) enum Verdict {
    Allow,
    Warn(String),
    Block(String),
}

pub fn run(_args: &[String]) -> i32 {
    let raw = super::read_stdin();
    let payload: Value = serde_json::from_str(raw.trim()).unwrap_or(Value::Null);
    let cwd = payload_cwd(&payload);
    match judge(&payload, &cwd) {
        Verdict::Block(reason) => super::refusal::emit_one(super::refusal::Refusal::new(
            super::refusal::Guard::GitProtection,
            reason,
        )),
        Verdict::Warn(reason) => super::emit_warn(&reason),
        Verdict::Allow => super::emit_allow(),
    }
}

/// The directories a Bash command commits or pushes in, in order. A git
/// segment runs in its `-C` dir, else where the last top-level `cd` left the
/// shell, else `cwd`. `fno do pr push` is a push.
pub(crate) fn commit_push_dirs(command: &str, cwd: &Path) -> Vec<PathBuf> {
    let mut here = cwd.to_path_buf();
    let mut out = Vec::new();
    for seg in segments::top_level_segments(command) {
        let argv = segments::effective_argv(&seg);
        let base = argv
            .first()
            .map(|t| segments::base_lower(t))
            .unwrap_or_default();
        if base == "cd" {
            let target = argv.iter().skip(1).find(|a| !a.starts_with('-'));
            here = match target {
                Some(dir) => here.join(home_expanded(dir)),
                None => home_expanded("~"),
            };
        } else if let Some(dir) = commit_push_dir(&argv, &base, &here) {
            out.push(dir);
        }
    }
    out
}

fn commit_push_dir(argv: &[String], base: &str, here: &Path) -> Option<PathBuf> {
    if base == "fno" {
        let sub: Vec<&str> = argv.iter().skip(1).take(3).map(String::as_str).collect();
        return (sub == ["do", "pr", "push"]).then(|| here.to_path_buf());
    }
    if base != "git" {
        return None;
    }
    let sub = segments::strip_git_global_opts(argv);
    if !matches!(sub.get(1).map(String::as_str), Some("commit" | "push")) {
        return None;
    }
    // Only the global options before the subcommand: `git commit -C <rev>`
    // reuses a message and names no directory.
    let globals = argv.get(1..argv.len() + 1 - sub.len()).unwrap_or_default();
    let mut dir = here.to_path_buf();
    let mut tokens = globals.iter();
    while let Some(tok) = tokens.next() {
        if tok == "-C" {
            if let Some(next) = tokens.next() {
                dir = dir.join(home_expanded(next));
            }
        }
    }
    Some(dir)
}

fn home_expanded(dir: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    match dir.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            PathBuf::from(format!("{home}{rest}"))
        }
        _ => PathBuf::from(dir),
    }
}

/// The folder the tool call runs in: the payload names it, and a harness
/// that sends none leaves the process cwd.
fn payload_cwd(payload: &Value) -> PathBuf {
    payload
        .pointer("/cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// The folder a push in `command` runs in, when the command states it
/// plainly: one plain `cd <dir>` as the first segment, or one literal
/// `git -C <dir>` on the push. A variable, a substitution, a bare or
/// flagged `cd`, a second `cd`, a second `-C`, or pushes naming different
/// folders leave the folder uncertain, and None keeps the answer of today:
/// the probe reads `base`, the tool call's work folder. Uncertain too: a
/// subshell parenthesis anywhere, a separator that breaks the cd's reach
/// (a pipe, or an async `&`), a wrapper before git, a repo-moving env
/// assignment, any git global option besides `-C` and `-c`, a cd target
/// that is neither absolute nor `./`-prefixed, and any command in the
/// chain besides the leading cd and the git calls.
pub(super) fn push_probe_dir(command: &str, base: &Path) -> Option<PathBuf> {
    // A `(` opens a subshell: a cd inside one moves that shell, not the
    // shell the push runs in. A quoted or commented paren keeps the same
    // answer of today, so the raw check is safe.
    if command.contains('(') {
        return None;
    }
    let segs = segments::top_level_segments(command);
    // A substitution runs in a subshell the walk cannot see into, so any
    // command carrying one is uncertain throughout.
    let carries_substitution = segs
        .iter()
        .flatten()
        .any(|t| t.contains("SUBST") || t.contains('`') || t.contains("<(") || t.contains(">("));
    if carries_substitution {
        return None;
    }
    let mut cd_dir: Option<PathBuf> = None;
    let mut push_dirs: Vec<PathBuf> = Vec::new();
    for (at, seg) in segs.iter().enumerate() {
        let (argv, assignments) = segments::effective_argv_and_assignments(seg);
        // An assignment that points git at another repository moves the
        // push, and so does a wrapper the argv strip consumed: the folder
        // the push runs in is then unknowable.
        if assignments.iter().any(|a| moves_the_repo(a)) {
            return None;
        }
        let git_at = seg.len().saturating_sub(argv.len());
        if seg[..git_at].iter().any(|t| segments::is_a_wrapper(t)) {
            return None;
        }
        let cmd = argv
            .first()
            .map(|t| segments::base_lower(t))
            .unwrap_or_default();
        // Allowlist: the stated folder is honored only when every
        // top-level segment is the leading cd or a git call. Anything else
        // (an export, a source, an eval, a function) can move git or the
        // shell behind the walk's back.
        if cmd == "cd" {
            // One plain leading cd: `cd <dir> && git push`. Anything else
            // leaves the folder unknown.
            if at != 0 || cd_dir.is_some() || argv.len() != 2 {
                return None;
            }
            let Some(target) = argv.get(1) else {
                return None;
            };
            if target.contains(['$', '`', '*', '?']) {
                return None;
            }
            // A relative cd target follows CDPATH in bash: when the plain
            // path misses, the shell searches CDPATH and can land in
            // another tree. Only an absolute or ./-prefixed target names
            // the folder it resolves to.
            if !(target.starts_with('/') || target.starts_with("./")) {
                return None;
            }
            // A leading cd resolves its target against the work folder.
            cd_dir = Some(base.join(home_expanded(target)));
        } else if cmd == "git" {
            let sub = segments::strip_git_global_opts(&argv);
            if !matches!(sub.get(1).map(String::as_str), Some("push")) {
                // A git call that is not the push can move the branch
                // before the push runs (a checkout, a switch, a
                // symbolic-ref), so the folder the walk saw no longer
                // decides what the push sends.
                return None;
            }
            // Only the global options before the subcommand move the push;
            // `git push -C` is not a git option at all. Only `-C` moves the
            // repo, and `-c` only sets config; any other global can point
            // git at a repository the walk cannot see.
            let globals = argv.get(1..argv.len() + 1 - sub.len()).unwrap_or_default();
            let mut c_dirs: Vec<&str> = Vec::new();
            let mut tokens = globals.iter();
            while let Some(tok) = tokens.next() {
                match tok.as_str() {
                    "-C" => {
                        if let Some(next) = tokens.next() {
                            c_dirs.push(next.as_str());
                        }
                    }
                    "-c" => {
                        tokens.next();
                    }
                    _ => return None,
                }
            }
            let anchor = cd_dir.clone().unwrap_or_else(|| base.to_path_buf());
            let dir = match c_dirs.as_slice() {
                [] => anchor,
                [one] if Path::new(one).is_absolute() => PathBuf::from(one),
                [one] => anchor.join(home_expanded(one)),
                _ => return None,
            };
            push_dirs.push(dir);
        } else {
            return None;
        }
    }
    // The cd carries only along `&&` and `;`: a pipe or an async `&`
    // detaches the push from it, so the folder the cd named is not the
    // folder the push runs in.
    if cd_dir.is_some() && segments::cd_breaking_separator(command) {
        return None;
    }
    let Some(first) = push_dirs.first().cloned() else {
        return None;
    };
    if push_dirs.iter().all(|d| d == &first) {
        Some(first)
    } else {
        None
    }
}

/// True for an env assignment that points git at another repository: the
/// push then lands wherever that repository lives, a folder the command
/// never names as a cd.
fn moves_the_repo(assignment: &str) -> bool {
    let key = assignment
        .split('=')
        .next()
        .unwrap_or_default()
        .to_lowercase();
    matches!(key.as_str(), "git_dir" | "git_work_tree" | "git_common_dir")
}

/// The verdict for one payload with the real probes.
pub(super) fn judge(payload: &Value, cwd: &Path) -> Verdict {
    let probes = RealProbes {
        cwd: cwd.to_path_buf(),
    };
    let ctx = Ctx {
        home: fno_home(),
        cwd: cwd.to_path_buf(),
        probes: &probes,
    };
    judge_verdict(payload, &ctx)
}

fn fno_home() -> PathBuf {
    match std::env::var_os("FNO_HOME").filter(|v| !v.is_empty()) {
        Some(home) => PathBuf::from(home),
        None => std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".fno"))
            .unwrap_or_else(|| PathBuf::from(".fno")),
    }
}

/// The verdict for one payload: refuse, warn-and-proceed, or allow. A
/// block anywhere outranks a warning anywhere, which outranks an allow.
pub(super) fn judge_verdict(payload: &Value, ctx: &Ctx) -> Verdict {
    if payload.get("tool_name").and_then(Value::as_str) != Some("Bash") {
        return Verdict::Allow;
    }
    let Some(command) = payload
        .pointer("/tool_input/command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty())
    else {
        return Verdict::Allow;
    };
    // On an open quote command position is unknowable: every gate falls back
    // to a deny-leaning read of the whole string.
    let segments = segments::command_segments(command).ok();
    // Script doors: a shell runner on a script file or a heredoc stdin
    // hides the script's lines from command position, so the gates never
    // see a push inside. Read what the runner will execute and parse it as
    // more command segments; an unreadable script warns and proceeds.
    let mut script_refusal: Option<String> = None;
    let mut door_warnings: Vec<String> = Vec::new();
    let mut all_segs: Vec<Segment> = Vec::new();
    // The script each read segment came from; the typed segments come first.
    let mut script_origins: Vec<String> = Vec::new();
    if let Some(segs) = &segments {
        all_segs.extend(segs.iter().cloned());
        match script_gate::expand(command, segs, ctx) {
            Ok(extra) => {
                all_segs.extend(extra.segments);
                script_origins = extra.origins;
                door_warnings = extra.warnings;
            }
            Err(reason) => script_refusal = Some(reason.into()),
        }
    }
    if let Some(reason) = script_refusal {
        return Verdict::Block(reason);
    }

    // The closure line is enforced by the merge gate (check-pr-node-closure
    // reds the PR); the hook notice reminds before that cost, then proceeds.
    let seg_view: Option<&[Segment]> = match &segments {
        Some(_) => Some(&all_segs),
        None => None,
    };
    let mut notice: Option<String> = None;
    if let Some(reason) = gh_gates::closure_refusal(command, seg_view, ctx) {
        notice = Some(reason);
    }

    let git_segs = match &segments {
        Some(_) => git_segments_with_origin(&all_segs, &script_origins),
        None if git_gate::mentions_git(command) => vec![(command.to_string(), None)],
        None => Vec::new(),
    };
    let has_approval = git_gate::fresh_marker(&git_gate::approval_flag(&ctx.home));

    // A deny writes state, so evaluation stops at the first one. A deny
    // anywhere outranks an allow anywhere: one approval never carries a
    // sibling segment another gate refuses. A warning outranks nothing: a
    // gate's notice is remembered, and surfaces only when no gate refuses
    // (the closure notice keeps its head start over the debounce notice).
    let mut git_allows: Vec<(String, String)> = Vec::new();
    let probe_dir = push_probe_dir(command, &ctx.cwd);
    for (seg, origin) in &git_segs {
        match git_gate::evaluate(
            seg,
            has_approval,
            segments.is_some(),
            ctx,
            probe_dir.as_deref(),
        ) {
            Some(git_gate::Decision::Deny(r)) => return Verdict::Block(r + &origin_tail(*origin)),
            Some(git_gate::Decision::Warn(reason)) => {
                if notice.is_none() {
                    notice = Some(reason);
                }
            }
            Some(git_gate::Decision::Allow(reason)) => git_allows.push((seg.clone(), reason)),
            None => {}
        }
    }
    let git_allow = git_allows.first().cloned();

    // One authorization authorizes one action.
    if git_allows.len() > 1 {
        return Verdict::Block(git_gate::compound_deny_message(command));
    }
    match &segments {
        // Nothing can be counted on the fallback, so a single-use approval
        // authorizes nothing there.
        None if git_allow.is_some() => {
            return Verdict::Block(git_gate::compound_deny_message(command))
        }
        None => {}
        Some(_) => {
            let tokens: Vec<String> = all_segs.iter().flatten().cloned().collect();
            let carries_substitution = tokens
                .iter()
                .any(|t| ["`", "$(", "<(", ">("].iter().any(|f| t.contains(f)))
                || segments::writes_a_file(&tokens)
                || segments::has_unquoted_heredoc(command);
            let alone =
                all_segs.len() == 1 && !carries_substitution && !git_gate::shell_wrapped(command);
            if git_allow.is_some() && !alone {
                return Verdict::Block(git_gate::compound_deny_message(command));
            }
        }
    }

    if let Some((seg, _)) = git_allow {
        // The claim must win: two hooks can both see a fresh flag, and only
        // the one that removes it is authorized.
        if !git_gate::claim_marker(&git_gate::approval_flag(&ctx.home)) {
            return Verdict::Block(git_gate::no_verify_deny_message(&seg, &ctx.home));
        }
    }
    // The script door's unreadable-script warnings surface only when no
    // gate refuses: a warning never outranks a block.
    if !door_warnings.is_empty() {
        let door = door_warnings.join("; ");
        notice = Some(match notice {
            Some(existing) => format!("{existing}; {door}"),
            None => door,
        });
    }
    match notice {
        Some(reason) => Verdict::Warn(reason),
        None => Verdict::Allow,
    }
}

/// Each git segment with the script it was read from, so a refusal can name
/// the script that holds the line it quotes. `script_origins` covers the
/// read segments, which follow the typed ones in `segs`; a typed segment
/// has no origin.
fn git_segments_with_origin<'a>(
    segs: &[Segment],
    script_origins: &'a [String],
) -> Vec<(String, Option<&'a str>)> {
    let typed = segs.len().saturating_sub(script_origins.len());
    segs.iter()
        .enumerate()
        .flat_map(|(at, seg)| {
            let origin = at
                .checked_sub(typed)
                .and_then(|k| script_origins.get(k))
                .map(String::as_str);
            git_gate::find_git_segments(std::slice::from_ref(seg))
                .into_iter()
                .map(move |g| (g, origin))
        })
        .collect()
}

/// The refusal tail naming the script a refused line was read from.
fn origin_tail(origin: Option<&str>) -> String {
    origin.map(script_gate::origin_note).unwrap_or_default()
}

/// The block-only view the sibling gates' tests read: a refusal, or None to
/// allow. A warning is not a refusal, so it reads as None here; tests that
/// need the notice call [`judge_verdict`].
#[cfg(test)]
pub(super) fn judge_with(payload: &Value, ctx: &Ctx) -> Option<String> {
    match judge_verdict(payload, ctx) {
        Verdict::Block(reason) => Some(reason),
        _ => None,
    }
}

struct RealProbes {
    cwd: PathBuf,
}

impl RealProbes {
    fn git(&self, args: &[&str], dir: &Path, secs: u64) -> Option<String> {
        let out = crate::loopcheck::bounded_read_unadmitted(
            "git".as_ref(),
            args,
            dir,
            "git-protection",
            Duration::from_secs(secs),
        )
        .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn exe(&self, args: &[&str], timeout: Duration) -> Exec {
        let exe = crate::agent_binary::resolve();
        self.read_program(exe.as_os_str(), args, timeout)
    }

    fn read_program(&self, program: &std::ffi::OsStr, args: &[&str], timeout: Duration) -> Exec {
        crate::merge_gates::ScopedReads::for_checkout(&self.cwd)
            .program(program, args, &self.cwd, timeout)
            .map(|out| {
                (
                    out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&out.stderr_tail).into_owned(),
                    String::from_utf8_lossy(&out.stdout).into_owned(),
                )
            })
    }
}

impl Probes for RealProbes {
    fn current_branch_in(&self, dir: &Path) -> Option<String> {
        self.git(&["symbolic-ref", "--short", "HEAD"], dir, 1)
            .map(|out| out.trim().to_string())
            .filter(|b| !b.is_empty())
    }

    fn branch_node_ids(&self, head_ref: &str) -> Vec<String> {
        let payload = serde_json::json!({"head_ref": head_ref, "verify": true});
        let (code, stdout, stderr) = crate::org_board::pr_closure_produce::leg_branch_ids(&payload);
        let ids = (code == 0)
            .then(|| serde_json::from_str::<Value>(&stdout).ok())
            .flatten()
            .and_then(|v| v.get("ids").and_then(Value::as_array).cloned());
        match ids {
            Some(ids) => ids
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            None => {
                let cause = stderr.trim();
                let cause = if cause.is_empty() {
                    format!("exit {code}")
                } else {
                    cause.to_string()
                };
                eprintln!(
                    "[fno closure trailer] could not read branch node ids ({cause}); \
                     run fno update --rust"
                );
                Vec::new()
            }
        }
    }

    fn in_flight(&self, branch: &str) -> Option<Value> {
        let (_, _, stdout) = self
            .exe(
                &["do", "pr", "push", "--in-flight", branch],
                Duration::from_secs(15),
            )
            .ok()?;
        let line = stdout
            .lines()
            .rev()
            .find(|l| l.trim_start().starts_with('{'))?;
        serde_json::from_str::<Value>(line)
            .ok()
            .filter(Value::is_object)
    }

    fn push_stamps_dir(&self) -> PathBuf {
        crate::pr_push::default_stamps_dir()
    }

    fn stale_index_lock(&self) -> Option<PathBuf> {
        crate::runtime::index_lock::stale_lock(&self.cwd)
    }

    fn emit_push_bypass(&self, branch: &str) {
        let payload = serde_json::json!({ "branch": branch }).to_string();
        let _ = crate::loopcheck::bounded_read_unadmitted(
            "fno".as_ref(),
            &[
                "doctor",
                "event",
                "emit",
                "push_debounce_bypass",
                "--json",
                &payload,
            ],
            &self.cwd,
            "git-protection",
            Duration::from_secs(10),
        );
    }
}

#[cfg(test)]
#[path = "mod_fake_tests.rs"]
pub(super) mod fake;
