//! A review, a review record, or a merge call that the harness's permission
//! check refused.
//!
//! The refused call never starts, so the review emitter cannot report it. A
//! `PermissionDenied` hook writes the `review_refused` row instead, and this
//! module answers the one question every gate asks: does a refusal still
//! stand on this branch? The emitter, the merge door and `pr create` all ask
//! here, so they cannot disagree.
//!
//! A refusal stands until the user allows the record, or the refused session
//! records a pass after it. The emitter lets that session pass only when it
//! read the review diff again after the refusal, so the same call sent again
//! lifts nothing. After a refused review only the user can lift it: a new read
//! is the refused step itself.
//!
//! The log belongs to one machine. A refusal on another one reaches the merge
//! door through the line it left on the PR, which can only add a hold.

use crate::authorized_merge::{PrFacts, ProbeOutcome};
use crate::event_store::{journal_text_checked, EventQuery};
use serde::Deserialize;
use std::path::Path;

pub const EVENT: &str = "review_refused";

/// Why the state of a branch is not known. Every caller refuses on it.
#[derive(Debug, thiserror::Error)]
pub enum Unread {
    #[error("the event log could not be read: {0}")]
    Log(String),
    #[error("a review_refused row could not be read")]
    Row,
    #[error("the user's decisions could not be read: {0}")]
    Decisions(String),
    #[error("the PR comments could not be read: {0}")]
    Comments(String),
}

/// What the check refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Refused {
    Record,
    Review,
    Merge,
}

impl Refused {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Refused::Record => "record",
            Refused::Review => "review",
            Refused::Merge => "merge",
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Refused::Record => "review record",
            Refused::Review => "review",
            Refused::Merge => "merge",
        }
    }
}

/// One refusal that stands: the refused session, what was refused and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub session: String,
    pub refused: Refused,
    pub at_ms: i64,
}

