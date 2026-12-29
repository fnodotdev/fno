//! The claude sessions store, read as indexes: the socket index the
//! liveness ladder's socket rung pays one walk for, and the single-scan
//! liveness reads built on it.

use crate::claude_ask::ClaudeHome;
use crate::client_commands::{row_liveness_with_indexed, RowLiveness};
use crate::truth_probe::family1_truth_state;
use serde_json::Value;

/// Silence on every rung is `Unknown`. The ladder NEVER returns `Dead`: only
/// a positive death proof may, and absence never is one. A missing or
/// unreadable transcript falls through the third rung and lands `Unknown`.
///
/// Resume keeps its own inline copy of rungs 1 and 3 because it must also
/// read the truth VALUE (`done`/`stalled` route the relaunch arm, which the
/// verdict type has no room for); its behavior is pinned identical by tests,
/// except that the ladder's rung 3 is silent on an exit-proven row.
pub fn row_liveness(entry: &crate::state::RegistryEntry, claude_home: &ClaudeHome) -> RowLiveness {
    let sockets = sessions_socket_index(claude_home);
    row_liveness_indexed(entry, &sockets)
}

/// One scan of claude's session records: `jobId -> messagingSocketPath` for
/// every live-shaped bg session file, first-sorted-wins (the same pick
/// `locate_session` makes). The socket rung's cost is this walk, so a sweep
/// probing N rows pays it once, not N times.
pub fn sessions_socket_index(
    claude_home: &ClaudeHome,
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    for path in claude_home.session_records() {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if v.get("kind").and_then(Value::as_str) != Some("bg") {
            continue;
        }
        let (Some(job), Some(sock)) = (
            v.get("jobId").and_then(Value::as_str),
            v.get("messagingSocketPath").and_then(Value::as_str),
        ) else {
            continue;
        };
        if job.is_empty() || sock.is_empty() || out.contains_key(job) {
            continue;
        }
        out.insert(job.to_string(), sock.to_string());
    }
    out
}

/// [`row_liveness`] against a prebuilt [`sessions_socket_index`] - the form
/// a sweep uses, so N probed rows cost one dir scan. The truth read is the
/// production one.
pub(crate) fn row_liveness_indexed(
    entry: &crate::state::RegistryEntry,
    sockets: &std::collections::HashMap<String, String>,
) -> RowLiveness {
    row_liveness_with_indexed(entry, sockets, None, family1_truth_state)
}

static RECORD_DIRS: crate::stamp_cache::StampCache<Vec<std::path::PathBuf>> =
    crate::stamp_cache::StampCache::new();

/// The `<pid>.json` records of one sessions dir, sorted. The dir holds them
/// beside session transcripts (measured 2026-09-21: 12,851 .md files beside
/// 22 records), and the holder check runs per registry row, so the listing
/// is cached by dir mtime and filtered before any path is built.
fn record_paths(dir: &std::path::Path) -> Option<Vec<std::path::PathBuf>> {
    let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.ends_with(".json")))
        .map(|e| e.path())
        .collect();
    paths.sort();
    Some(paths)
}

/// One `<pid>.json` session record read at the parse boundary: only the
/// fields the holder and flip readers need, unknown fields ignored.
/// `procStart`, `kind` and `jobId` stay [`serde_json::Value`] on purpose: a
/// record whose field carries an unexpected type still counts (read with
/// `as_str`: held with job `?`, or unverified), so a live holder is never
/// hidden by a writer-side shape change.
#[derive(serde::Deserialize)]
struct SessionRecord {
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    pid: Option<u64>,
    #[serde(rename = "procStart")]
    proc_start: Option<serde_json::Value>,
    #[serde(rename = "kind")]
    kind: Option<serde_json::Value>,
    #[serde(rename = "jobId")]
    job_id: Option<serde_json::Value>,
}

