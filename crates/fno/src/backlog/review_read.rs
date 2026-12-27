//! `fno do review read`: serve the whole scoped diff, then record a receipt.
//!
//! The review lane calls this command in place of a hand-typed `git diff`.
//! The scope comes from git and the attestation journals, never from flags or
//! emit data: a later round starts at the newest attested head that also has
//! a receipt, else at the merge base. A clean `code-review` attestation needs
//! a receipt from the same session at the same head whose sha256 matches a
//! fresh computation of the scoped diff, and the round's scope must have
//! reached the session's context: the tool results its harness recorded must
//! hold every hunk of every file (see `review_read_proof`). A large scope can
//! be read one file at a time with `--file`; the reads add up.
//!
//! The proof shows the diff arrived. It does not show it was understood.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use super::review_read_proof::{self as proof, Unproven};

/// How long the emit may spend reading the session's transcripts.
const PROOF_SECS: u64 = 60;
/// The most unread files a refusal names before it counts the rest.
const NAMED: usize = 10;

/// What one `fno do review read` run records.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Receipt {
    pub session: String,
    pub head: String,
    pub branch: String,
    pub base: String,
    #[serde(default)]
    pub base_branch: String,
    pub files: Vec<String>,
    pub diff_sha256: String,
}

/// The range a round must have read: `base..head`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Scope {
    pub head: String,
    pub branch: String,
    pub base: String,
    pub base_branch: String,
}

/// The head and branch an emit names in its own data.
pub(crate) struct Claim<'a> {
    pub head: &'a str,
    pub branch: &'a str,
}

#[derive(Debug)]
pub(crate) enum ScopeError {
    Git(&'static str),
    /// fno's own store could not give the diff.
    Store(fno_agent::trust_coverage::NotRead),
    Journal(String),
    /// The range holds other files than the PR does on GitHub.
    Files {
        pr: u64,
        base: String,
        local: usize,
        github: usize,
    },
}

impl std::fmt::Display for ScopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Git(what) => write!(f, "git gave no answer for {what}"),
            Self::Store(why) => write!(f, "the scoped diff could not be read: {why}"),
            Self::Journal(why) => write!(f, "the attestation journals could not be read: {why}"),
            Self::Files {
                pr,
                base,
                local,
                github,
            } => write!(
                f,
                "the range from {base} changes {local} files and PR #{pr} changes {github} on GitHub, so this diff is not the PR. No receipt was recorded. Check the PR's base branch, then run `fno do review read` again"
            ),
        }
    }
}

/// The scoped diff as served: bytes, sha256 and file names.
pub(crate) struct Served {
    pub diff: Vec<u8>,
    pub sha: String,
    pub files: Vec<String>,
}

#[derive(Deserialize)]
struct Identity {
    #[serde(default)]
    attester_session_id: String,
    #[serde(default)]
    attester_conflict: Option<String>,
}

pub(super) fn git_bytes(args: &[&str]) -> Option<Vec<u8>> {
    let mut command = fno_proto::git::git_in(".");
    command.args(args);
    let out =
        crate::config_doctor::bounded_output(&mut command, None, Duration::from_secs(120)).ok()?;
    out.status.success().then_some(out.stdout)
}

