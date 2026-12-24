//! What a row's transcript says about it, read at the two ends the reaper
//! needs. The head names the skill: a `/fno:<skill>` call marks a skill
//! session, and a transcript with none is a brainstorm (law d-defa43c7). The
//! tail names the end: a `<promise>` with no newer user turn marks the work
//! done.

use std::path::{Path, PathBuf};

use crate::session_truth::{
    classify_tail, injected_record_text, record_parser, tail_records, watching_reason_person_re,
    STALLED_AFTER_S,
};

pub(crate) fn reported_done(row: &crate::state::RegistryEntry, now_secs: u64) -> bool {
    row.inside_leg
        .as_ref()
        .and_then(|leg| serde_json::to_value(leg).ok())
        .is_some_and(|leg| crate::registry_read::inside_leg_state(&leg, now_secs) == Some("done"))
}

/// How many trailing records the tail read folds.
const TAIL_RECORDS: usize = 40;

/// Did the session run an fno skill? `None` when the store holds no
/// transcript for it, so there is nothing to read.
pub(crate) fn fno_skill(paths: Option<&[PathBuf]>) -> Option<bool> {
    let paths = paths.filter(|p| !p.is_empty())?;
    Some(
        paths
            .iter()
            .any(|p| crate::session_backfill::bg_fno_invocation_in(p)),
    )
}

/// The newest transcript's last non-injected user/assistant record: its
/// raw text, and `classify_tail`'s word for it.
pub(crate) struct TailFinding {
    pub text: String,
    pub word: String,
}

/// `classify_tail`'s word (`"done"`, `"your-move"`, `"watching"`, ...) for
/// the newest transcript's last non-injected user/assistant record, with
/// its raw text alongside for a caller that needs to look past the word
/// (`finding_waits_on_user`'s reason check). `None` when the harness has no
/// parser or no transcript resolved. The age passed to `classify_tail` is
/// always `None`, by construction: this answers "what does the text
/// itself say", never "is the row stale", so a question or a watching tag
/// reads the same whether the row is a minute or a day idle. The sweep
/// reads this once per row and derives every tail-text question
/// (`tail_done`, `waiting_on_user`) from it, rather than parsing the same
/// tail once per question.
pub(crate) fn tail_finding(paths: Option<&[PathBuf]>, harness: &str) -> Option<TailFinding> {
    let parse = record_parser(harness)?;
    let path = paths.and_then(newest)?;
    let records = tail_records(&path, TAIL_RECORDS, parse).ok()?;
    let r = records
        .iter()
        .rev()
        .filter(|r| !(r.role == "user" && injected_record_text(&r.text)))
        .find(|r| matches!(r.role.as_str(), "user" | "assistant"))?;
    let word = classify_tail(Some(&r.role), &r.text, None, STALLED_AFTER_S);
    Some(TailFinding {
        text: r.text.clone(),
        word,
    })
}

/// Does this finding read as a pending question to the user - a syntactic
/// question (`"your-move"`), or a `<watching reason="person">` tag (the
/// target skill's own "waits on a human" marker)? The only other watching
/// reasons (`ci`, `review`, `merge_slot`, `outside_hold`) name an async
/// check a harness-tracked watcher re-invokes on its own; they are not this
/// question.
pub(crate) fn finding_waits_on_user(finding: &TailFinding) -> bool {
    finding.word == "your-move"
        || (finding.word == "watching" && watching_reason_person_re().is_match(&finding.text))
}

fn newest(paths: &[PathBuf]) -> Option<PathBuf> {
    paths.iter().max_by_key(|p| mtime(p)).cloned()
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
#[path = "reap_evidence_tests.rs"]
mod tests;
