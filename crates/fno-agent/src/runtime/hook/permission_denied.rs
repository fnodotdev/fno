//! `fno-agent hook permission-denied`: record a refused review or merge call.
//!
//! Claude Code sends `PermissionDenied` when its automatic check refuses a
//! call. This entry acts only on a call that would have read or recorded a review,
//! or merged. It writes the `review_refused` row, then tells the node and the open
//! PR. It prints nothing and always exits 0: the refusal already happened.

use super::bg_process_guard::{shlex_tokens, strip_heredocs};
use super::test_run_guard::{basename, segments};
use crate::gate::merge_command::{is_pr_number, qualified_operand};
use crate::review_refusal::{pr_branch, standing, Refusal, Refused};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Deserialize)]
struct Payload {
    tool_name: String,
    tool_input: Input,
    cwd: PathBuf,
    session_id: String,
    #[serde(default)]
    reason: String,
}

#[derive(Deserialize)]
struct Input {
    #[serde(default)]
    command: String,
    #[serde(default)]
    skill: String,
    #[serde(default)]
    args: String,
}

#[derive(Deserialize)]
struct Pr {
    number: u64,
    state: String,
    head: Head,
}

#[derive(Deserialize)]
struct Head {
    r#ref: String,
    sha: String,
}

pub fn run(_args: &[String]) -> i32 {
    if let Ok(payload) = serde_json::from_str::<Payload>(super::read_stdin().trim()) {
        let input = &payload.tool_input;
        let call = match payload.tool_name.as_str() {
            _ if !is_refusal(&payload.reason) => None,
            "Bash" => merge_call(&input.command, &payload.cwd)
                .map(|(dir, target)| (Refused::Merge, dir, Some(target)))
                .or_else(|| {
                    refused_step(&input.command, &payload.cwd).map(|(what, dir)| (what, dir, None))
                }),
            "Skill" => reviewed_pr(&input.skill, &input.args)
                .map(|named| (Refused::Review, payload.cwd.clone(), named.map(Target::Pr))),
            _ => None,
        };
        if let Some((refused, dir, target)) = call {
            record(refused, &dir, target.as_ref(), &payload.session_id);
        }
    }
    0
}

/// The event also fires when the check gave no verdict. That refuses nothing.
pub(crate) fn is_refusal(reason: &str) -> bool {
    let reason = reason.trim_start();
    !(reason.starts_with("Auto mode could not evaluate this action")
        || reason.starts_with("Classifier unavailable"))
}

/// Words that can stand before the command itself.
const LEADS: [&str; 9] = ["bash", "sh", "env", "(", "{", "!", "if", "then", "do"];

/// The command of a segment with the leads and env assignments stripped: the
/// head word and the words after it. `None` when every word is a lead or an
/// assignment.
fn lead_split(segment: &[String]) -> Option<(&String, &[String])> {
    let lead = segment
        .iter()
        .position(|word| !(LEADS.contains(&basename(word)) || word.contains('=')));
    let (head, rest) = lead.and_then(|i| segment.get(i..)?.split_first())?;
    Some((head, rest))
}

/// What a review skill call reviews: `Some(None)` is the checkout itself and
/// `Some(Some(pr))` the PR it names, a number or a URL. `None` is no review:
/// another skill, or a mode of the review skill that gives no verdict on code.
pub(crate) fn reviewed_pr(skill: &str, args: &str) -> Option<Option<String>> {
    let call =
        crate::review_invocation::owner::parse_review_invocation(&format!("{skill} {args}"))?;
    if matches!(
        call.target.as_deref(),
        Some("research" | "prove-it" | "cleanup")
    ) {
        return None;
    }
    Some(call.target.filter(|_| call.pr_number.is_some()))
}