pub(super) fn git_text(args: &[&str]) -> Option<String> {
    let text = String::from_utf8(git_bytes(args)?).ok()?;
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The PR branch a review of this checkout belongs to: the shared rule of
/// [`fno_agent::review_refusal::pr_branch`]. A detached HEAD has none.
fn pr_branch_with(
    git: impl Fn(&[&str]) -> Option<String>,
    base_branch: impl FnOnce() -> Result<String, ScopeError>,
) -> Result<String, ScopeError> {
    fno_agent::review_refusal::pr_branch(git, base_branch)?
        .ok_or(ScopeError::Git("the branch (a detached HEAD has none)"))
}

fn pr_branch(
    base_branch: impl FnOnce() -> Result<String, ScopeError>,
) -> Result<String, ScopeError> {
    pr_branch_with(git_text, base_branch)
}

fn receipts_dir() -> Option<PathBuf> {
    let common = PathBuf::from(git_text(&["rev-parse", "--git-common-dir"])?);
    let root = if common.is_absolute() {
        common
    } else {
        std::env::current_dir().ok()?.join(common)
    };
    Some(root.join("fno-review-reads"))
}

fn receipt_file(head: &str, session: &str) -> String {
    let safe: String = session
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{head}-{safe}.json")
}

/// This session's own receipt for `head`, read back exactly as `run()`
/// wrote it: the base, head and diff_sha256 it actually served. The one
/// caller that needs the exact scope a round read, after the fact, reads
/// this instead of re-deriving a base independently.
fn find_receipt(dir: &Path, head: &str, session: &str) -> Option<Receipt> {
    let text = std::fs::read_to_string(dir.join(receipt_file(head, session))).ok()?;
    serde_json::from_str(&text).ok()
}

/// When `session` last read the review diff at `head`. Each read writes the
/// receipt again, so the file's own time is the time of the last read.
pub(crate) fn read_at_ms(head: &str, session: &str) -> Option<i64> {
    let path = receipts_dir()?.join(receipt_file(head, session));
    let at = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let at = at.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(at.as_millis()).ok()
}

/// The receipt files that any session holds for this head.
fn receipts_for(head: &str) -> Vec<PathBuf> {
    let prefix = format!("{head}-");
    let Some(entries) = receipts_dir().and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.path())
        .collect()
}

/// The base branch that the newest receipt for this head was read from.
fn receipt_base_branch(head: &str) -> Option<String> {
    let mut files = receipts_for(head);
    files.sort_by_key(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok());
    files.iter().rev().find_map(|path| {
        let receipt: Receipt = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        (!receipt.base_branch.is_empty()).then_some(receipt.base_branch)
    })
}

/// The newest attested head that also has a receipt and is an ancestor of
/// `head` and a descendant of the merge base: where a later round starts. Its
/// record must carry a proven read, or the round starts at the merge base.
fn prior_base(branch: &str, head: &str, merge_base: &str) -> Result<Option<String>, ScopeError> {
    let mut journals = crate::config_cli::history::event_journals();
    for journal in &journals {
        crate::event_cli::hermetic::check(journal)
            .map_err(|e| ScopeError::Journal(e.to_string()))?;
    }
    journals.sort();
    journals.dedup();
    let found = super::review_prior_head::resolve_prior_head(branch, head, &journals)
        .map_err(|lines| ScopeError::Journal(lines.join("; ")))?;
    let Some(prior) = found else { return Ok(None) };
    let carried = prior.proven
        && !receipts_for(&prior.sha).is_empty()
        && git_bytes(&["merge-base", "--is-ancestor", &prior.sha, head]).is_some()
        && git_bytes(&["merge-base", "--is-ancestor", merge_base, &prior.sha]).is_some();
    Ok(carried.then_some(prior.sha))
}

