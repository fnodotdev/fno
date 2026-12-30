//! The per-row in-flight marks. Before a typed inject, the sender records
//! (session, row id, until) under the state root; a boundary lane that fires
//! while a mark is live stops at that row: its live copy is queued and not
//! yet in the transcript, so rendering or acking it now would show the mail
//! twice. One file per (session, row): two senders inside one window write
//! different files, so neither mark can erase the other's, and no send is
//! ever held back. The hold store is untouched: a mark names one row, never
//! the session, so a second sender's typed inject still reads as deliverable.

use serde_json::Value;
use std::path::PathBuf;

/// One window covers the stage-to-confirm span. The inject child's own
/// timeout is 60s, so a mark that outlives this belongs to a sender that
/// died mid-window; the expiry is what keeps the row deliverable.
const MARK_SECS: i64 = 120;

#[derive(serde::Serialize, serde::Deserialize)]
struct Mark {
    row: String,
    /// Epoch millis. Past this the mark is dead and the row renders.
    until_ms: i64,
}

/// The directory that holds `session`'s mark files, one per row, under the
/// same identity key the drain cursor uses. It sits beside the hold records,
/// like the parked payloads.
pub(crate) fn mark_dir(session: &str) -> PathBuf {
    let key = crate::spawn_context::session_identity_key(session);
    crate::state_layout::place_in(
        &crate::mail_hold::state_root(),
        "mail-hold",
        &format!("{key}.inflight"),
    )
}

fn mark_path(session: &str, row: &str) -> Option<PathBuf> {
    if session.is_empty() {
        return None;
    }
    // A row id is `fmail-` plus hex; only that shape may become a filename.
    if !(row.len() >= 2 && row.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')) {
        return None;
    }
    Some(mark_dir(session).join(format!("{row}.json")))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Record the row as in flight for `session`. True when written. A fresh
/// mark for a row already marked moves its end forward: the window covers
/// the leg now running, not the one that timed out.
pub(crate) fn mark(session: &str, row: &str) -> bool {
    let Some(path) = mark_path(session, row) else {
        return false;
    };
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let mark = Mark {
        row: row.to_string(),
        until_ms: now_ms() + MARK_SECS * 1000,
    };
    let Ok(mut text) = serde_json::to_string(&mark) else {
        return false;
    };
    text.push('\n');
    // Atomic write, the hold store's shape: a reader never sees a half file.
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text.as_bytes()).is_err() {
        return false;
    }
    std::fs::rename(&tmp, &path).is_ok()
}

/// Drop the row's mark: the leg provably did not take the mail, so the
/// staged copy renders at the next boundary. True when a mark was there.
pub(crate) fn unmark(session: &str, row: &str) -> bool {
    let Some(path) = mark_path(session, row) else {
        return false;
    };
    std::fs::remove_file(path).is_ok()
}

/// The first row of `rows` (bus order) whose id is in flight for `session`,
/// or None when no live mark names any of them. An expired mark is removed
/// here, so the sweep never grows without bound, and a dead sender's row
/// becomes renderable by the read that noticed.
pub(crate) fn first_marked(rows: &[&Value], session: &str) -> Option<usize> {
    let dir = mark_dir(session);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return None;
    };
    let now = now_ms();
    let mut live: std::collections::HashSet<String> = std::collections::HashSet::new();
    for entry in entries.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(mark) = serde_json::from_str::<Mark>(&text) else {
            continue;
        };
        if mark.until_ms > now {
            live.insert(mark.row);
        } else {
            std::fs::remove_file(entry.path()).ok();
        }
    }
    if live.is_empty() {
        return None;
    }
    rows.iter()
        .position(|m| live.contains(crate::bus_read::str_field(m, "id")))
}

/// The rows of `session` a release typed without proof they landed. No end:
/// a lane never types such a row again; an ack or the transcript clears it.
fn typed_dir(session: &str) -> PathBuf {
    let key = crate::spawn_context::session_identity_key(session);
    crate::state_layout::place_in(
        &crate::mail_hold::state_root(),
        "mail-hold",
        &format!("{key}.typed"),
    )
}

/// Record `row` as typed into `session`. True when written.
pub(crate) fn park(session: &str, row: &str) -> bool {
    let plain = row.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if session.is_empty() || row.is_empty() || !plain {
        return false;
    }
    let dir = typed_dir(session);
    std::fs::create_dir_all(&dir).is_ok() && std::fs::write(dir.join(row), "").is_ok()
}

pub(crate) fn unpark(session: &str, row: &str) -> bool {
    std::fs::remove_file(typed_dir(session).join(row)).is_ok()
}

pub(crate) fn parked(session: &str) -> std::collections::HashSet<String> {
    let Ok(entries) = std::fs::read_dir(typed_dir(session)) else {
        return Default::default();
    };
    entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect()
}