/// The review step `command` would run and its checkout, or `None` when the
/// command only names it: in a mail, a search or a `--help`. A command that
/// reads and records is a refused record.
pub(crate) fn refused_step(command: &str, cwd: &Path) -> Option<(Refused, PathBuf)> {
    let mut dir = cwd.to_path_buf();
    let mut read = None;
    for segment in segments(&shlex_tokens(&strip_heredocs(command))?) {
        if let [cd, to, ..] = segment.as_slice() {
            if cd == "cd" {
                dir = at(&dir, to);
                continue;
            }
        }
        let Some((head, rest)) = lead_split(&segment) else {
            continue;
        };
        let records = match basename(head) {
            "emit-attestation.sh" => !matches!(
                rest.first().map(String::as_str),
                Some("--help" | "-h" | "--refuse")
            ),
            // The other flags of the read print one fact and serve no diff.
            "fno" if rest.starts_with(&["do", "review", "read"].map(String::from)) => {
                if !rest.iter().any(|arg| arg.starts_with("--") || arg == "-h") {
                    read.get_or_insert_with(|| dir.clone());
                }
                false
            }
            "fno" => ["event", "emit", "review_attestation"]
                .iter()
                .all(|word| rest.iter().any(|arg| arg == word)),
            _ => false,
        };
        if records {
            let named = rest.iter().position(|arg| arg == "--repo-root");
            let named = named.and_then(|i| rest.get(i + 1));
            let dir = named.map_or(dir.clone(), |root| at(&dir, root));
            return Some((Refused::Record, dir));
        }
    }
    Some((Refused::Review, read?))
}

/// What a refused merge call names: a PR by number or URL, a branch, or the
/// checkout's own PR.
#[derive(Debug, PartialEq)]
pub(crate) enum Target {
    Pr(String),
    /// A branch to merge, with the repo `-R` named when it does: a branch
    /// of another repo must not hold this checkout's branch.
    Branch(Option<String>, String),
    Checkout,
}

/// The PR (or branch) a refused Bash command would merge, and the checkout
/// whose repo reads it: `merge_call` follows `cd`, as `refused_step` does.
/// `None` is no merge call.
pub(crate) fn merge_call(command: &str, cwd: &Path) -> Option<(PathBuf, Target)> {
    let mut dir = cwd.to_path_buf();
    for segment in segments(&shlex_tokens(&strip_heredocs(command))?) {
        if let [cd, to, ..] = segment.as_slice() {
            if cd == "cd" {
                dir = at(&dir, to);
                continue;
            }
        }
        let Some((head, rest)) = lead_split(&segment) else {
            continue;
        };
        let target = match basename(head) {
            "gh" => gh_merge_target(rest),
            "fno" => fno_merge_target(rest),
            _ => None,
        };
        if let Some(target) = target {
            return Some((dir, target));
        }
    }
    None
}

/// The PR the words after `gh` name for a merge, or `None` when `gh` starts
/// something else.
fn gh_merge_target(rest: &[String]) -> Option<Target> {
    match rest {
        [a, b, tail @ ..] if a == "pr" && b == "merge" => {
            if tail.iter().any(|w| is_help(w)) {
                return None;
            }
            // A bare --disable-auto only turns auto-merge off; it merges
            // nothing.
            if tail.iter().any(|w| w == "--disable-auto")
                && !tail
                    .iter()
                    .any(|w| matches!(w.as_str(), "--merge" | "--rebase" | "--squash"))
            {
                return None;
            }
            gh_pr_target(tail)
        }
        [a, ..] if a == "api" => gh_api_merge_target(rest),
        _ => None,
    }
}

/// The PR the words after `fno` name for a merge, or `None` when `fno`
/// starts something else.
fn fno_merge_target(rest: &[String]) -> Option<Target> {
    if rest.first().map(String::as_str) != Some("do")
        || rest.get(1).map(String::as_str) != Some("pr")
        || rest.get(2).map(String::as_str) != Some("merge")
    {
        return None;
    }
    let tail = rest.get(3..)?;
    if tail.iter().any(|w| is_help(w)) {
        return None;
    }
    let (repo, target) = named_target(tail, &FNO_MERGE_VALUE_FLAGS);
    let Some(target) = target else {
        return Some(Target::Checkout); // bare: the checkout's own PR
    };
    if let Some((slug, number)) = qualified_operand(&target) {
        return Some(Target::Pr(pr_url(&slug, &number))); // a URL or `owner/repo#N`
    }
    if let (Some(slug), Some(number)) = (repo.as_deref(), plain_number(&target)) {
        return Some(Target::Pr(pr_url(slug, number)));
    }
    if is_pr_number(&target) {
        return Some(Target::Pr(target)); // a number read in the checkout's repo
    }
    None // fno reads no branch: a non-PR operand cannot merge
}

