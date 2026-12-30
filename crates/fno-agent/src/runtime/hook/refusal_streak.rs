//! `fno-agent hook posttooluse-bash` + the `refusal-streak` PreToolUse
//! guard: one refusal-streak ledger per session.
//!
//! A lead that hit a refused command retried it 35 times and mailed 53
//! near-identical status reports in one window (lead comparison 2026-10-03,
//! internal/fno/evals/leads/20261003-lead-comparison.md). The general rule
//! that evaluation asked for: count identical refusals per command shape,
//! and refuse the THIRD attempt with a pointer to park the action and file
//! or mail the blocker.
//!
//! Two halves share one ledger:
//!
//! - The PostToolUse recorder (`posttooluse-bash`) records every finished
//!   Bash call: a nonzero exit whose output digest matches the previous
//!   failure raises that shape's streak, a changed output restarts it at
//!   one, and a zero exit clears it.
//! - The PreToolUse guard (`refusal-streak` in the `pretooluse-bash`
//!   chain) refuses a command whose streak sits at the park threshold
//!   with the park receipt.
//!
//! The ledger is one JSON file per session under the space's
//! `refusal-streak/` directory, capped at 64 shapes with a 10-minute
//! entry TTL: a retry storm lands seconds apart, while a watcher re-armed
//! half an hour later starts fresh. Every read or write failure fails
//! open (allow), the recorder never blocks a finished call, and the post
//! side emits no event row because it runs on every Bash completion.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Identical failures that park the shape: the third unchanged attempt.
const PARK_THRESHOLD: u64 = 2;
/// Shapes one session tracks; the oldest entry by expiry is evicted.
const MAX_SHAPES: usize = 64;
/// A streak older than this reads as fresh: retry storms are seconds
/// apart, a watcher re-arm is tens of minutes apart.
const ENTRY_TTL_SECS: u64 = 600;
/// Failure-output bytes that feed the digest; refusal messages fit.
const OUTPUT_CAP: usize = 512;
/// Command-preview bytes kept in the entry for the park receipt.
const PREVIEW_CAP: usize = 160;

/// The post side: record one finished Bash call, never block, never fail.
pub fn run(_args: &[String]) -> i32 {
    let payload: Value = serde_json::from_str(super::read_stdin().trim()).unwrap_or(Value::Null);
    record(&payload);
    0
}

/// The PreToolUse half: a refusal when this exact shape sits parked. The
/// ledger gate runs first and costs nothing beyond a file read; `chosen`
/// opens SQLite on a mapped repo with no id, so it runs only once the gate
/// has already decided a refusal is owed.
pub(super) fn judge_pre(payload: &Value) -> Option<String> {
    let (cwd, session, command) = parts(payload)?;
    let key = shape_key(&cwd, &command);
    let (count, preview_text) = park_entry(&ledger_path(&cwd, &session), now_secs(), &key)?;
    let tracked = matches!(
        crate::backlog::tracking::chosen(&cwd),
        crate::backlog::tracking::Choice::On
    );
    Some(park_message(count, &preview_text, tracked))
}

/// A stop that returned `ask` leaves its shape and guards here. PostToolUse
/// fires only for a call that ran, so a later post for the same shape means
/// the person approved the prompt: `record` journals one `override` row per
/// guard. The count is what tells a guard it is in the way.
pub(super) fn note_asked(payload: &Value, guards: &[&str]) {
    let Some((cwd, session, command)) = parts(payload) else {
        return;
    };
    let path = asks_path(&session);
    let mut entries = load(&path);
    let now = now_secs();
    entries.retain(|_, e| AskEntry::read(e).is_some_and(|a| a.expires > now));
    entries.insert(
        ask_key(&command),
        json!({
            "guards": guards,
            "cwd": cwd.to_string_lossy(),
            "expires": now + ENTRY_TTL_SECS
        }),
    );
    save(&path, &entries);
}

/// Asks live under the spaces root, not a cwd's space: the approved call's
/// PostToolUse payload can carry a different cwd than the PreToolUse one
/// (a `cd` inside the command), and a cwd-derived space then misses the ask.
fn asks_path(session: &str) -> PathBuf {
    crate::paths::spaces_root()
        .join("guard-asks")
        .join(format!("{session}.json"))
}

/// The asked shape, keyed by session file and command alone for the same reason.
fn ask_key(command: &str) -> String {
    shape_key(Path::new(""), command)
}

