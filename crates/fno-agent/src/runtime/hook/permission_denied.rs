//! `fno-agent hook permission-denied`: record a refused review or merge call.
//!
//! Claude Code sends `PermissionDenied` when its automatic check refuses a
//! call. This entry acts only on a call that would have read or recorded a review,
//! or merged. It writes the `review_refused` row, then tells the node and the open
//! PR. It prints nothing and always exits 0: the refusal already happened.

use super::bg_process_guard::{shlex_tokens, strip_heredocs};
use super::test_run_guard::{basename, segments};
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
            "Bash" => merge_call(&input.command)
                .map(|target| (Refused::Merge, payload.cwd.clone(), target))
                .or_else(|| {
                    refused_step(&input.command, &payload.cwd).map(|(what, dir)| (what, dir, None))
                }),
            "Skill" => reviewed_pr(&input.skill, &input.args)
                .map(|pr| (Refused::Review, payload.cwd.clone(), pr)),
            _ => None,
        };
        if let Some((refused, dir, pr)) = call {
            record(refused, &dir, pr.as_deref(), &payload.session_id);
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
        let Some((head, rest)) = lead_split(segment) else {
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

/// The PR a refused Bash command would merge, when the command is a merge
/// call. `Some(None)` is a bare `gh pr merge` or `fno do pr merge`, which
/// merges the checkout's own PR. `Some(Some(target))` names the PR: a
/// number, a URL, or a synthesized URL for a `gh api` merge call whose path
/// names a repository. `None` is no merge call.
pub(crate) fn merge_call(command: &str) -> Option<Option<String>> {
    for segment in segments(&shlex_tokens(&strip_heredocs(command))?) {
        let Some((head, rest)) = lead_split(segment) else {
            continue;
        };
        let target = match basename(head) {
            "gh" => gh_merge_target(rest),
            "fno" => fno_merge_target(rest),
            _ => None,
        };
        if let Some(target) = target {
            return Some(target);
        }
    }
    None
}

/// The PR the words after `gh` name for a merge, or `None` when `gh` starts
/// something else.
fn gh_merge_target(rest: &[String]) -> Option<Option<String>> {
    match rest.first()?.as_str() {
        "pr" => {
            if rest.get(1).map(String::as_str) != Some("merge") {
                return None;
            }
            let tail = &rest[2..];
            (!tail.iter().any(|w| is_help(w))).then(|| positional_target(tail))
        }
        "api" => rest[1..]
            .iter()
            .find(|w| !w.starts_with('-') && w.contains('/'))
            .and_then(|path| api_merge_target(path)),
        _ => None,
    }
}

/// The PR the words after `fno` name for a merge, or `None` when `fno`
/// starts something else.
fn fno_merge_target(rest: &[String]) -> Option<Option<String>> {
    if rest.first().map(String::as_str) != Some("do")
        || rest.get(1).map(String::as_str) != Some("pr")
        || rest.get(2).map(String::as_str) != Some("merge")
    {
        return None;
    }
    let tail = rest.get(3..)?;
    (!tail.iter().any(|w| is_help(w))).then(|| positional_target(tail))
}

/// Whether a word asks for help instead of running the step.
fn is_help(word: &str) -> bool {
    word == "--help" || word == "-h"
}

/// The first word of the merge call that names the PR: not a flag and not
/// the value of the `-R`/`--repo` flag.
fn positional_target(rest: &[String]) -> Option<String> {
    let mut skip = false;
    for word in rest {
        if skip {
            skip = false;
            continue;
        }
        match word.as_str() {
            "-R" | "--repo" => skip = true,
            w if w.starts_with('-') => {}
            _ => return Some(word.clone()),
        }
    }
    None
}

/// The PR a `gh api` merge call would merge: `repos/<owner>/<repo>/pulls/<n>/merge`,
/// before or after a URL host, with `{owner}/{repo}` literals naming the
/// checkout's repo.
fn api_merge_target(path: &str) -> Option<Option<String>> {
    let path = path.strip_prefix("repos/").unwrap_or(path);
    let path = path
        .split_once("/repos/")
        .map(|(_, rest)| rest)
        .unwrap_or(path);
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if parts.len() < 5 || parts[2] != "pulls" || parts[4] != "merge" {
        return None;
    }
    let number = parts[3].parse::<u64>().ok()?;
    let (owner, repo) = (parts[0], parts[1]);
    if owner.starts_with('{') || repo.starts_with('{') {
        return Some(Some(number.to_string()));
    }
    Some(Some(format!(
        "https://github.com/{owner}/{repo}/pull/{number}"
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

fn record(refused: Refused, dir: &Path, target: Option<&str>, session: &str) {
    let git = |args: &[&str]| output(dir, &[&["git"][..], args].concat(), 5);
    let (repo, branch, head, mut pr) = if let Some(target) = target {
        // A wrong branch would hold somebody else's merge, so no guess here.
        let Some((repo, pr)) = named_pr(dir, target) else {
            eprintln!("permission-denied: no open PR {target} could be read, so its refused review is not recorded");
            return;
        };
        (repo, pr.head.r#ref.clone(), pr.head.sha.clone(), Some(pr))
    } else {
        let base = || {
            let head = git(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]);
            Ok::<_, std::convert::Infallible>(head.unwrap_or_else(|| "origin/main".into()))
        };
        let branch = pr_branch(git, base).ok().flatten();
        let repo = crate::finalize::repo_identity_from_git_remote(dir);
        let (Some(branch), Some(repo)) = (branch, repo) else {
            return;
        };
        let head = git(&["rev-parse", "HEAD"]).unwrap_or_default();
        (repo, branch, head, None)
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
    let Some((slug, owner)) = repo
        .split_once('/')
        .and_then(|(_, slug)| Some((slug, slug.split_once('/')?.0)))
    else {
        return;
    };
    if pr.is_none() {
        let open = format!("repos/{slug}/pulls?state=open&head={owner}:{branch}");
        pr = output(dir, &["gh", "api", &open], 15)
            .and_then(|text| serde_json::from_str::<Vec<Pr>>(&text).ok())
            .and_then(|prs| prs.into_iter().next());
    }
    if let Some(pr) = pr {
        let path = format!("repos/{slug}/issues/{}/comments", pr.number);
        let body = format!("body={}", refusal.pr_line(&repo, &branch));
        output(dir, &["gh", "api", &path, "-X", "POST", "-f", &body], 15);
    }
}