/// `gh pr merge` flags whose next word is a value, never the PR or the repo.
const GH_MERGE_VALUE_FLAGS: [&str; 9] = [
    "-b",
    "--body",
    "-t",
    "--subject",
    "-F",
    "--body-file",
    "-A",
    "--author-email",
    "--match-head-commit",
];

/// The value flags of `fno do pr merge`, from its own parser
/// (`merge_command::run_flow`): each takes the next word unless spelled
/// `--flag=value`.
const FNO_MERGE_VALUE_FLAGS: [&str; 2] = ["--gh-read-secs", "--flow-ceiling-secs"];

/// The PR the tail of `gh pr merge` names. The first positional is the PR, a
/// number or a URL, or the branch to merge. `-R`/`--repo` names the repo in
/// all four spellings and turns a bare number into the PR's URL. A value
/// flag's word never reads as the PR.
fn gh_pr_target(tail: &[String]) -> Option<Target> {
    let (repo, target) = named_target(tail, &GH_MERGE_VALUE_FLAGS);
    let Some(target) = target else {
        // Bare, no -R: the checkout's own PR. With a repo and no PR, gh
        // itself refuses, so there is nothing to record.
        return repo.is_none().then_some(Target::Checkout);
    };
    if target.contains("://") {
        return Some(Target::Pr(target)); // a URL names its own repo
    }
    if let (Some(slug), Some(number)) = (repo.as_deref(), plain_number(&target)) {
        return Some(Target::Pr(pr_url(slug, number)));
    }
    if is_pr_number(&target) {
        return Some(Target::Pr(target)); // a number read in the checkout's repo
    }
    Some(Target::Branch(repo, target)) // `gh pr merge <branch>`, -R names its repo
}

/// The repo flag value and the first positional of a merge tail: `-R o/r`,
/// `--repo o/r`, `--repo=o/r` and `-R=o/r` all name the repo, and a value
/// flag's word is neither.
fn named_target(tail: &[String], value_flags: &[&str]) -> (Option<String>, Option<String>) {
    let (mut repo, mut target) = (None, None);
    let mut pending_repo = false;
    let mut skip = false;
    for word in tail {
        if pending_repo {
            pending_repo = false;
            repo.get_or_insert(word.clone());
            continue;
        }
        if skip {
            skip = false;
            continue;
        }
        // `-R o/r`, `-R=o/r`, `-Ro/r` and `--repo=o/r` all name the repo.
        let attached = word
            .strip_prefix("-R")
            .and_then(|rest| rest.strip_prefix('=').or(Some(rest)))
            .filter(|slug| !slug.is_empty());
        if let Some(slug) = attached.or_else(|| word.strip_prefix("--repo=")) {
            repo.get_or_insert(repo_slug(slug));
            continue;
        }
        match word.as_str() {
            "-R" | "--repo" => pending_repo = true,
            w if value_flags.contains(&w) => skip = true,
            w if w.starts_with('-') => {}
            _ if target.is_none() => target = Some(word.clone()),
            _ => {}
        }
    }
    (repo, target)
}

/// The repo a `-R` value names: `github.com/o/r` drops its host, gh's
/// default; another host keeps it.
fn repo_slug(value: &str) -> String {
    match value.split_once('/') {
        Some((host, rest)) if host.eq_ignore_ascii_case("github.com") && rest.contains('/') => {
            rest.to_string()
        }
        _ => value.to_string(),
    }
}