#[derive(Deserialize)]
struct Row {
    ts: String,
    r#type: String,
    data: Fields,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Fields {
    repo: Option<String>,
    branch: Option<String>,
    head_sha: Option<String>,
    session_id: Option<String>,
    refused: Option<Refused>,
    attester_session_id: Option<String>,
    verdict: Option<String>,
}

fn ms(ts: &str) -> Option<i64> {
    let at = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    Some(at.timestamp_millis())
}

/// The rows of `kind` for one branch of one repo, each with its time.
fn rows(
    journal: &Path,
    kind: &str,
    repo: &str,
    branch: &str,
) -> Result<Vec<(i64, Fields)>, Unread> {
    let query = EventQuery {
        types: vec![kind.to_string()],
        names: vec![branch.to_string()],
        ..Default::default()
    };
    let text = journal_text_checked(journal, &query).map_err(|e| Unread::Log(e.to_string()))?;
    let mut out = Vec::new();
    for line in text.lines() {
        let row = serde_json::from_str::<Row>(line)
            .ok()
            .and_then(|row| Some((ms(&row.ts)?, row)));
        let Some((at, row)) = row else {
            // Only a refusal that cannot be read is a doubt about refusals.
            if kind == EVENT && line.contains(EVENT) {
                return Err(Unread::Row);
            }
            continue;
        };
        if row.r#type == kind
            && row.data.repo.as_deref() == Some(repo)
            && row.data.branch.as_deref() == Some(branch)
        {
            out.push((at, row.data));
        }
    }
    Ok(out)
}

const SUBJECT: &str = "review-refused:";

/// The decision subject on which the user lifts a branch's refusals.
pub fn subject(repo: &str, branch: &str) -> String {
    format!("{SUBJECT}{repo}#{branch}")
}

pub(crate) fn is_subject(subject: &str) -> bool {
    subject.starts_with(SUBJECT)
}

#[derive(Deserialize)]
struct Rulings {
    decisions: Vec<Ruling>,
    #[serde(default)]
    damaged: u64,
    truncated: Option<bool>,
}

#[derive(Deserialize)]
struct Ruling {
    decision_id: Option<String>,
    subject: Option<String>,
    supersedes: Option<String>,
    superseded_by: Option<String>,
    ts: Option<String>,
    lane: Option<String>,
    lifecycle: Option<String>,
    decision: Option<String>,
    /// False on an answer whose door could not prove who gave it.
    proven: Option<bool>,
}

/// When the user allowed the record on this subject, if that still holds. A
/// decision of an agent or a lead is no answer here.
fn allowed_at(cwd: &Path, subject: &str) -> Result<Option<i64>, Unread> {
    let bytes = crate::pr_admission::decisions_at(cwd, subject)
        .map_err(|e| Unread::Decisions(e.to_string()))?;
    allowed_in(&bytes, subject)
}

fn allowed_in(payload: &[u8], subject: &str) -> Result<Option<i64>, Unread> {
    let rulings: Rulings =
        serde_json::from_slice(payload).map_err(|e| Unread::Decisions(e.to_string()))?;
    if rulings.damaged > 0 {
        return Err(Unread::Decisions("damaged rows".into()));
    }
    let on_subject = |r: &&Ruling| {
        r.subject
            .as_deref()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case(subject.trim()))
    };
    let here: Vec<&Ruling> = rulings.decisions.iter().filter(on_subject).collect();
    let same = |a: Option<&str>, b: &str| a.is_some_and(|a| a.trim().eq_ignore_ascii_case(b));
    // An answer superseded by a ruling on another subject still answers this
    // one. The proof is a whole read in which no row on this subject is its
    // superseder or names it in `supersedes`.
    let replaced_elsewhere = |r: &Ruling| {
        let (Some(id), Some(by)) = (r.decision_id.as_deref(), r.superseded_by.as_deref()) else {
            return false;
        };
        let (id, by) = (id.trim(), by.trim());
        rulings.truncated == Some(false)
            && !id.is_empty()
            && !by.is_empty()
            && !here
                .iter()
                .any(|o| same(o.decision_id.as_deref(), by) || same(o.supersedes.as_deref(), id))
    };
    let answers: Vec<&Ruling> = here
        .iter()
        .copied()
        .filter(|r| r.lane.as_deref() == Some("user") && r.proven != Some(false))
        .collect();
    // The newest answer on this exact subject decides, so a later "keep it
    // refused" ends an allow.
    let newest = answers
        .iter()
        .filter(|r| match r.lifecycle.as_deref() {
            Some("live" | "unscoped") => true,
            Some("superseded") => replaced_elsewhere(**r),
            _ => false,
        })
        .filter_map(|r| Some((ms(r.ts.as_deref()?)?, r.decision.as_deref()?)))
        .max_by_key(|(at, _)| *at);
    // A newer superseded answer that is not proven replaced elsewhere may be
    // a "keep it refused" this read cannot rule out, so the refusal stands.
    let doubt = answers.iter().any(|r| {
        r.lifecycle.as_deref() == Some("superseded")
            && !replaced_elsewhere(*r)
            && newest.is_some_and(|(at, _)| r.ts.as_deref().and_then(ms).is_none_or(|t| t > at))
    });
    if doubt {
        return Ok(None);
    }
    Ok(newest
        .filter(|(_, answer)| {
            let word = answer.trim_start();
            let end = word.find(|c: char| !c.is_alphanumeric());
            word[..end.unwrap_or(word.len())].eq_ignore_ascii_case("allow")
        })
        .map(|(at, _)| at))
}