/// Which live claude process holds `session_id`, read from claude's own
/// per-process records (one `<pid>.json` per running process under each
/// root's sessions dir, removed on clean exit). `create_ms` answers the
/// pid's epoch create time, so a record's
/// `procStart` proves the incarnation: a pid whose create time disagrees
/// with the record is a recycle, and a pid with no create time is a crash
/// leftover. Both are skipped, never named as the holder.
pub(crate) fn session_record_holder(
    dirs: &[std::path::PathBuf],
    session_id: &str,
    create_ms: &dyn Fn(u32) -> Option<i64>,
) -> crate::pane_stop::SessionHolder {
    use crate::pane_stop::SessionHolder;
    if session_id.is_empty() {
        return SessionHolder::Unmeasured("row carries no claude session id".into());
    }
    let short = session_id.chars().take(8).collect::<String>();
    let mut verified: Vec<u32> = Vec::new();
    let mut verified_interactive: Option<u32> = None;
    let mut verified_bg: Option<(String, u32)> = None;
    let mut unverified: Option<(u32, String)> = None;
    let mut dirs_read = 0usize;
    let mut first_dir = String::new();
    for dir in dirs {
        if first_dir.is_empty() {
            first_dir = dir.display().to_string();
        }
        let Some(paths) = RECORD_DIRS.get_or_read(dir, record_paths) else {
            continue;
        };
        dirs_read += 1;
        for path in paths {
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(rec) = serde_json::from_str::<SessionRecord>(&raw) else {
                continue;
            };
            if rec.session_id.as_deref() != Some(session_id) {
                continue;
            }
            let Some(pid_val) = rec.pid else {
                continue;
            };
            if pid_val == 0 || pid_val == 1 || pid_val > i32::MAX as u64 {
                continue;
            }
            let pid = pid_val as u32;
            match proc_start_check(
                rec.proc_start.as_ref().and_then(Value::as_str),
                pid,
                create_ms,
            ) {
                ProcStartCheck::Gone => continue, // the process is gone: a crash leftover
                ProcStartCheck::Missing => {
                    unverified.get_or_insert((pid, "(missing)".into()));
                }
                ProcStartCheck::Verified => {
                    if !verified.contains(&pid) {
                        verified.push(pid);
                    }
                    if rec.kind.as_ref().and_then(Value::as_str) == Some("interactive") {
                        verified_interactive.get_or_insert(pid);
                    } else if verified_bg.is_none() {
                        let job = rec
                            .job_id
                            .as_ref()
                            .and_then(Value::as_str)
                            .unwrap_or("?")
                            .to_string();
                        verified_bg = Some((job, pid));
                    }
                }
                // The pid slot changed hands since the record: a recycled
                // pid is never the holder.
                ProcStartCheck::Recycled => {}
                ProcStartCheck::Unparsable(raw_start) => {
                    unverified.get_or_insert((pid, raw_start));
                }
            }
        }
    }
    if verified.len() >= 2 {
        let names = verified
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return SessionHolder::Held {
            pid: None,
            proven: true,
            why: format!("pids {names} both hold claude session {short}"),
        };
    }
    if let Some(pid) = verified_interactive {
        return SessionHolder::Held {
            pid: Some(pid),
            proven: true,
            why: format!(
                "pid {pid} holds claude session {short} (interactive record, start time matches)"
            ),
        };
    }
    if let Some((job, pid)) = verified_bg {
        return SessionHolder::Held {
            pid: None,
            proven: true,
            why: format!(
                "claude bg job {job} (pid {pid}) holds session {short}; a bg job stops through claude, not a signal"
            ),
        };
    }
    if let Some((pid, raw_start)) = unverified {
        return SessionHolder::Unmeasured(format!(
            "pid {pid} records session {short} but its procStart {raw_start:?} does not parse; \
             refusing to name an unverified holder"
        ));
    }
    if dirs_read == 0 {
        return SessionHolder::Unmeasured(format!("claude sessions dir unreadable: {first_dir}"));
    }
    SessionHolder::NotHeld(format!(
        "no live claude process records session {short} ({dirs_read} record dir{} read)",
        if dirs_read == 1 { "" } else { "s" }
    ))
}

/// One record's `procStart` checked against the pid's real create time:
/// the incarnation check [`session_record_holder`] and
/// [`session_record_flip`] share, so a recycled pid reads the same way to
/// both.
enum ProcStartCheck {
    /// The record's `procStart` matches the pid's create time.
    Verified,
    /// The pid slot changed hands since the record was written.
    Recycled,
    /// The pid has no create time: a crash leftover.
    Gone,
    /// The record carries no `procStart` at all.
    Missing,
    /// The record's `procStart` does not parse.
    Unparsable(String),
}

fn proc_start_check(
    proc_start: Option<&str>,
    pid: u32,
    create_ms: &dyn Fn(u32) -> Option<i64>,
) -> ProcStartCheck {
    let Some(ms) = create_ms(pid) else {
        return ProcStartCheck::Gone;
    };
    let Some(raw_start) = proc_start else {
        return ProcStartCheck::Missing;
    };
    // claude space-pads single-digit days ("Sep  1"); collapse the
    // runs so one format parses both shapes.
    let collapsed = raw_start.split_whitespace().collect::<Vec<_>>().join(" ");
    match chrono::NaiveDateTime::parse_from_str(&collapsed, "%a %b %d %H:%M:%S %Y") {
        Ok(start) => {
            let record_s = start.and_utc().timestamp();
            if (ms / 1000 - record_s).abs() <= 1 {
                ProcStartCheck::Verified
            } else {
                ProcStartCheck::Recycled
            }
        }
        Err(_) => ProcStartCheck::Unparsable(raw_start.to_string()),
    }
}

