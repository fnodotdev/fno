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
/// transcript resolved. The sweep reads this once per row and compares the
/// word for both `tail_done` ("done") and `waiting_on_user` ("your-move"),
/// rather than parsing the same tail twice for two separate yes/no calls.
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

fn newest(paths: &[PathBuf]) -> Option<PathBuf> {
    paths.iter().max_by_key(|p| mtime(p)).cloned()
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
#[path = "reap_evidence_tests.rs"]
mod tests;