/// The refusals that stand on `branch`, one per session and step. With
/// `head`, a pass that was recorded there before the refusal answers it: the
/// merge then has a valid record.
fn standing_with(
    journal: &Path,
    repo: &str,
    branch: &str,
    head: Option<&str>,
    allowed: impl FnOnce(&str) -> Result<Option<i64>, Unread>,
) -> Result<Vec<Refusal>, Unread> {
    let mut found: Vec<Refusal> = Vec::new();
    for (at_ms, data) in rows(journal, EVENT, repo, branch)? {
        let session = data.session_id.unwrap_or_default();
        let refused = data.refused.unwrap_or(Refused::Record);
        let seen = found
            .iter_mut()
            .find(|r| r.session == session && r.refused == refused);
        match seen {
            Some(seen) => seen.at_ms = seen.at_ms.max(at_ms),
            None => found.push(Refusal {
                session,
                refused,
                at_ms,
            }),
        }
    }
    if found.is_empty() {
        return Ok(found);
    }
    let mut passes = rows(journal, "review_attestation", repo, branch)?;
    passes.retain(|(_, data)| data.verdict.as_deref() == Some("pass"));
    let allowed = allowed(&subject(repo, branch))?;
    found.retain(|refusal| {
        // A refused merge has no record to redo: no pass answers it. Only the
        // user's answer lifts it, below.
        let answered = refusal.refused != Refused::Merge
            && passes.iter().any(|(at, data)| {
                if *at > refusal.at_ms {
                    refusal.refused == Refused::Record
                        && !refusal.session.is_empty()
                        && data.attester_session_id.as_deref() == Some(refusal.session.as_str())
                } else {
                    head.is_some() && data.head_sha.as_deref() == head
                }
            });
        !answered && allowed.is_none_or(|at| at <= refusal.at_ms)
    });
    Ok(found)
}

/// The refusals that stand on `branch`, read from `journal`.
pub fn standing(
    journal: &Path,
    cwd: &Path,
    repo: &str,
    branch: &str,
    head: Option<&str>,
) -> Result<Vec<Refusal>, Unread> {
    standing_with(journal, repo, branch, head, |s| allowed_at(cwd, s))
}

/// The attestation a session is about to record.
pub struct Emit<'a> {
    pub session: &'a str,
    pub pass: bool,
    /// When this session last read the review diff at the head it records.
    pub read_at_ms: Option<i64>,
}

/// A refused merge holds the merge doors, not the record: a pass may still be
/// recorded, and it lifts nothing.
fn keep_record_holds(standing: &mut Vec<Refusal>) {
    standing.retain(|r| r.refused != Refused::Merge);
}

/// What the Stop text says about the refusals of a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopHold {
    /// A refusal stands: only the user ends the wait.
    Refused(String),
    /// The refusals could not be read. The read can work again, so nobody is
    /// asked and nothing parks.
    Unread(String),
}

impl StopHold {
    pub fn text(&self) -> &str {
        match self {
            StopHold::Refused(text) | StopHold::Unread(text) => text,
        }
    }
}

/// The Stop text of `branch`, or `None` when no refusal holds its record. An
/// agent reads it right after a refusal, so it names no command, no other
/// wording and nobody but the user.
pub fn stop_text(state: Result<Vec<Refusal>, Unread>, branch: &str) -> Option<StopHold> {
    let mut standing = match state {
        Ok(standing) => standing,
        Err(why) => {
            return Some(StopHold::Unread(format!(
                "Whether a permission check refused a review record on {branch} could not be read: {why}. \
No review is recorded until that read works."
            )))
        }
    };
    keep_record_holds(&mut standing);
    if standing.is_empty() {
        return None;
    }
    let what = if standing.iter().any(|r| r.refused == Refused::Review) {
        Refused::Review
    } else {
        Refused::Record
    };
    Some(StopHold::Refused(format!(
        "A permission check refused a {} on {branch}. Only the user can lift this. Do not try the step again. \
Say this in your reply. When no other work is left, end the turn with \
`<watching reason=\"person\" on=\"user\">`.",
        what.name()
    )))
}

/// The Stop text of this checkout's branch, read from this machine's log.
pub fn refusal_stop_text(cwd: &Path) -> Option<StopHold> {
    let (repo, branch, head) = crate::hook::permission_denied::checkout_identity(cwd)?;
    let journal = crate::loopcheck::default_global_events_path();
    let head = Some(head.as_str()).filter(|head| !head.is_empty());
    stop_text(standing(&journal, cwd, &repo, &branch, head), &branch)
}

/// Why a green run with no review arms no merge.
pub fn arm_withheld_reason(hold: Option<&StopHold>) -> String {
    let unreviewed = "the PR is unreviewed (coverage 0)";
    match hold {
        Some(StopHold::Refused(text)) => text.clone(),
        Some(StopHold::Unread(text)) => format!("{unreviewed}. {text}"),
        None => format!("{unreviewed}; review the diff then re-run, or merge by hand"),
    }
}