/// The qualified `host/owner/repo` the hold rows key on: a slug with a host
/// keeps it, a bare slug is github.com.
fn qualified_slug(slug: &str) -> String {
    match slug.split_once('/') {
        Some((_, rest)) if rest.contains('/') => slug.to_string(),
        _ => format!("github.com/{slug}"),
    }
}

/// Whether a word asks for help instead of running the step.
fn is_help(word: &str) -> bool {
    word == "--help" || word == "-h"
}

fn plain_number(t: &str) -> Option<&str> {
    is_pr_number(t).then_some(t)
}

/// The PR URL for a repo slug and a number, the shape `named_pr` reads. A
/// slug that carries a host keeps it; a bare slug is github.com, gh's
/// default.
fn pr_url(slug: &str, number: &str) -> String {
    match slug.split_once('/') {
        Some((_, rest)) if rest.contains('/') => format!("https://{slug}/pull/{number}"),
        _ => format!("https://github.com/{slug}/pull/{number}"),
    }
}

/// A `gh api` merge call merges only with an explicit PUT: the same path
/// with no method is a GET that asks whether the PR is already merged.
fn gh_api_merge_target(rest: &[String]) -> Option<Target> {
    if !is_put(rest) {
        return None;
    }
    rest.iter().find_map(|w| api_path_target(w))
}

fn is_put(rest: &[String]) -> bool {
    rest.windows(2).any(|w| {
        matches!(
            w,
            [flag, method]
                if (flag.as_str() == "-X" || flag.as_str() == "--method")
                    && method.eq_ignore_ascii_case("PUT")
        )
    }) || rest
        .iter()
        .any(|w| w.eq_ignore_ascii_case("-XPUT") || w.eq_ignore_ascii_case("--method=PUT"))
}

/// The PR a `gh api` word would merge: `repos/<owner>/<repo>/pulls/<n>/merge`,
/// before or after a URL host, with `{owner}/{repo}` literals naming the
/// checkout's repo. A word that parses as no merge path is `None`, so the
/// first merge path wins and a `-H` header never does.
fn api_path_target(path: &str) -> Option<Target> {
    let path = path.strip_prefix("repos/").unwrap_or(path);
    let path = path
        .split_once("/repos/")
        .map(|(_, rest)| rest)
        .unwrap_or(path);
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let [owner, repo, "pulls", n, "merge", ..] = parts.as_slice() else {
        return None;
    };
    let number = n.parse::<u64>().ok()?;
    if owner.starts_with('{') || repo.starts_with('{') {
        return Some(Target::Pr(number.to_string()));
    }
    Some(Target::Pr(pr_url(
        &format!("{owner}/{repo}"),
        &number.to_string(),
    )))
}

fn at(dir: &Path, path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => dir.join(path),
    }
}