/// The ask this finished call answered, removed from the file.
fn take_overrides(path: &Path, now: u64, key: &str) -> Option<AskEntry> {
    let mut entries = load(path);
    let entry = entries.remove(key)?;
    save(path, &entries);
    AskEntry::read(&entry).filter(|ask| ask.expires > now)
}

/// One asked shape in the ledger.
#[derive(serde::Deserialize)]
struct AskEntry {
    guards: Vec<String>,
    #[serde(default)]
    cwd: String,
    expires: u64,
}

impl AskEntry {
    fn read(entry: &Value) -> Option<Self> {
        serde_json::from_value(entry.clone()).ok()
    }
}

/// The post side against the resolved payload: bump, restart or clear the
/// shape's streak. Best-effort end to end; an unreadable payload records
/// nothing.
fn record(payload: &Value) {
    let Some((cwd, session, command)) = parts(payload) else {
        return;
    };
    let asks = asks_path(&session);
    if asks.exists() {
        if let Some(ask) = take_overrides(&asks, now_secs(), &ask_key(&command)) {
            let at = if ask.cwd.is_empty() {
                cwd.clone()
            } else {
                PathBuf::from(&ask.cwd)
            };
            for guard in &ask.guards {
                super::emit_guard_row(&at, guard, "Bash", "override");
            }
        }
    }
    let exit = payload
        .get("tool_response")
        .and_then(|r| r.get("exit_code").or_else(|| r.get("exitCode")))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let failed = exit != 0;
    let digest = if failed {
        output_digest(payload)
    } else {
        String::new()
    };
    let key = shape_key(&cwd, &command);
    record_at(
        &ledger_path(&cwd, &session),
        now_secs(),
        &key,
        failed,
        &digest,
        &preview(&command),
    );
}

/// Payload parts every half needs. A non-Bash tool, a blank command or an
/// absent cwd allows/records nothing (fail open).
fn parts(payload: &Value) -> Option<(PathBuf, String, String)> {
    if payload.get("tool_name").and_then(Value::as_str) != Some("Bash") {
        return None;
    }
    let cwd = payload
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .map(PathBuf::from)?;
    let command = payload
        .get("tool_input")
        .and_then(|ti| ti.get("command"))
        .and_then(Value::as_str)
        .filter(|c| !c.trim().is_empty())?
        .to_string();
    Some((cwd, session_id(payload), command))
}

/// The ledger file for one session. Session ids from the harness are
/// uuid-shaped; anything with characters outside the safe set collapses
/// to a digest so the path stays one file per session.
fn session_id(payload: &Value) -> String {
    let raw = payload
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let safe = !raw.is_empty() && raw.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if safe {
        raw.to_string()
    } else {
        format!("session-{}", digest_hex(raw.as_bytes())[..16].to_owned())
    }
}

/// The command shape: cwd plus the command with whitespace runs collapsed,
/// digested. A shape is what "identical retry" means.
fn shape_key(cwd: &Path, command: &str) -> String {
    let mut normalized = String::with_capacity(command.len());
    let mut in_space = false;
    for c in command.chars() {
        if c.is_whitespace() {
            in_space = true;
        } else {
            if in_space && !normalized.is_empty() {
                normalized.push(' ');
            }
            in_space = false;
            normalized.push(c);
        }
    }
    let mut material = cwd.to_string_lossy().into_owned();
    material.push('\u{1}');
    material.push_str(&normalized);
    digest_hex(material.as_bytes())
}

fn output_digest(payload: &Value) -> String {
    let response = payload.get("tool_response");
    let text: String = ["stderr", "output", "stdout"]
        .iter()
        .filter_map(|field| response.and_then(|r| r.get(*field)).and_then(Value::as_str))
        .collect::<Vec<&str>>()
        .join("\u{1}");
    let capped: String = text.chars().take(OUTPUT_CAP).collect();
    digest_hex(capped.as_bytes())
}

fn preview(command: &str) -> String {
    command.chars().take(PREVIEW_CAP).collect()
}

/// FNV-1a is overkill to depend on and blake3 is already in the tree: one
/// stable content digest for both the shape key and the output digest.
fn digest_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The ledger path for one session under the space the hooks key their
/// state off (`events_space`, so a pinned test sees a pinned space).
fn ledger_path(cwd: &Path, session: &str) -> PathBuf {
    super::events_space(cwd)
        .join("refusal-streak")
        .join(format!("{session}.json"))
}