/// The record answer one tracked pid gives a bare-`/clear` confirm that
/// polls for its session id to roll over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PidSession {
    /// The record now names a session id other than the arming one.
    Flipped(String),
    /// The record still names the arming session id.
    Unchanged,
    /// The pid slot changed hands, so the record cannot be trusted.
    Recycled,
    /// The record cannot answer: unreadable dir, gone pid, bad `procStart`.
    Unmeasured(String),
}

/// What the record of one tracked pid names now: the succession answer a
/// bare-`/clear` confirm polls for. The pid arrives holder-verified from
/// the arming read, so the record's own pid value matching it carries the
/// pid-range check. Only a record whose `procStart` still matches the
/// pid's create time may flip; a recycled pid reads
/// [`PidSession::Recycled`] and never flips. Record content is re-read
/// per call, so an in-place sessionId rewrite (the measured flip shape)
/// is visible despite the cached path list.
pub(crate) fn session_record_flip(
    dirs: &[std::path::PathBuf],
    pid: u32,
    known_session: &str,
    create_ms: &dyn Fn(u32) -> Option<i64>,
) -> PidSession {
    let mut dirs_read = 0usize;
    for dir in dirs {
        let Some(paths) = RECORD_DIRS.get_or_read(dir, record_paths) else {
            continue;
        };
        dirs_read += 1;
        for path in paths {
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(rec) = serde_json::from_str::<SessionRecord>(&raw) else {
                continue;
            };
            if rec.pid != Some(pid as u64) {
                continue;
            }
            return match proc_start_check(
                rec.proc_start.as_ref().and_then(Value::as_str),
                pid,
                create_ms,
            ) {
                ProcStartCheck::Verified => {
                    let Some(named) = rec.session_id.as_deref() else {
                        return PidSession::Unmeasured(format!(
                            "record of pid {pid} names no session id"
                        ));
                    };
                    if named == known_session {
                        PidSession::Unchanged
                    } else {
                        PidSession::Flipped(named.to_string())
                    }
                }
                ProcStartCheck::Recycled => PidSession::Recycled,
                ProcStartCheck::Gone => {
                    PidSession::Unmeasured(format!("pid {pid} create time unreadable"))
                }
                ProcStartCheck::Missing => {
                    PidSession::Unmeasured(format!("record of pid {pid} carries no procStart"))
                }
                ProcStartCheck::Unparsable(raw_start) => PidSession::Unmeasured(format!(
                    "record of pid {pid} procStart {raw_start:?} does not parse"
                )),
            };
        }
    }
    if dirs_read == 0 {
        return PidSession::Unmeasured("no sessions dir readable".into());
    }
    PidSession::Unchanged
}

/// The `reentry-plan holder <session-id>...` action body: one holder read
/// per id over the ambient record dirs, one JSON object on stdout keyed by
/// session id. Exit 0 whenever it printed; the caller reads `held`, never
/// the exit code.
pub fn run_holder_action(session_ids: &[String]) -> i32 {
    let dirs = ClaudeHome::from_env().sessions_dirs();
    let mut out = serde_json::Map::new();
    for sid in session_ids {
        let answer = session_record_holder(&dirs, sid, &|pid| {
            crate::claims::process_create_time_ms(pid as i32)
        });
        out.insert(sid.clone(), holder_json(&answer));
    }
    println!("{}", Value::Object(out));
    0
}

/// The wire shape one holder read prints: `held` maps Held|NotHeld|Unmeasured
/// to true|false|null, `proven` rides only a verified match, and `pid` is
/// named when the read knows one. Pure so tests pin it without a filesystem.
fn holder_json(holder: &crate::pane_stop::SessionHolder) -> Value {
    let (held, proven, pid, why) = match holder {
        crate::pane_stop::SessionHolder::Held { pid, proven, why } => (
            Value::from(true),
            Value::from(*proven),
            pid.map(|p| Value::from(p)).unwrap_or(Value::Null),
            Value::from(why.as_str()),
        ),
        crate::pane_stop::SessionHolder::NotHeld(why) => (
            Value::from(false),
            Value::from(false),
            Value::Null,
            Value::from(why.as_str()),
        ),
        crate::pane_stop::SessionHolder::Unmeasured(why) => (
            Value::Null,
            Value::from(false),
            Value::Null,
            Value::from(why.as_str()),
        ),
    };
    serde_json::json!({"held": held, "proven": proven, "pid": pid, "why": why})
}

#[cfg(test)]
#[path = "claude_sessions_tests.rs"]
mod tests;
