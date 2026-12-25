//! `fno do review read --resolve [args]`: the mechanical questions a review
//! asks before it starts. What runs, on which range, how many rounds are
//! left, and which reference to open.
//!
//! It records no receipt and takes no hold, so its answer never stands in for
//! a review. A fact it cannot read is an error, never an empty diff.

use super::review_read::{self, ScopeError};
use crate::review_invocation::{canonical_flag, parse_review_invocation, VERIFY_FIXES};
use serde::Deserialize;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

const FRESH: &str = "--fresh";
const VALID_MODES: &str = "valid modes: prove-it, cleanup, peer, research, declare (bare = the fno review lane; or lead with a level: low medium high xhigh max)";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Lane,
    ProveIt,
    Cleanup,
    Peer,
    Research,
    Declare,
}

impl Mode {
    fn named(word: &str) -> Option<Mode> {
        Some(match word {
            "prove-it" => Mode::ProveIt,
            "cleanup" => Mode::Cleanup,
            "peer" => Mode::Peer,
            "research" => Mode::Research,
            "declare" => Mode::Declare,
            _ => return None,
        })
    }

    /// The line the skill announces, and the step that follows it. The lane
    /// answers both from the facts.
    fn fixed(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Mode::Lane => return None,
            Mode::ProveIt => (
                "running prove-it (runtime evidence)",
                "open references/prove-it.md",
            ),
            Mode::Cleanup => (
                "running cleanup (apply-or-skip)",
                "open references/cleanup.md",
            ),
            Mode::Peer => (
                "running peer review (cross-model)",
                "open references/peer.md",
            ),
            Mode::Research => (
                "running research-verify (advisory)",
                "open references/research-verify.md",
            ),
            Mode::Declare => (
                "emitting self-cert attestation (declare)",
                "run `bash skills/review/scripts/emit-attestation.sh declare`",
            ),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Target {
    Here,
    Pr(i64),
    Branch(String),
    Path(String),
}

#[derive(Debug, PartialEq)]
struct Request {
    mode: Mode,
    /// A level the caller typed. None is sized from the diff.
    level: Option<String>,
    flags: Vec<String>,
    target: Target,
}

/// Why no answer is printed: the request is refused, or a fact is unknown.
#[derive(Debug, PartialEq)]
enum Stop {
    Refused(String),
    Unknown(String),
}

impl From<ScopeError> for Stop {
    fn from(error: ScopeError) -> Stop {
        Stop::Unknown(error.to_string())
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Budget {
    rounds_used: i64,
    max_rounds: i64,
    /// Why no new round can start, or empty when one can.
    refusal: String,
}

#[derive(Debug, Clone)]
struct Facts {
    checkout: PathBuf,
    branch: String,
    base_branch: String,
    base: String,
    head: String,
    /// The files of this round, and those of the whole branch.
    round_files: usize,
    all_files: usize,
    uncommitted: bool,
    sized_level: Option<String>,
    budget: Option<Budget>,
}

#[derive(Deserialize)]
struct LevelAnswer {
    level: String,
}

#[derive(Deserialize)]
struct Checkout {
    worktree: PathBuf,
}

/// The router's rule: flags leave first, then the first word is a mode, a
/// level or a target.
fn parse(args: &[String], is_ref: impl Fn(&str) -> bool) -> Result<Request, Stop> {
    let refused = |text: String| Err(Stop::Refused(text));
    let (flags, words): (Vec<&String>, Vec<&String>) = args
        .iter()
        .partition(|a| a.starts_with("--") || canonical_flag(a).is_some());
    let first = words.first().map(|w| w.as_str()).unwrap_or_default();
    if first == "sigma" {
        return refused("refused: sigma is retired; the default review lane replaced it - run /fno:review [level] [<target>] (or /fno:review peer for a cross-model read)".into());
    }
    let mode = Mode::named(first).unwrap_or(Mode::Lane);
    let words = if mode == Mode::Lane {
        words.as_slice()
    } else {
        words.get(1..).unwrap_or_default()
    };
    // The parser reads a level only as the first word, so the flags go last.
    let line = shlex::try_join(words.iter().chain(&flags).map(|a| a.as_str())).unwrap_or_default();
    let Some(parsed) = parse_review_invocation(&format!("/review {line}")) else {
        return refused("refused: the arguments cannot be read".into());
    };
    if parsed.level == "ultra" {
        return refused(
            "refused: ultra is billed separately and no fno surface issues it; use max".into(),
        );
    }
    if mode != Mode::Lane {
        if parsed.flags.iter().any(|f| f == FRESH) {
            return refused("refused: --fresh modifies only the default review lane".into());
        }
    } else if let Some(odd) = parsed.flags.iter().find(|f| canonical_flag(f).is_none()) {
        return refused(format!("refused: '{odd}' is no flag of the review lane"));
    }
    let target = match (parsed.pr_number, parsed.target) {
        // Peer, research and declare get no facts, so no target either.
        _ if matches!(mode, Mode::Peer | Mode::Research | Mode::Declare) => Target::Here,
        (Some(pr), _) => Target::Pr(pr),
        (None, None) => Target::Here,
        (None, Some(word)) if is_ref(&word) => Target::Branch(word),
        (None, Some(word)) if word.contains(['/', '.']) => Target::Path(word),
        (None, Some(word)) => {
            let bare = word.trim_start_matches(|c: char| !c.is_alphanumeric());
            return refused(if bare != word && canonical_flag(bare).is_some() {
                format!("refused: '{word}' looks like a misspelled flag; accepted spellings are --comment, bare comment, or em-dash \u{2014}comment (same three for fix)")
            } else {
                format!("unknown review mode: '{word}'\n{VALID_MODES}")
            });
        }
    };
    let level = (parsed.level_source == "explicit").then_some(parsed.level);
    Ok(Request {
        mode,
        level,
        flags: parsed.flags,
        target,
    })
}

/// The line the skill announces for the lane, and the level behind it.
fn lane_lines(request: &Request, facts: &Facts, fresh: bool) -> [String; 2] {
    let how = match &request.level {
        Some(level) => format!("level {level}"),
        None => "default, level from diff".to_string(),
    };
    let fresh = if fresh { ", fresh" } else { "" };
    let level = match (&request.level, &facts.sized_level) {
        (Some(level), _) => format!("level: {level} (typed)"),
        (None, Some(level)) => format!("level: {level} (sized from the diff)"),
        (None, None) => "level: unknown, so size it by hand".to_string(),
    };
    [format!("running fno review lane ({how}{fresh})"), level]
}

/// The one step that follows from the facts.
fn next_step(request: &Request, facts: &Facts, empty: bool, fresh: bool) -> String {
    if let Some((_, next)) = request.mode.fixed() {
        return next.to_string();
    }
    if empty {
        return "stop, there is nothing to review".to_string();
    }
    let verifies = request
        .flags
        .iter()
        .any(|f| f.strip_prefix("--") == Some(VERIFY_FIXES));
    match &facts.budget {
        Some(budget) if !budget.refusal.is_empty() && !verifies => {
            format!("stop. {}", budget.refusal)
        }
        _ if fresh => "open references/fresh.md".to_string(),
        _ => "open references/single-lane.md".to_string(),
    }
}

/// The answer, one fact on a line.
fn report(request: &Request, facts: &Facts) -> String {
    let fresh = request.flags.iter().any(|f| f == FRESH);
    let mut lines: Vec<String> = Vec::new();
    match request.mode.fixed() {
        Some((announce, _)) => lines.push(announce.to_string()),
        None => lines.extend(lane_lines(request, facts, fresh)),
    }
    if !request.flags.is_empty() {
        lines.push(format!("flags: {}", request.flags.join(" ")));
    }
    lines.push(match &request.target {
        Target::Here => "target: this checkout".into(),
        Target::Pr(pr) => format!("target: PR {pr}"),
        Target::Branch(branch) => format!("target: branch {branch}"),
        Target::Path(path) => format!("target: path {path}"),
    });
    lines.push(format!("checkout: {}", facts.checkout.display()));
    lines.push(format!("branch: {}", facts.branch));
    lines.push(format!(
        "range: {}..{} (measured from {})",
        facts.base, facts.head, facts.base_branch
    ));
    let empty = facts.all_files == 0 && !facts.uncommitted;
    lines.push(if empty {
        "diff: empty".into()
    } else {
        let tail = if facts.uncommitted {
            ", and uncommitted changes"
        } else {
            ""
        };
        format!("diff: {} files{tail}", facts.round_files)
    });
    lines.push(match &facts.budget {
        Some(b) => format!(
            "rounds: {} of {} used, {} left",
            b.rounds_used,
            b.max_rounds,
            (b.max_rounds - b.rounds_used).max(0)
        ),
        None => "rounds: unknown, so read them with `fno do pr status <n>`".into(),
    });
    let next = next_step(request, facts, empty, fresh);
    lines.push(format!("next: {next}"));
    lines.push(String::new());
    lines.join("\n")
}

/// One call to the paired fno-agent, with its JSON answer.
fn ask<T: serde::de::DeserializeOwned>(args: &[&str], payload: &serde_json::Value) -> Option<T> {
    let mut command = Command::new(crate::digest_overlay::fno_agent_bin());
    command.args(args);
    let stdin = Some(payload.to_string().into_bytes());
    let out =
        crate::config_doctor::bounded_output(&mut command, stdin, Duration::from_secs(120)).ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

fn count(names: Option<Vec<u8>>, what: &'static str) -> Result<usize, ScopeError> {
    let names = names.ok_or(ScopeError::Git(what))?;
    Ok(names
        .split(|b| *b == 0)
        .filter(|name| !name.is_empty())
        .count())
}

/// Read the facts from the checkout that holds the target.
fn gather(request: &Request) -> Result<Facts, Stop> {
    let here = || std::env::current_dir().map_err(|_| Stop::from(ScopeError::Git("this folder")));
    let wanted = match &request.target {
        Target::Pr(pr) => Some(serde_json::json!({"cwd": here()?, "pr": pr})),
        Target::Branch(branch) => Some(serde_json::json!({"cwd": here()?, "branch": branch})),
        Target::Here | Target::Path(_) => None,
    };
    if let Some(wanted) = wanted {
        let found: Checkout = ask(&["pr-worktree"], &wanted).ok_or_else(|| {
            Stop::Unknown("no local checkout holds the target, so its files cannot be read".into())
        })?;
        std::env::set_current_dir(&found.worktree)
            .map_err(|_| Stop::from(ScopeError::Git("the target's checkout")))?;
    }
    let scope = review_read::scope()?;
    let path = match &request.target {
        Target::Path(path) => path.as_str(),
        _ => ".",
    };
    let root = review_read::git_text(&["rev-parse", "--show-toplevel"])
        .ok_or(ScopeError::Git("the checkout root"))?;
    if path == "." {
        std::env::set_current_dir(&root).map_err(|_| ScopeError::Git("the checkout root"))?;
    }
    let changed = |range: &str| {
        let names = review_read::git_bytes(&["diff", "--name-only", "-z", range, "--", path]);
        count(names, "the changed files")
    };
    let round_files = changed(&format!("{}..{}", scope.base, scope.head))?;
    let all_files = changed(&format!("{}...{}", scope.base_branch, scope.head))?;
    let uncommitted = count(
        review_read::git_bytes(&["diff", "--name-only", "-z", "HEAD", "--", path]),
        "the working tree",
    )? > 0;
    let checkout = here()?;
    // Git answers a mistyped path with no files, just like an unchanged one.
    if all_files == 0 && !uncommitted && !checkout.join(path).exists() {
        return Err(Stop::Unknown(format!("no file or folder is at '{path}'")));
    }
    let sized: Option<LevelAnswer> = (request.mode == Mode::Lane && request.level.is_none())
        .then(|| ask(&["review-level"], &serde_json::json!({})))
        .flatten();
    let budget = ask(
        &["claim", "review-hold"],
        &serde_json::json!({
            "action": "budget", "cwd": checkout, "branch": scope.branch,
            "head": scope.head, "flags": request.flags,
        }),
    );
    Ok(Facts {
        checkout,
        branch: scope.branch,
        base_branch: scope.base_branch,
        base: scope.base,
        head: scope.head,
        round_files,
        all_files,
        uncommitted,
        sized_level: sized.map(|s| s.level),
        budget,
    })
}

fn answer(
    args: &[String],
    is_ref: impl Fn(&str) -> bool,
    gather: impl FnOnce(&Request) -> Result<Facts, Stop>,
) -> Result<String, Stop> {
    let request = parse(args, is_ref)?;
    if let (Mode::Peer | Mode::Research | Mode::Declare, Some((announce, next))) =
        (request.mode, request.mode.fixed())
    {
        // These read their own words, so no range here is known to be theirs.
        return Ok(format!("{announce}\nnext: {next}\n"));
    }
    let facts = gather(&request)?;
    Ok(report(&request, &facts))
}

pub(super) fn run(args: &[std::ffi::OsString]) -> i32 {
    let args: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let is_ref = |word: &str| {
        !word.starts_with('-')
            && review_read::git_text(&["rev-parse", "--verify", "--quiet", word]).is_some()
    };
    match answer(&args, is_ref, gather) {
        Ok(text) => {
            print!("{text}");
            0
        }
        Err(Stop::Refused(text)) => {
            println!("{text}");
            2
        }
        Err(Stop::Unknown(why)) => {
            eprintln!("error: {why}. This is no empty diff.");
            3
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(used: i64, refusal: &str) -> Facts {
        Facts {
            checkout: "/work".into(),
            branch: "feature/x".into(),
            base_branch: "origin/main".into(),
            base: "aaa".into(),
            head: "bbb".into(),
            round_files: 4,
            all_files: 6,
            uncommitted: false,
            sized_level: Some("high".into()),
            budget: Some(Budget {
                rounds_used: used,
                max_rounds: 2,
                refusal: refusal.into(),
            }),
        }
    }

    /// Each row is one question the skill used to answer with prose.
    #[test]
    fn each_request_gets_its_next_step_a_refusal_or_an_unknown() {
        const SPENT: &str = "review refused: the configured round cap is spent";
        let empty = Facts {
            round_files: 0,
            all_files: 0,
            ..facts(0, "")
        };
        let dirty = Facts {
            uncommitted: true,
            ..empty.clone()
        };
        type Held = Result<Facts, Stop>;
        type Wanted = Result<Vec<&'static str>, Stop>;
        let ok = |f: &Facts| -> Held { Ok(f.clone()) };
        let refused = |text: &str| -> Wanted { Err(Stop::Refused(text.into())) };
        let no_base: Held = Err(ScopeError::Git("the merge base").into());
        let unknown: Wanted = Err(Stop::Unknown(
            "git gave no answer for the merge base".into(),
        ));
        let rows: Vec<(&str, Held, Wanted)> = vec![
            (
                "",
                ok(&facts(0, "")),
                Ok(vec![
                    "running fno review lane (default, level from diff)\nlevel: high (sized from the diff)\ntarget: this checkout",
                    "range: aaa..bbb (measured from origin/main)\ndiff: 4 files\nrounds: 0 of 2 used, 2 left",
                    "next: open references/single-lane.md",
                ]),
            ),
            (
                "--comment medium 1727",
                ok(&facts(1, "")),
                Ok(vec!["(level medium)\nlevel: medium (typed)\nflags: --comment\ntarget: PR 1727", "1 left"]),
            ),
            ("high --fresh", ok(&facts(0, "")), Ok(vec!["(level high, fresh)", "next: open references/fresh.md"])),
            ("", ok(&empty), Ok(vec!["diff: empty", "next: stop, there is nothing to review"])),
            ("", ok(&dirty), Ok(vec!["and uncommitted changes", "next: open"])),
            ("", ok(&facts(2, SPENT)), Ok(vec!["2 of 2 used, 0 left", "next: stop. review refused"])),
            ("--verify-fixes", ok(&facts(2, "")), Ok(vec!["0 left", "next: open references/single-lane.md"])),
            ("prove-it feature/x", ok(&facts(2, SPENT)), Ok(vec!["running prove-it", "target: branch feature/x", "next: open references/prove-it.md"])),
            ("peer 1727", Err(Stop::Unknown("no facts are read".into())), Ok(vec!["running peer review (cross-model)\nnext: open references/peer.md"])),
            ("docs/a.md", ok(&facts(0, "")), Ok(vec!["target: path docs/a.md"])),
            ("", no_base, unknown),
            ("ultra 5", ok(&empty), refused("refused: ultra is billed")),
            ("sigma", ok(&empty), refused("refused: sigma is retired")),
            ("banana", ok(&empty), refused("unknown review mode: 'banana'")),
            ("cleanup --fresh", ok(&empty), refused("refused: --fresh modifies")),
            ("\u{2013}comment", ok(&empty), refused("refused: '\u{2013}comment' looks like")),
        ];
        for (line, held, want) in rows {
            let args: Vec<String> = line.split_whitespace().map(str::to_string).collect();
            let got = answer(&args, |word| word == "feature/x", |_| held);
            match (got, want) {
                (Ok(text), Ok(parts)) => {
                    for part in parts {
                        assert!(text.contains(part), "{line:?}: {part:?} in {text}");
                    }
                }
                (Err(Stop::Refused(text)), Err(Stop::Refused(start)))
                | (Err(Stop::Unknown(text)), Err(Stop::Unknown(start))) => {
                    assert!(text.starts_with(&start), "{line:?}: {text}");
                }
                (got, want) => panic!("{line:?}: got {got:?}, wanted {want:?}"),
            }
        }
    }
}