fn load(path: &Path) -> BTreeMap<String, Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return BTreeMap::new();
    };
    value
        .get("entries")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default()
}

fn save(path: &Path, entries: &BTreeMap<String, Value>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let document = json!({"version": 1, "entries": entries});
    let body = document.to_string();
    // The pid in the tmp name keeps two concurrent recorders from writing
    // the same staging file; a leaked tmp is inert and the next save
    // reuses the name.
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, body.as_bytes()).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// One outcome against the ledger: a failure with the same digest and a
/// live entry raises the streak, a changed digest restarts it at one, a
/// success clears the shape. Saving also prunes expired entries and
/// evicts the oldest past the cap; an outcome that changes nothing skips
/// the write, so a clean session never touches the disk.
fn record_at(path: &Path, now: u64, key: &str, failed: bool, digest: &str, preview_text: &str) {
    let mut entries = load(path);
    let mut changed = failed;
    if failed {
        let old = entries.get(key);
        let live = old
            .and_then(|e| e.get("expires_at"))
            .and_then(Value::as_u64)
            .is_some_and(|expires| now < expires);
        let same = live
            && old
                .and_then(|e| e.get("digest"))
                .and_then(Value::as_str)
                .is_some_and(|d| d == digest);
        let count = if same {
            old.and_then(|e| e.get("count"))
                .and_then(Value::as_u64)
                .unwrap_or(1)
                + 1
        } else {
            1
        };
        entries.insert(
            key.to_string(),
            json!({
                "digest": digest,
                "count": count,
                "preview": preview_text,
                "expires_at": now.saturating_add(ENTRY_TTL_SECS),
            }),
        );
    } else {
        changed = entries.remove(key).is_some();
    }
    let before = entries.len();
    entries.retain(|_, e| {
        e.get("expires_at")
            .and_then(Value::as_u64)
            .is_some_and(|expires| now < expires)
    });
    if entries.len() != before {
        changed = true;
    }
    while entries.len() > MAX_SHAPES {
        let oldest = entries
            .iter()
            .min_by_key(|(_, e)| e.get("expires_at").and_then(Value::as_u64).unwrap_or(0))
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => {
                entries.remove(&k);
                changed = true;
            }
            None => break,
        }
    }
    if changed {
        save(path, &entries);
    }
}

/// The park verdict: a receipt when the shape's live streak sits at the
/// threshold, otherwise None. `tracked` names `fno backlog idea` only in a
/// project that chose tracking; the parking itself does not change.
/// `judge_pre` now calls `park_entry`/`park_message` directly so the
/// `tracked` read only runs once a refusal is owed; this wrapper stays for
/// the existing unit tests below, which exercise it as one call.
#[cfg(test)]
fn park_reason(path: &Path, now: u64, key: &str, tracked: bool) -> Option<String> {
    let (count, preview_text) = park_entry(path, now, key)?;
    Some(park_message(count, &preview_text, tracked))
}

/// The ledger gate alone: whether this shape sits parked, and if so, its
/// count and command preview. No tracking read - `judge_pre` computes
/// `tracked` only once this answers `Some`.
fn park_entry(path: &Path, now: u64, key: &str) -> Option<(u64, String)> {
    let entries = load(path);
    let entry = entries.get(key)?;
    let count = entry.get("count").and_then(Value::as_u64)?;
    let expires = entry.get("expires_at").and_then(Value::as_u64)?;
    if now >= expires || count < PARK_THRESHOLD {
        return None;
    }
    let preview_text = entry
        .get("preview")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some((count, preview_text))
}

fn park_message(count: u64, preview_text: &str, tracked: bool) -> String {
    let way_out = if tracked {
        "Park the action: file the blocker (`fno backlog idea \"<what is blocked and why>\"`) or mail your lead (`fno mail send <lead>`), then move to other work."
    } else {
        "Park the action: report the blocker to the user or mail your lead, then move to other work."
    };
    format!(
        "[fno refusal-streak] `{preview_text}` already failed with the identical result {count} times in this session; the third unchanged attempt is parked. Retrying it cannot succeed while the answer stays identical. {way_out} A changed command is judged fresh."
    )
}

#[cfg(test)]
#[path = "refusal_streak_tests.rs"]
mod tests;