#[derive(Deserialize)]
struct PrBase {
    pr: Option<u64>,
    base_ref: Option<String>,
    head_sha: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct PrFiles {
    #[serde(default)]
    head_sha: Option<String>,
    #[serde(default)]
    github_files: Option<BTreeSet<String>>,
}

/// The branch a review is measured from. If the branch has a PR, also its number and
/// the head that GitHub holds for it.
struct RemoteBase {
    branch: String,
    pr: Option<(u64, String)>,
}

fn remote_base() -> Result<RemoteBase, ScopeError> {
    if git_text(&["remote", "get-url", "origin"]).is_none() {
        return Ok(RemoteBase {
            branch: "origin/main".into(),
            pr: None,
        });
    }
    let mut command = Command::new(crate::digest_overlay::fno_agent_bin());
    command.args(["do", "pr", "info"]);
    let out = crate::config_doctor::bounded_output(&mut command, None, Duration::from_secs(120))
        .map_err(|_| ScopeError::Git("the PR base (PR info did not answer)"))?;
    let info: PrBase = serde_json::from_slice(&out.stdout)
        .map_err(|_| ScopeError::Git("the PR base (invalid PR info)"))?;
    let name = if out.status.success() && info.pr.is_some() {
        info.base_ref
            .filter(|name| !name.is_empty())
            .ok_or(ScopeError::Git("the PR base branch"))?
    } else if info.pr.is_none()
        && info.error.as_deref() == Some("no pull request exists for the current branch")
    {
        let remote = git_text(&["ls-remote", "--symref", "origin", "HEAD"])
            .ok_or(ScopeError::Git("the remote default branch"))?;
        remote
            .lines()
            .find_map(|line| {
                line.strip_prefix("ref: refs/heads/")
                    .and_then(|rest| rest.strip_suffix("\tHEAD"))
            })
            .map(str::to_string)
            .ok_or(ScopeError::Git("the remote default branch"))?
    } else {
        return Err(ScopeError::Git("the PR base (GitHub did not answer)"));
    };
    git_bytes(&["check-ref-format", &format!("refs/heads/{name}")])
        .ok_or(ScopeError::Git("a valid base branch name"))?;
    git_bytes(&[
        "fetch",
        "--no-tags",
        "origin",
        &format!("+refs/heads/{name}:refs/remotes/origin/{name}"),
    ])
    .ok_or(ScopeError::Git("the fetched base branch"))?;
    Ok(RemoteBase {
        branch: format!("origin/{name}"),
        pr: info.pr.zip(info.head_sha),
    })
}

/// Refuse a range that is not the PR. Only a PR whose head on GitHub is this
/// head can be compared. A list GitHub did not serve is no evidence, so it
/// never refuses.
fn check_against_github(base: &RemoteBase, head: &str) -> Result<(), ScopeError> {
    let Some((pr, _)) = base.pr.as_ref().filter(|(_, sha)| sha == head) else {
        return Ok(());
    };
    let Some(github) = github_files(*pr, head) else {
        return Ok(());
    };
    let range = format!("{}...{head}", base.branch);
    let (Some(all), Some(kept)) = (
        changed_paths(&["diff", "--no-renames", "--name-only", "-z", &range]),
        changed_paths(&[
            "diff",
            "--no-renames",
            "--diff-filter=d",
            "--name-only",
            "-z",
            &range,
        ]),
    ) else {
        return Ok(());
    };
    // GitHub names a renamed file by its new path only. So a deletion that
    // it does not list is no difference.
    if github.is_subset(&all) && kept.is_subset(&github) {
        return Ok(());
    }
    Err(ScopeError::Files {
        pr: *pr,
        base: base.branch.clone(),
        local: all.len(),
        github: github.len(),
    })
}

fn changed_paths(args: &[&str]) -> Option<BTreeSet<String>> {
    let names = String::from_utf8(git_bytes(args)?).ok()?;
    Some(
        names
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// The PR's files as GitHub lists them, or none when it did not answer or
/// the PR moved to another head since the base was read.
fn github_files(pr: u64, head: &str) -> Option<BTreeSet<String>> {
    let mut command = Command::new(crate::digest_overlay::fno_agent_bin());
    command.args(["do", "pr", "info", &pr.to_string(), "--files"]);
    let out =
        crate::config_doctor::bounded_output(&mut command, None, Duration::from_secs(120)).ok()?;
    let info: PrFiles = serde_json::from_slice(&out.stdout).ok()?;
    info.github_files
        .filter(|_| info.head_sha.as_deref() == Some(head))
}

fn scope_from_branch(base_branch: String) -> Result<Scope, ScopeError> {
    let head = git_text(&["rev-parse", "HEAD"]).ok_or(ScopeError::Git("HEAD"))?;
    let branch = pr_branch(|| Ok(base_branch.clone()))?;
    let merge_base =
        git_text(&["merge-base", &head, &base_branch]).ok_or(ScopeError::Git("the merge base"))?;
    let base = prior_base(&branch, &head, &merge_base)?.unwrap_or(merge_base);
    Ok(Scope {
        head,
        branch,
        base,
        base_branch,
    })
}

pub(crate) fn scope() -> Result<Scope, ScopeError> {
    let base = remote_base()?;
    let scope = scope_from_branch(base.branch.clone())?;
    check_against_github(&base, &scope.head)?;
    Ok(scope)
}

/// The branch the review record measures from. A receipt for this head
/// answers offline, so the record and the read use one base.
fn recorded_base() -> Result<String, ScopeError> {
    let recorded = git_text(&["rev-parse", "HEAD"]).and_then(|head| receipt_base_branch(&head));
    recorded.map_or_else(|| remote_base().map(|base| base.branch), Ok)
}

/// `--base` and `--print-branch`: one line of the scope, nothing recorded.
fn print_line(line: Result<String, ScopeError>) -> i32 {
    match line {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err(error) => {
            eprintln!("error: {error}");
            3
        }
    }
}

/// `--receipt`: the exact base, head and diff hash this session's own
/// `fno do review read` already served for the current HEAD, read back
/// from the receipt rather than re-derived. Nothing is recorded.
fn print_receipt() -> i32 {
    let Some(head) = git_text(&["rev-parse", "HEAD"]) else {
        eprintln!("error: git gave no answer for HEAD. Run fno do review read");
        return 3;
    };
    let Some(session) = attester_session() else {
        eprintln!("error: cannot resolve this session's identity, so no receipt can be read");
        return 3;
    };
    let Some(dir) = receipts_dir() else {
        eprintln!("error: this session has no receipt for this head. Run fno do review read");
        return 3;
    };
    let Some(receipt) = find_receipt(&dir, &head, &session) else {
        eprintln!("error: this session has no receipt for this head. Run fno do review read");
        return 3;
    };
    println!("base_sha {}", receipt.base);
    println!("head_sha {}", receipt.head);
    println!("diff_sha256 {}", receipt.diff_sha256);
    0
}

/// The scoped diff. For a repo on GitHub it comes from fno's own git store. A
/// bounded worker cannot write that store and reads the daemon's diff, so this
/// one is the local diff and serves its local receipt.
pub(crate) fn serve(scope: &Scope) -> Result<Served, ScopeError> {
    const GIT: ScopeError = ScopeError::Git("the scoped diff");
    let range = format!("{}..{}", scope.base, scope.head);
    let cwd = std::env::current_dir().map_err(|_| ScopeError::Git("the current folder"))?;
    // First, because in a partial clone this read fetches the files.
    let local = git_bytes(&["diff", &range]).ok_or(GIT)?;
    let own = fno_agent::trust_coverage::diff_between(&cwd, &scope.base, &scope.head);
    let (diff, names) = match own {
        Some(own) => own.map_err(ScopeError::Store)?,
        None => {
            let names = git_bytes(&["diff", "--name-only", &range]).ok_or(GIT)?;
            (local, names)
        }
    };
    let names = String::from_utf8(names).map_err(|_| GIT)?;
    let sha = format!("{:x}", Sha256::digest(&diff));
    let files = names.lines().map(str::to_string).collect();
    Ok(Served { diff, sha, files })
}

/// The refusal text when the receipt does not vouch for this session, head
/// and diff, or none when it does.
pub(crate) fn check(
    receipt: Option<&Receipt>,
    session: &str,
    scope: &Scope,
    fresh_sha: Option<&str>,
    claim: &Claim<'_>,
) -> Option<String> {
    let why = match (fresh_sha, receipt) {
        (None, _) => "git gave no answer for the scoped diff, so no receipt can be checked",
        (Some(_), None) => "this session has no receipt for this head",
        (Some(_), Some(r)) if r.session != session => "the receipt belongs to another session",
        (Some(_), Some(r)) if r.head != scope.head => "the receipt is for an older head",
        (Some(_), Some(r)) if claim.head != r.head => {
            "the emit's head_sha is missing or is not the receipt's head"
        }
        (Some(_), Some(r)) if claim.branch != r.branch => {
            "the emit's branch is missing or is not the receipt's branch"
        }
        (Some(_), Some(r)) if r.base != scope.base => "the scope moved since the receipt",
        (Some(sha), Some(r)) if r.diff_sha256 != sha => "the diff changed since the receipt",
        _ => return None,
    };
    Some(format!("a clean code-review pass needs a receipt from `fno do review read` for this session and head, and {why}. Run `fno do review read`, read all of its output, then emit."))
}

/// Why the emit refuses a clean code-review record.
pub(crate) struct Refusal(pub String);

/// The emit's check: the files proven read, or the refusal.
pub(crate) fn emit_refusal(
    session: &str,
    harness: &str,
    claim: &Claim<'_>,
) -> Result<Vec<String>, Refusal> {
    let refuse = |why: String| Err(Refusal(why));
    let Some(head) = git_text(&["rev-parse", "HEAD"]) else {
        return refuse("git gave no answer for HEAD. Run fno do review read".into());
    };
    let receipt = receipts_dir()
        .and_then(|dir| std::fs::read_to_string(dir.join(receipt_file(&head, session))).ok())
        .and_then(|text| serde_json::from_str::<Receipt>(&text).ok());
    let Some(recorded) = receipt.as_ref() else {
        return refuse("this session has no receipt for this head. Run fno do review read".into());
    };
    if recorded.base_branch.is_empty() {
        return refuse("the receipt has no base branch. Run fno do review read".into());
    }
    let scope = match scope_from_branch(recorded.base_branch.clone()) {
        Ok(scope) => scope,
        Err(error) => {
            return refuse(format!("a clean code-review pass needs a receipt from `fno do review read`, and {error}. Run it again once git and the journals answer."));
        }
    };
    let served = match serve(&scope) {
        Ok(served) => Some(served),
        Err(ScopeError::Store(why)) => {
            return refuse(format!("a clean code-review pass needs the scoped diff again, and it could not be read: {why}"));
        }
        Err(_) => None,
    };
    let fresh = served.as_ref().map(|s| s.sha.as_str());
    if let Some(why) = check(receipt.as_ref(), session, &scope, fresh, claim) {
        return refuse(why);
    }
    let Some(served) = served else {
        return refuse("git gave no answer for the scoped diff. Run fno do review read".into());
    };
    let diff = String::from_utf8_lossy(&served.diff);
    let sections = proof::sections(&diff, &served.files);
    let deadline = Instant::now() + Duration::from_secs(PROOF_SECS);
    let unread = transcripts(session, harness)
        .and_then(|paths| proof::unread(&sections, &paths, deadline, PROOF_SECS));
    match unread {
        Ok(unread) if unread.is_empty() => Ok(served.files.iter().map(|f| proof::unquote(f)).collect()),
        Ok(unread) => refuse(not_found(&unread)),
        Err(why) => refuse(format!("a clean code-review pass needs proof that the round's scope reached this review's context, and {why}. A read that cannot be checked never passes. {}", unproven_next(&why))),
    }
}

/// The refusal for files the session's tool results do not hold whole.
fn not_found(unread: &[String]) -> String {
    let mut named = unread
        .iter()
        .take(NAMED)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if unread.len() > NAMED {
        named.push_str(&format!(" (+{} more)", unread.len() - NAMED));
    }
    format!("a clean code-review pass needs the round's scope to have reached this review's context, and this session's tool results do not hold these files whole: {named}. Next: `fno do review read --file {}`, one call per file named, read all of its output, then emit again.", unread.first().map_or("<path>", String::as_str))
}

fn unproven_next(why: &Unproven) -> &'static str {
    match why {
        Unproven::NoReader(_) => "fno reads tool results from claude and codex sessions only.",
        Unproven::NoTranscript(_) | Unproven::Store(_) => {
            "The pass is checked against the emitting session's own transcript."
        }
        Unproven::Read { .. } | Unproven::OutOfTime(_) => {
            "Next: emit again once the transcript can be read in full."
        }
    }
}

/// Every transcript file that holds this session's tool results. Claude
/// keeps `<session>.jsonl` under a projects dir, and a subagent's under
/// `<session>/subagents/`; every projects dir is read, since one session id
/// can sit under two. Codex keeps one rollout.
fn transcripts(session: &str, harness: &str) -> Result<Vec<PathBuf>, Unproven> {
    let claude = || {
        let mut roots = fno_agent::claude_drive::claude_projects_dirs();
        roots.extend(
            fno_agent::claude_roster::isolated_account_dirs()
                .into_iter()
                .map(|(_, dir)| dir.join("projects")),
        );
        let mut found = Vec::new();
        for project in roots.iter().filter_map(|root| std::fs::read_dir(root).ok()) {
            for dir in project.flatten().map(|entry| entry.path()) {
                let main = dir.join(format!("{session}.jsonl"));
                if !main.is_file() {
                    continue;
                }
                found.push(main);
                let subagents = std::fs::read_dir(dir.join(session).join("subagents"));
                found.extend(
                    subagents
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl")),
                );
            }
        }
        found.sort();
        found.dedup();
        found
    };
    let codex = || {
        fno_agent::codex_store::find_codex_rollout(None, session)
            .map(|found| found.into_iter().collect::<Vec<_>>())
            .map_err(|()| Unproven::Store("the codex session store could not be walked"))
    };
    let found = match harness {
        "claude" => claude(),
        "codex" => codex()?,
        "" => match claude() {
            found if found.is_empty() => codex()?,
            found => found,
        },
        other => return Err(Unproven::NoReader(other.to_string())),
    };
    if found.is_empty() {
        return Err(Unproven::NoTranscript(session.to_string()));
    }
    Ok(found)
}

fn attester_session() -> Option<String> {
    let mut command = Command::new(crate::digest_overlay::fno_agent_bin());
    command.args(["attest", "event-context"]);
    let out =
        crate::config_doctor::bounded_output(&mut command, None, Duration::from_secs(60)).ok()?;
    if !out.status.success() {
        return None;
    }
    let id: Identity = serde_json::from_slice(&out.stdout).ok()?;
    (id.attester_conflict.is_none() && !id.attester_session_id.is_empty())
        .then_some(id.attester_session_id)
}

/// The read the attestation uses, so one review carries one repo name.
fn repo_name() -> Option<String> {
    git_text(&["config", "--get", "remote.origin.url"])
        .and_then(|url| crate::repo_identity::repo_identity_from_remote_url(&url))
}

/// The diff from the daemon, which records the receipt as it serves it. None
/// leaves the local diff and its local receipt.
fn brokered_diff(session: &str, scope: &Scope) -> Option<Vec<u8>> {
    let objects = git_text(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "objects",
    ])?;
    let ask = fno_agent::trust_broker::Ask::Diff {
        session: session.to_string(),
        repo: repo_name().unwrap_or_default(),
        branch: scope.branch.clone(),
        head: scope.head.clone(),
        objects: objects.into(),
    };
    ask.read_diff()
}

/// The same receipt where no worker can write it.
fn trust_receipt(receipt: &Receipt) {
    let repo = repo_name();
    let envelope = serde_json::json!({
        "ts": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "type": "review_receipt",
        "data": {
            "head_sha": receipt.head, "branch": receipt.branch,
            "attester_session_id": receipt.session, "base": receipt.base,
            "base_branch": receipt.base_branch, "diff_sha256": receipt.diff_sha256,
        },
    });
    let event_id = format!(
        "review_receipt:{}:{}:{}",
        receipt.head, receipt.session, receipt.diff_sha256
    );
    fno_agent::trust_store::record_review(&event_id, repo.as_deref(), None, &envelope);
}

fn write_receipt(receipt: &Receipt) -> bool {
    let Some(dir) = receipts_dir() else {
        return false;
    };
    let Ok(text) = serde_json::to_string(receipt) else {
        return false;
    };
    std::fs::create_dir_all(&dir).is_ok()
        && std::fs::write(
            dir.join(receipt_file(&receipt.head, &receipt.session)),
            text,
        )
        .is_ok()
}

/// The part of the served diff that `--file <path>` prints, or the exit
/// code that refuses it.
fn file_part(bytes: &[u8], files: &[String], path: &str) -> Result<Vec<u8>, i32> {
    let text = String::from_utf8_lossy(bytes);
    let sections = proof::sections(&text, files);
    let part = sections
        .iter()
        .find(|s| s.path == path)
        .and_then(|s| text.get(s.start..s.end));
    if let Some(part) = part {
        return Ok(part.as_bytes().to_vec());
    }
    let names: Vec<String> = files.iter().map(|f| proof::unquote(f)).collect();
    if names.iter().any(|f| f == path) {
        eprintln!("error: the scoped diff has no section for {path}");
        return Err(3);
    }
    eprintln!(
        "error: {path} is not a file of this round's scope. Files in scope:\n{}",
        names.join("\n")
    );
    Err(2)
}

const HELP: &str =
    "Usage: fno do review read [--file <path> | --base | --print-branch | --receipt | --resolve [<review args>]]

