//! `fno-agent hook permission-denied`: record a refused review.
//!
//! Claude Code sends `PermissionDenied` when its automatic check refuses a
//! call. This entry acts only on a call that would have read or recorded a review.
//! It writes the `review_refused` row, then tells the node and the open PR.
//! It prints nothing and always exits 0: the refusal already happened.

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
            "Bash" => {
                refused_step(&input.command, &payload.cwd).map(|(what, dir)| (what, dir, None))
            }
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
        let lead = segment
            .iter()
            .position(|word| !(LEADS.contains(&basename(word)) || word.contains('=')));
        let Some((head, rest)) = lead.and_then(|i| segment.get(i..)?.split_first()) else {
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
        let what = refused.name();
        let text = format!(
            "A permission check refused this session's {what} on {branch}. No other session may record a review there until the user allows it."
        );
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