/// The message of a run that ends green with no review. A refusal is the
/// whole message. After a failed read it offers no merge and no review.
pub fn unreviewed_message(pr: i64, hold: Option<&StopHold>, coverage: &str) -> String {
    let (coverage, remedy) = match hold {
        Some(StopHold::Refused(text)) => return text.clone(),
        Some(StopHold::Unread(_)) => (coverage.replacen("works.", "works", 1), ""),
        None => (coverage.to_string(), "; merge by hand or after a review"),
    };
    format!(
        "PR #{pr} is green but UNREVIEWED - {coverage}. Not mergeable by the autonomous path (DoneUnreviewed){remedy}."
    )
}

/// The Stop text of a turn with no signal. A refusal replaces the advice,
/// because its own text says how to wait. A failed read keeps it behind.
pub fn no_signal_text(hold: Option<StopHold>, advice: &str) -> String {
    match hold {
        Some(StopHold::Refused(text)) => text,
        hold => over_stop_reason(hold.as_ref().map(StopHold::text), advice.to_string()),
    }
}

/// `reason` behind the refusal, once.
pub fn over_stop_reason(refusal: Option<&str>, reason: String) -> String {
    match refusal {
        Some(refusal) if !reason.contains(refusal) => format!("{refusal} {reason}"),
        _ => reason,
    }
}

/// Why this attestation may not be recorded, or `None`.
pub fn emit_refusal(
    state: Result<Vec<Refusal>, Unread>,
    emit: &Emit<'_>,
    repo: &str,
    branch: &str,
) -> Option<String> {
    let standing = match state {
        Ok(mut standing) => {
            keep_record_holds(&mut standing);
            standing
        }
        Err(why) => {
            return Some(format!(
                "whether a review record on this branch was refused is unknown: {why}."
            ))
        }
    };
    if let Some(other) = standing.iter().find(|r| r.session != emit.session) {
        let what = other.refused.name();
        return Some(format!(
            "a permission check refused another session's {what} on {branch}, so only the user can allow a record from this session. {}",
            user_lift(repo, branch, what)
        ));
    }
    if emit.pass && standing.iter().any(|r| r.refused == Refused::Review) {
        return Some(format!(
            "a permission check refused this session's review of {branch}, so only the user can allow a pass. {}",
            user_lift(repo, branch, Refused::Review.name())
        ));
    }
    let refused = standing.iter().map(|r| r.at_ms).max()?;
    let read_again = emit.read_at_ms.is_some_and(|at| at > refused);
    (emit.pass && !read_again).then(|| {
        "a permission check refused this session's review record. Run fno do review read again at this head, review the diff, then record.".to_string()
    })
}

fn user_lift(repo: &str, branch: &str, what: &str) -> String {
    format!(
        "To have it allowed, ask the user: the lead files fno inbox outstanding ask \
--node <node> --subject '{}' --question-file <file> --scope internal --why \"<the \
check's reason>\". The question asks whether to allow the refused {what} on {branch}, \
and its frontmatter carries class law-change and why_user law-change. The user \
answers on the board or in chat. An answer that starts with Allow lifts it.",
        subject(repo, branch)
    )
}

