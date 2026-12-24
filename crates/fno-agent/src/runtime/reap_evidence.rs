//! What a row's transcript says about it, read at the two ends the reaper
//! needs. The head names the skill: a `/fno:<skill>` call marks a skill
//! session, and a transcript with none is a brainstorm (law d-defa43c7). The
//! tail names the end: a `<promise>` with no newer user turn marks the work
//! done.

use std::path::{Path, PathBuf};

use crate::session_truth::{
    classify_tail, injected_record_text, record_parser, tail_records, STALLED_AFTER_S,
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

/// The newest transcript's tail classification (`classify_tail`'s word:
/// `"done"`, `"your-move"`, `"working"`, ...), read off the LAST non-injected
/// user/assistant record. `None` when the harness has no parser or no
/// transcript resolved. `tail_done`/`waiting_on_user` are single-question
/// wrappers for tests; a caller that needs both answers for the same row
/// (the sweep) calls this once instead of parsing the tail twice.
pub(crate) fn tail_signal(paths: Option<&[PathBuf]>, harness: &str) -> Option<String> {
    let parse = record_parser(harness)?;
    let path = paths.and_then(newest)?;
    let records = tail_records(&path, TAIL_RECORDS, parse).ok()?;
    records
        .iter()
        .rev()
        .filter(|r| !(r.role == "user" && injected_record_text(&r.text)))
        .find(|r| matches!(r.role.as_str(), "user" | "assistant"))
        .map(|r| classify_tail(Some(&r.role), &r.text, None, STALLED_AFTER_S))
}

/// Does the newest transcript end in a promise with no user turn after it?
pub(crate) fn tail_done(paths: Option<&[PathBuf]>, harness: &str) -> bool {
    tail_signal(paths, harness).as_deref() == Some("done")
}

/// Does the newest transcript end in a pending question to the user - the
/// same `your-move` signal every other display surface already reads
/// (`classify_tail`, `session_truth.rs`) - with no newer user turn after it?
/// A row this answers `true` for is kept whatever its self-reported done
/// state, because that state is exactly what the question contradicts.
pub(crate) fn waiting_on_user(paths: Option<&[PathBuf]>, harness: &str) -> bool {
    tail_signal(paths, harness).as_deref() == Some("your-move")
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