  Print the whole diff this review round must read, then record a receipt for
  this session and head. The scope comes from git and the attestation
  journals: a later round starts at the newest attested head that has a
  receipt within the PR range, else at the merge base.

  When the PR on GitHub has this head, its file list must match the range. If
  the two differ, the command refuses and names both counts.

  --file <path> prints only that file's part of the same diff and records
  the same receipt. A path outside the round's scope exits 2, records
  nothing, and lists the files in scope.

  --base prints only the branch the scope is measured from, and records
  nothing. A receipt for this head answers it. With no receipt, it is the
  base branch of the PR, else the default branch of the remote.

  --print-branch prints only the PR branch the receipt and the attestation
  name, and records nothing. A reviewer worktree at the tip of the PR branch
  it tracks prints that branch; any other checkout prints its own branch.

  --receipt prints this session's existing receipt for the current HEAD as
  `base_sha`, `head_sha` and `diff_sha256`, read back exactly as served, and
  records nothing. With no receipt for this head, it refuses.

  --resolve takes the arguments of /fno:review and answers its mechanical
  questions: the mode, the level, the range, whether the diff is empty, the
  rounds left, and the reference to open next. It records nothing, so it
  never stands in for a review.

  A clean code-review attestation needs this receipt, and the round's scope
  must have reached this session's context: the tool results the harness
  recorded must hold every hunk of every file. A read that was cut, counted,
  filtered or discarded does not count, and neither does text the session
  typed itself. Reads in windows or one file at a time add up. The emit
  names each file it did not find whole. Claude and codex sessions are
  checked. On any other harness, a clean record is refused.

Exit codes: 0 served and recorded, 2 bad usage or a refused request, 3 git, the journals or the
session identity gave no answer, or the range is not the PR.
";

pub fn run(args: &[OsString]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return 0;
    }
    if let [flag, rest @ ..] = args {
        if flag == "--resolve" {
            return super::review_resolve::run(rest);
        }
    }
    if args == ["--base"] {
        return print_line(recorded_base());
    }
    if args == ["--print-branch"] {
        return print_line(pr_branch(recorded_base));
    }
    if args == ["--receipt"] {
        return print_receipt();
    }
    let file = match args {
        [] => None,
        [flag, path] if flag == "--file" => Some(path.to_string_lossy().into_owned()),
        _ => {
            eprintln!(
                "error: this command takes only --file <path>, --base, --print-branch, --receipt or --resolve; the scope comes from git"
            );
            return 2;
        }
    };
    let Some(session) = attester_session() else {
        eprintln!("error: cannot resolve this session's identity, so no receipt can be recorded");
        return 3;
    };
    let scope = match scope() {
        Ok(scope) => scope,
        Err(error) => {
            eprintln!("error: {error}");
            return 3;
        }
    };
    let served = match serve(&scope) {
        Ok(served) => served,
        Err(error) => {
            eprintln!("error: {error}");
            return 3;
        }
    };
    // Asked first, so what this session reads is what the daemon vouches for.
    let bounded = fno_agent::trust_store::is_bounded();
    let brokered = bounded.then(|| brokered_diff(&session, &scope)).flatten();
    let bytes = brokered.as_deref().unwrap_or(&served.diff);
    let part = file
        .as_deref()
        .map(|path| file_part(bytes, &served.files, path));
    let part = match part.transpose() {
        Ok(part) => part,
        Err(code) => return code,
    };
    let shown = part.as_deref().unwrap_or(bytes);
    let mut out = std::io::stdout().lock();
    if out.write_all(shown).and_then(|()| out.flush()).is_err() {
        eprintln!("error: could not write the diff");
        return 3;
    }
    let receipt = Receipt {
        session,
        head: scope.head,
        branch: scope.branch,
        base: scope.base,
        base_branch: scope.base_branch,
        files: served.files,
        diff_sha256: served.sha,
    };
    if !write_receipt(&receipt) {
        eprintln!("error: the diff was served but the receipt could not be recorded");
        return 3;
    }
    if !bounded {
        trust_receipt(&receipt);
    }
    eprintln!(
        "receipt: head {} base {} files {} sha256 {} branch {}",
        receipt.head,
        receipt.base,
        receipt.files.len(),
        receipt.diff_sha256,
        receipt.base_branch
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        Scope {
            head: "h2".into(),
            branch: "feature/x".into(),
            base: "b".into(),
            base_branch: "origin/main".into(),
        }
    }

