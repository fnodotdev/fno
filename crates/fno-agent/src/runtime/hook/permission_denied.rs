//! `fno-agent hook permission-denied`: record a refused review record.
//!
//! Claude Code sends `PermissionDenied` when its automatic check refuses a
//! call. This entry acts only on a call that would have recorded a review.
//! It writes the `review_refused` row, then tells the node and the open PR.
//! It prints nothing and always exits 0: the refusal already happened.

use super::bg_process_guard::{shlex_tokens, strip_heredocs};
use super::test_run_guard::{basename, segments};
use crate::review_refusal::{pr_branch, standing, Refusal};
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
}

#[derive(Deserialize)]
struct OpenPr {
    number: u64,
}

pub fn run(_args: &[String]) -> i32 {
    if let Ok(payload) = serde_json::from_str::<Payload>(super::read_stdin().trim()) {
        if payload.tool_name == "Bash" && is_refusal(&payload.reason) {
            if let Some(dir) = record_dir(&payload.tool_input.command, &payload.cwd) {
                record(&dir, &payload.session_id);
            }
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

/// The checkout whose review `command` would record, or `None` when the
/// command only names the emitter: in a mail, a search or a `--help`.
pub(crate) fn record_dir(command: &str, cwd: &Path) -> Option<PathBuf> {
    let mut dir = cwd.to_path_buf();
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
            "fno" => ["event", "emit", "review_attestation"]
                .iter()
                .all(|word| rest.iter().any(|arg| arg == word)),
            _ => false,
        };
        if records {
            let named = rest.iter().position(|arg| arg == "--repo-root");
            let named = named.and_then(|i| rest.get(i + 1));
            return Some(named.map_or(dir.clone(), |root| at(&dir, root)));
        }
    }
    None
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

fn record(dir: &Path, session: &str) {
    let git = |args: &[&str]| output(dir, &[&["git"][..], args].concat(), 5);
    let base = || {
        let head = git(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]);
        Ok::<_, std::convert::Infallible>(head.unwrap_or_else(|| "origin/main".into()))
    };
    let branch = pr_branch(git, base).ok().flatten();
    let repo = crate::finalize::repo_identity_from_git_remote(dir);
    let (Some(branch), Some(repo)) = (branch, repo) else {
        return;
    };
    let journal = crate::loopcheck::default_global_events_path();
    let told = standing(&journal, dir, &repo, &branch, None).is_ok_and(|r| !r.is_empty());
    let node = crate::eval::correction_fold::node_from_branch(&branch);
    let refusal = Refusal {
        session: session.to_string(),
        at_ms: chrono::Utc::now().timestamp_millis(),
    };
    let row = serde_json::json!({
        "repo": repo, "branch": branch, "session_id": session,
        "node": node.as_deref().unwrap_or(""),
        "head_sha": git(&["rev-parse", "HEAD"]).unwrap_or_default(),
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
        let text = format!(
            "A permission check refused this session's review record on {branch}. No other session may record it until the user allows it."
        );
        crate::backlog::note_public::run(&[node, text, "--quiet".into()]);
    }
    let Some((slug, owner)) = repo
        .split_once('/')
        .and_then(|(_, slug)| Some((slug, slug.split_once('/')?.0)))
    else {
        return;
    };
    let open = format!("repos/{slug}/pulls?state=open&head={owner}:{branch}");
    let pr = output(dir, &["gh", "api", &open], 15)
        .and_then(|text| serde_json::from_str::<Vec<OpenPr>>(&text).ok())
        .and_then(|prs| prs.into_iter().next());
    if let Some(pr) = pr {
        let path = format!("repos/{slug}/issues/{}/comments", pr.number);
        let body = format!("body={}", refusal.pr_line(&repo, &branch));
        output(dir, &["gh", "api", &path, "-X", "POST", "-f", &body], 15);
    }
}