/// The PR branch a review of this checkout belongs to. A reviewer worktree
/// sits on a branch of its own at the tip of the PR branch it tracks, so it
/// answers the upstream's name, the one GitHub reports. An author worktree
/// has commits ahead of its upstream, and a fresh one tracks the base: both
/// answer the local name. A detached HEAD answers none. The receipt and the
/// emit both take the branch from here, so they cannot disagree. The base is
/// read only for a checkout at the tip of an upstream with another name, so
/// an author emit, pushed or not, needs no network read.
pub fn pr_branch<E>(
    git: impl Fn(&[&str]) -> Option<String>,
    base_branch: impl FnOnce() -> Result<String, E>,
) -> Result<Option<String>, E> {
    let Some(local) = git(&["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| b != "HEAD") else {
        return Ok(None);
    };
    let upstream = git(&[
        "rev-parse",
        "--abbrev-ref",
        "--symbolic-full-name",
        "@{upstream}",
    ]);
    let Some((_, name)) = upstream.as_deref().and_then(|u| u.split_once('/')) else {
        return Ok(Some(local));
    };
    if name == local || git(&["rev-list", "--count", "@{upstream}..HEAD"]).as_deref() != Some("0") {
        return Ok(Some(local));
    }
    let base = base_branch()?;
    let base = base.strip_prefix("origin/").unwrap_or(&base);
    Ok(Some(if name == base {
        local
    } else {
        name.to_string()
    }))
}

/// The merge door's probe. An unreadable log is unknown, never clear.
pub(crate) fn probe(cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
    probe_with(
        &crate::loopcheck::default_global_events_path(),
        facts,
        |slug| pr_comments(cwd, slug, facts.number),
        crate::gh_login::current,
        |subject| allowed_at(cwd, subject),
    )
}

fn probe_with(
    journal: &Path,
    facts: &PrFacts,
    comments: impl FnOnce(&str) -> Result<Vec<Comment>, Unread>,
    login: impl FnOnce() -> Option<String>,
    allowed: impl Fn(&str) -> Result<Option<i64>, Unread>,
) -> ProbeOutcome {
    let Some(repo) = crate::merge_grant::qualified_repo_from_pr_url(&facts.url) else {
        return ProbeOutcome::Inconclusive(format!("{EVENT}: the PR URL named no repository"));
    };
    let repo = repo.to_lowercase();
    let branch = &facts.head_ref;
    let unknown = |why: Unread| ProbeOutcome::Inconclusive(format!("{EVENT}: unknown, {why}"));
    match standing_with(journal, &repo, branch, Some(&facts.head_sha), &allowed) {
        Ok(refusals) if refusals.is_empty() => {}
        Ok(refusals) => {
            let (what, again) = if refusals.iter().any(|r| r.refused == Refused::Review) {
                (Refused::Review, "")
            } else if refusals.iter().any(|r| r.refused == Refused::Merge) {
                // A refused merge lifts on the user's answer only, so the
                // record door's read-again hint would promise a lift that
                // never comes for the merge hold itself.
                (Refused::Merge, "")
            } else {
                (
                    Refused::Record,
                    " The refused session can run fno do review read again, review and record.",
                )
            };
            let what = what.name();
            return ProbeOutcome::Refused(format!(
                "{EVENT}: a permission check refused a {what} on {branch}.{again} {}",
                user_lift(&repo, branch, what)
            ));
        }
        Err(why) => return unknown(why),
    }
    match held_by_line(journal, &repo, facts, comments, login, allowed) {
        Ok(false) => ProbeOutcome::Clear,
        Ok(true) => ProbeOutcome::Refused(format!(
            "{EVENT}: a line on the PR says that a permission check refused a review or its record on {branch}, and this machine's log has no such refusal. Merge from the machine that refused it, or get the user's answer here. {}",
            user_lift(&repo, branch, Refused::Review.name())
        )),
        Err(why) => unknown(why),
    }
}

/// Whether a refusal line on the PR holds the merge. A line that names a
/// refusal of this machine's own log does not, because the log also knows
/// whether that one still stands. The body needs no author check, because the
/// door refuses an outside PR anyway. No text on the PR lifts a line, since
/// every agent can write there.
fn held_by_line(
    journal: &Path,
    repo: &str,
    facts: &PrFacts,
    comments: impl FnOnce(&str) -> Result<Vec<Comment>, Unread>,
    login: impl FnOnce() -> Option<String>,
    allowed: impl FnOnce(&str) -> Result<Option<i64>, Unread>,
) -> Result<bool, Unread> {
    let mut found = lines(facts.body.as_deref().unwrap_or_default());
    if facts.comments != Some(0) {
        let (_, slug) = repo.split_once('/').unwrap_or_default();
        let mut posted = comments(slug)?;
        posted.retain(|c| !c.lines().is_empty());
        if !posted.is_empty() {
            // Without our own login, every author's line counts.
            let ours = login();
            let ours = |c: &&Comment| {
                let author = c.user.as_ref().map(|user| user.login.as_str());
                ours.as_deref()
                    .is_none_or(|me| author.is_some_and(|a| a.eq_ignore_ascii_case(me)))
            };
            found.extend(posted.iter().filter(ours).flat_map(Comment::lines));
        }
    }
    if found.is_empty() {
        return Ok(false);
    }
    let own: Vec<String> = rows(journal, EVENT, repo, &facts.head_ref)?
        .into_iter()
        .map(|(_, data)| mark(repo, &facts.head_ref, &data.session_id.unwrap_or_default()))
        .collect();
    found.retain(|line| !own.contains(&line.mark));
    if found.is_empty() {
        return Ok(false);
    }
    let allowed = allowed(&subject(repo, &facts.head_ref))?;
    Ok(found
        .iter()
        .any(|line| allowed.is_none_or(|at| at <= line.at_ms)))
}

#[derive(Deserialize)]
struct Comment {
    body: Option<String>,
    user: Option<Author>,
}

#[derive(Deserialize)]
struct Author {
    login: String,
}

impl Comment {
    fn lines(&self) -> Vec<Line> {
        lines(self.body.as_deref().unwrap_or_default())
    }
}

/// Every comment of the PR, through the shared conditional read.
fn pr_comments(cwd: &Path, slug: &str, number: u64) -> Result<Vec<Comment>, Unread> {
    use crate::pr_status_facts::{GhProbe, RealGhProbe};
    let path = format!("repos/{slug}/issues/{number}/comments?per_page=100");
    let args = ["api", "--paginate", "--slurp", &path].map(str::to_string);
    let (ok, stdout, stderr) = RealGhProbe.run_gh(cwd, &args).map_err(Unread::Comments)?;
    if !ok {
        return Err(Unread::Comments(stderr.trim().to_string()));
    }
    let pages: Vec<Vec<Comment>> =
        serde_json::from_str(&stdout).map_err(|e| Unread::Comments(e.to_string()))?;
    Ok(pages.into_iter().flatten().collect())
}

/// How the line on a PR starts. It is public, so it names no session, no
/// machine and no reason. A line that is on a PR already must stay readable,
/// so this text does not change.
const PR_LINE: &str = "Review record refused: a permission check refused a review record for this branch. The merge waits until the refused session reviews the diff again, or a person allows the record.";

/// The same for a refused review, which the refused session cannot lift.
const PR_REVIEW_LINE: &str = "Review refused: a permission check refused a review of this branch. The merge waits until a person allows it.";

/// The same for a refused merge call. Public text: it says only that the
/// merge stays held until a person answers.
const PR_MERGE_LINE: &str = "Merge refused: a permission check refused a merge of this branch. The merge waits until a person allows it.";

/// A refusal line as read back from a PR.
struct Line {
    mark: String,
    /// 0 when the line gives no time: then any answer of the user lifts it.
    at_ms: i64,
}

/// Names one session's refusal on one branch without naming the session.
fn mark(repo: &str, branch: &str, session: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{repo}#{branch}#{session}"));
    format!("{digest:x}")[..12].to_string()
}

impl Refusal {
    /// The line this refusal leaves on its PR.
    pub(crate) fn pr_line(&self, repo: &str, branch: &str) -> String {
        let at = chrono::DateTime::from_timestamp_millis(self.at_ms).unwrap_or_default();
        let line = match self.refused {
            Refused::Record => PR_LINE,
            Refused::Review => PR_REVIEW_LINE,
            Refused::Merge => PR_MERGE_LINE,
        };
        format!(
            "{line} (ref {} {})",
            mark(repo, branch, &self.session),
            at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        )
    }
}

/// The refusal lines in a PR body or a comment. A quoted one does not start
/// its line, so it is none.
fn lines(text: &str) -> Vec<Line> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_end();
            line.strip_prefix(PR_LINE)
                .or_else(|| line.strip_prefix(PR_REVIEW_LINE))
                .or_else(|| line.strip_prefix(PR_MERGE_LINE))
        })
        .map(|rest| {
            let named = rest.trim().strip_prefix("(ref ");
            let named = named.and_then(|r| r.strip_suffix(')')?.split_once(' '));
            let (mark, at) = named.unwrap_or_default();
            Line {
                mark: mark.to_string(),
                at_ms: ms(at).unwrap_or_default(),
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "review_refusal_tests.rs"]
mod tests;