fn output(dir: &Path, cmd: &[&str], secs: u64) -> Option<String> {
    let cmd: Vec<String> = cmd.iter().map(|s| s.to_string()).collect();
    let out = crate::org_board::budget::run_with_timeout(&cmd, dir, Duration::from_secs(secs));
    let text = String::from_utf8(out.ok()?).ok()?;
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The repo and open PR that a review call names by number or URL. A number
/// meant for another repo can hit an old PR here, and that one is not open.
fn named_pr(dir: &Path, target: &str) -> Option<(String, Pr)> {
    let repo = crate::merge_grant::qualified_repo_from_pr_url(target)
        .or_else(|| crate::finalize::repo_identity_from_git_remote(dir))?;
    let number = target.trim_end_matches('/').rsplit('/').next()?;
    let (_, slug) = repo.split_once('/')?;
    let path = format!("repos/{slug}/pulls/{number}");
    let pr: Pr = serde_json::from_str(&output(dir, &["gh", "api", &path], 15)?).ok()?;
    (pr.state == "open").then_some((repo, pr))
}

fn record(refused: Refused, dir: &Path, target: Option<&Target>, session: &str) {
    let what = refused.name();
    let (repo, branch, head, mut pr) = match target {
        Some(Target::Pr(t)) => {
            let Some((repo, pr)) = named_pr(dir, t) else {
                refused_unread(what, t);
                return;
            };
            (repo, pr.head.r#ref.clone(), pr.head.sha.clone(), Some(pr))
        }
        Some(Target::Branch(slug, b)) => {
            let repo = match slug {
                Some(slug) => qualified_slug(&slug),
                None => {
                    let Some(repo) = crate::finalize::repo_identity_from_git_remote(dir) else {
                        return;
                    };
                    repo
                }
            };
            let head = output(dir, &["git", "rev-parse", "HEAD"], 5).unwrap_or_default();
            (repo, b.clone(), head, None)
        }
        _ => {
            let Some((repo, branch, head)) = checkout_identity(dir) else {
                return;
            };
            (repo, branch, head, None)
        }
    };
    let journal = crate::loopcheck::default_global_events_path();
    let told = standing(&journal, dir, &repo, &branch, None)
        .is_ok_and(|r| r.iter().any(|r| r.refused == refused));
    let node = crate::eval::correction_fold::node_from_branch(&branch);
    let refusal = Refusal {
        session: session.to_string(),
        refused,
        at_ms: chrono::Utc::now().timestamp_millis(),
    };
    let row = serde_json::json!({
        "repo": repo, "branch": branch, "session_id": session,
        "node": node.as_deref().unwrap_or(""),
        "head_sha": head, "refused": refused.key(),
    });
    for path in [journal, crate::paths::events_path(dir)] {
        if let Err(e) = crate::events::EventEmitter::new(path, "hook").emit("review_refused", &row)
        {
            eprintln!("permission-denied: the refusal row did not land: {e}");
        }
    }
    if told {
        return;
    }
    if let Some(node) = node {
        let text = match &refused {
            // Public text for a merge names the hold and nothing else.
            Refused::Merge => format!(
                "A permission check refused this session's merge call on {branch}. The merge stays held until the user answers."
            ),
            other => {
                let what = other.name();
                format!(
                    "A permission check refused this session's {what} on {branch}. No other session may record a review there until the user allows it."
                )
            }
        };
        crate::backlog::note_public::run(&[node, text, "--quiet".into()]);
    }
    let Some((_, slug)) = repo.split_once('/') else {
        return;
    };
    if pr.is_none() {
        pr = branch_open_pr(dir, &repo, &branch);
    }
    if let Some(pr) = pr {
        let path = format!("repos/{slug}/issues/{}/comments", pr.number);
        let body = format!("body={}", refusal.pr_line(&repo, &branch));
        output(dir, &["gh", "api", &path, "-X", "POST", "-f", &body], 15);
    }
}
/// The message for a PR GitHub will not name: the hold depends on reading it.
fn refused_unread(what: &str, target: &str) {
    eprintln!(
        "permission-denied: no open PR {target} could be read, so its refused {what} is not recorded"
    );
}

/// The checkout's branch, repo identity and HEAD: what a bare merge call binds to.
pub(crate) fn checkout_identity(dir: &Path) -> Option<(String, String, String)> {
    let git = |args: &[&str]| output(dir, &[&["git"][..], args].concat(), 5);
    let head = git(&["rev-parse", "HEAD"]).unwrap_or_default();
    let base = || {
        let head = git(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]);
        Ok::<_, std::convert::Infallible>(head.unwrap_or_else(|| "origin/main".into()))
    };
    let branch = pr_branch(git, base).ok().flatten()?;
    let repo = crate::finalize::repo_identity_from_git_remote(dir)?;
    Some((repo, branch, head))
}

/// The checkout branch's open PR, by the head-branch lookup.
fn branch_open_pr(dir: &Path, repo: &str, branch: &str) -> Option<Pr> {
    let (_, slug) = repo.split_once('/')?;
    let owner = slug.split_once('/')?.0;
    let open = format!("repos/{slug}/pulls?state=open&head={owner}:{branch}");
    output(dir, &["gh", "api", &open], 15)
        .and_then(|text| serde_json::from_str::<Vec<Pr>>(&text).ok())
        .and_then(|prs| prs.into_iter().next())
}
