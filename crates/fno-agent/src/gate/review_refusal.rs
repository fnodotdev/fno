//! A review record that the harness's permission check refused.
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
//! lifts nothing.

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
}

/// One refusal that stands: the refused session and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub session: String,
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
}

#[derive(Deserialize)]
struct Ruling {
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
    allowed_in(&bytes)
}

fn allowed_in(payload: &[u8]) -> Result<Option<i64>, Unread> {
    let rulings: Rulings =
        serde_json::from_slice(payload).map_err(|e| Unread::Decisions(e.to_string()))?;
    if rulings.damaged > 0 {
        return Err(Unread::Decisions("damaged rows".into()));
    }
    // The newest answer decides, so a later "keep it refused" ends an allow.
    let newest = rulings
        .decisions
        .iter()
        .filter(|r| r.lane.as_deref() == Some("user") && r.proven != Some(false))
        .filter(|r| matches!(r.lifecycle.as_deref(), None | Some("live" | "unscoped")))
        .filter_map(|r| Some((ms(r.ts.as_deref()?)?, r.decision.as_deref()?)))
        .max_by_key(|(at, _)| *at);
    Ok(newest
        .filter(|(_, answer)| {
            let word = answer.trim_start();
            let end = word.find(|c: char| !c.is_alphanumeric());
            word[..end.unwrap_or(word.len())].eq_ignore_ascii_case("allow")
        })
        .map(|(at, _)| at))
}

/// The refusals that stand on `branch`, one per refused session. With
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
        match found.iter_mut().find(|r| r.session == session) {
            Some(seen) => seen.at_ms = seen.at_ms.max(at_ms),
            None => found.push(Refusal { session, at_ms }),
        }
    }
    if found.is_empty() {
        return Ok(found);
    }
    let mut passes = rows(journal, "review_attestation", repo, branch)?;
    passes.retain(|(_, data)| data.verdict.as_deref() == Some("pass"));
    let allowed = allowed(&subject(repo, branch))?;
    found.retain(|refusal| {
        let answered = passes.iter().any(|(at, data)| {
            if *at > refusal.at_ms {
                !refusal.session.is_empty()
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

/// Why this attestation may not be recorded, or `None`.
pub fn emit_refusal(
    state: Result<Vec<Refusal>, Unread>,
    emit: &Emit<'_>,
    repo: &str,
    branch: &str,
) -> Option<String> {
    let standing = match state {
        Ok(standing) => standing,
        Err(why) => {
            return Some(format!(
                "whether a review record on this branch was refused is unknown: {why}."
            ))
        }
    };
    if standing.iter().any(|r| r.session != emit.session) {
        return Some(format!(
            "a permission check refused another session's review record on {branch}, so only the user can allow one from this session. {}",
            user_lift(repo, branch)
        ));
    }
    let refused = standing.iter().map(|r| r.at_ms).max()?;
    let read_again = emit.read_at_ms.is_some_and(|at| at > refused);
    (emit.pass && !read_again).then(|| {
        "a permission check refused this session's review record. Run fno do review read again at this head, review the diff, then record.".to_string()
    })
}

fn user_lift(repo: &str, branch: &str) -> String {
    format!(
        "To have it allowed, ask the user: the lead files fno inbox outstanding ask \"Allow the refused review record on {branch}?\" --subject '{}' --option \"Allow the record\" --option \"Keep it refused\" --scope internal --why \"<the check's reason>\". The user answers on the board or in chat. An answer that starts with Allow lifts it.",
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
    let Some(repo) = crate::merge_grant::qualified_repo_from_pr_url(&facts.url) else {
        return ProbeOutcome::Inconclusive(format!("{EVENT}: the PR URL named no repository"));
    };
    let repo = repo.to_lowercase();
    let journal = crate::loopcheck::default_global_events_path();
    match standing(&journal, cwd, &repo, &facts.head_ref, Some(&facts.head_sha)) {
        Ok(refusals) if refusals.is_empty() => ProbeOutcome::Clear,
        Ok(_) => ProbeOutcome::Refused(format!(
            "{EVENT}: a permission check refused a review record on {}. The refused session can run fno do review read again, review and record. {}",
            facts.head_ref,
            user_lift(&repo, &facts.head_ref)
        )),
        Err(why) => ProbeOutcome::Inconclusive(format!("{EVENT}: unknown, {why}")),
    }
}

/// The line a PR carries. It is public, so it names no session and quotes no
/// reason.
pub(crate) const PR_LINE: &str = "Review record refused: a permission check refused a review record for this branch. The merge waits until the refused session reviews the diff again, or a person allows the record.";

#[cfg(test)]
#[path = "review_refusal_tests.rs"]
mod tests;