    fn receipt() -> Receipt {
        Receipt {
            session: "s1".into(),
            head: "h2".into(),
            branch: "feature/x".into(),
            base: "b".into(),
            base_branch: "origin/main".into(),
            files: vec!["a.rs".into()],
            diff_sha256: "sha".into(),
        }
    }

    const CLAIM: Claim<'static> = Claim {
        head: "h2",
        branch: "feature/x",
    };

    #[test]
    fn only_a_receipt_for_this_session_head_branch_and_diff_passes() {
        let older = Receipt {
            head: "h1".into(),
            ..receipt()
        };
        let other_head = Claim {
            head: "h9",
            ..CLAIM
        };
        let no_branch = Claim {
            branch: "",
            ..CLAIM
        };
        let sha = Some("sha");
        for (held, session, fresh, claim, why) in [
            (Some(receipt()), "s1", sha, &CLAIM, None),
            (None, "s1", sha, &CLAIM, Some("no receipt for this head")),
            (Some(receipt()), "s2", sha, &CLAIM, Some("another session")),
            (Some(older), "s1", sha, &CLAIM, Some("older head")),
            (
                Some(receipt()),
                "s1",
                Some("other"),
                &CLAIM,
                Some("diff changed"),
            ),
            (Some(receipt()), "s1", None, &CLAIM, Some("no answer")),
            (Some(receipt()), "s1", sha, &other_head, Some("head_sha")),
            (Some(receipt()), "s1", sha, &no_branch, Some("branch")),
        ] {
            let refusal = check(held.as_ref(), session, &scope(), fresh, claim);
            match why {
                None => assert_eq!(refusal, None),
                Some(why) => {
                    let text = refusal.unwrap_or_default();
                    assert!(text.contains(why), "{why:?} in {text:?}");
                }
            }
        }
    }

    /// A reviewer worktree names the PR branch it sits on the tip of; an
    /// author ahead of its upstream and a fresh worktree on the base name
    /// their own branch. A pushed author at its own upstream's tip names its
    /// branch without reading the base, so an unanswered base read cannot
    /// refuse it.
    #[test]
    fn the_pr_branch_is_the_upstream_only_for_a_reviewer_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let run = |dir: &std::path::Path, args: &[&str]| {
            let out = crate::config_doctor::bounded_output(
                Command::new("git")
                    .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
                    .arg(dir)
                    .args(args),
                None,
                Duration::from_secs(60),
            )
            .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        let origin = tmp.path().join("origin");
        let work = tmp.path().join("work");
        std::fs::create_dir(&origin).unwrap();
        run(&origin, &["init", "-q", "-b", "main"]);
        run(&origin, &["commit", "-q", "--allow-empty", "-m", "base"]);
        run(&origin, &["checkout", "-q", "-b", "feature/x"]);
        run(&origin, &["commit", "-q", "--allow-empty", "-m", "pr"]);
        run(tmp.path(), &["clone", "-q", "origin", "work"]);
        let git = |args: &[&str]| {
            let out = crate::config_doctor::bounded_output(
                Command::new("git").arg("-C").arg(&work).args(args),
                None,
                Duration::from_secs(60),
            )
            .ok()?;
            let text = String::from_utf8(out.stdout).ok()?.trim().to_string();
            (out.status.success() && !text.is_empty()).then_some(text)
        };
        let rows: [(&[&str], &str); 3] = [
            (
                &["checkout", "-q", "-b", "review/fresh", "origin/feature/x"],
                "feature/x",
            ),
            (
                &["checkout", "-q", "-b", "feature/y", "origin/feature/x"],
                "feature/y",
            ),
            (
                &["checkout", "-q", "-b", "feature/z", "origin/main"],
                "feature/z",
            ),
        ];
        for (setup, want) in rows {
            run(&work, setup);
            if want == "feature/y" {
                run(&work, &["commit", "-q", "--allow-empty", "-m", "work"]);
            }
            let got = pr_branch_with(&git, || Ok("origin/main".to_string()));
            assert_eq!(got.ok().as_deref(), Some(want));
        }
        run(&work, &["checkout", "-q", "-b", "feature/w", "origin/main"]);
        run(&work, &["push", "-q", "-u", "origin", "feature/w"]);
        let pushed = pr_branch_with(&git, || Err(ScopeError::Git("the base")));
        assert_eq!(pushed.ok().as_deref(), Some("feature/w"));
    }

    #[test]
    fn receipt_file_names_carry_head_and_a_safe_session() {
        assert_eq!(receipt_file("h", "a/b c"), "h-a_b_c.json");
    }

    #[test]
    fn find_receipt_reads_back_exactly_what_was_written() {
        let tmp = tempfile::tempdir().unwrap();
        let r = receipt();
        std::fs::write(
            tmp.path().join(receipt_file(&r.head, &r.session)),
            serde_json::to_string(&r).unwrap(),
        )
        .unwrap();
        assert_eq!(find_receipt(tmp.path(), &r.head, &r.session), Some(r));
        assert_eq!(find_receipt(tmp.path(), "nope", "s1"), None);
    }
}
