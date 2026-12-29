//! Transcript-location + detach-sentinel primitives shared by the live-inject
//! transport (`crates/fno-agent/src/runtime/mail_inject.rs`).
//!
//! G1 substrate (epic, node). This file originally also carried
//! the drive primitive itself (`control.sock op:'reply' {short,text,auth}`,
//! confirmed by a new assistant transcript turn) -- superseded, and removed as
//! dead code, by node : the live transport is the bracketed-paste +
//! wire-level-CR inject in `mail_inject.rs` (`inject_with_submit` /
//! `confirm_content_after`), which confirms by CONTENT rather than by
//! assistant-turn role, and whose `<fno_mail>` envelope is rendered
//! Python-side rather than by this crate's `FnoMail`/`wrap_fno_mail`. Nothing
//! outside this file's own tests called `inject_reply` or `drive_and_confirm`
//! any more; a working-looking second implementation of the inject path is
//! exactly the N-reachable-paths trap the pitfalls corpus warns about, so it
//! is gone rather than kept as an unreachable "just in case".
//!
//! What remains is genuinely shared:
//!   - transcript lookup by full `session_uuid`, globbed across project dirs
//!     (mirrors `cli/src/fno/doctor.py` `_find_transcript_for`), sidestepping
//!     the lossy cwd-encoding;
//!   - the detach-sentinel guard (`[corroborated]`): injecting either sentinel
//!     would tear the session off the daemon, so any inject path refuses text
//!     containing one before writing a byte.
//!
//! Addressing keys on the FULL `session_uuid`; `short` is a wire-derived value
//! (`sessionId.split('-')[0]`) used only at the `control.sock` boundary.

use std::path::{Path, PathBuf};

/// Detach sentinels Claude's client uses to pull a session off the daemon.
/// Injecting either would detach the session, so an inject path refuses any
/// text containing one. `[corroborated]`
pub const DETACH_SENTINELS: [&str; 2] = ["\x1b_cc-daemon-detach\x1b\\", "\x1b_cc-detach-msg;"];

/// Env override for the Claude projects (transcript) base dir (tests). When
/// unset, `$HOME/.claude/projects`.
pub const PROJECTS_DIR_ENV: &str = "FNO_CLAUDE_PROJECTS_DIR";

/// What can go wrong driving a turn.
#[derive(Debug)]
pub enum DriveError {
    /// The text contains a detach sentinel; refused before any write.
    UnsafeText,
    /// An I/O error (socket write, transcript read).
    Io(String),
}

impl std::fmt::Display for DriveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DriveError::UnsafeText => write!(f, "refused: text contains a detach sentinel"),
            DriveError::Io(s) => write!(f, "io error: {s}"),
        }
    }
}

impl std::error::Error for DriveError {}

/// The Claude config root a spawn would otherwise run against:
/// `CLAUDE_CONFIG_DIR`, else `$HOME/.claude`. Reads Claude Code's OWN config
/// location (the allowlisted read this file exists for); fno's own state
/// never lands here. `None` when even `$HOME` is unreadable.
pub fn ambient_claude_config_root() -> Option<PathBuf> {
    if let Some(cfg) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(cfg));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude"))
}

/// The Claude projects (transcript) base dir.
pub fn claude_projects_dir() -> PathBuf {
    if let Some(v) = std::env::var_os(PROJECTS_DIR_ENV) {
        return PathBuf::from(v);
    }
    if let Some(v) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return PathBuf::from(v).join("projects");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".claude").join("projects")
}

/// Locate a session's transcript JSONL by its full uuid, across all project dirs.
/// Mirrors `doctor.py`: the filename is the uuid, so we never need the lossy
/// cwd-encoding. Returns `None` for a malformed uuid or when no transcript exists.
pub fn find_transcript(session_uuid: &str) -> Option<PathBuf> {
    find_transcript_in(&claude_projects_dir(), session_uuid)
}

/// The projects bases a transcript scan reads: the ambient root, plus the
/// evals sandbox when it exists (a sealed eval worker pins it). The
/// `PROJECTS_DIR_ENV` override replaces the list entirely, the same way it
/// replaces [`claude_projects_dir`], so a caller pointing the base at a
/// fixture never picks up an ambient sibling.
pub fn claude_projects_dirs() -> Vec<PathBuf> {
    if std::env::var_os(PROJECTS_DIR_ENV).is_some() {
        return vec![claude_projects_dir()];
    }
    let mut dirs = vec![claude_projects_dir()];
    if let Some(dir) = crate::spawn_seam::evals_claude_config_dir() {
        let projects = dir.join("projects");
        if projects.is_dir() {
            dirs.push(projects);
        }
    }
    dirs
}

/// Same discovery under the isolated account's config dir: a row the roster
/// read from a `[[accounts.records]]` root keeps its transcripts under that
/// root, so the ambient scan would miss it. `None` or an unknown account id
/// yields `None` (the caller falls back to the ambient scan).
pub fn find_transcript_for_account(session_uuid: &str, account: Option<&str>) -> Option<PathBuf> {
    let id = account?;
    let (_, dir) = crate::claude_roster::isolated_account_dirs()
        .into_iter()
        .find(|(aid, _)| aid == id)?;
    find_transcript_in(&dir.join("projects"), session_uuid)
}

/// The transcript under the ambient root, else under any isolated account's
/// config dir: a worker on an isolated account never writes to the ambient one.
pub fn find_transcript_any_root(session_uuid: &str) -> Option<PathBuf> {
    find_transcript(session_uuid).or_else(|| {
        crate::claude_roster::isolated_account_dirs()
            .into_iter()
            .find_map(|(_, dir)| find_transcript_in(&dir.join("projects"), session_uuid))
    })
}

/// Same discovery under an explicit projects base, for callers that resolve
/// the root themselves (tests, or the cap actor's injected scan).
pub fn find_transcript_in(base: &Path, session_uuid: &str) -> Option<PathBuf> {
    if !fno_mail::session::is_uuid_shape(session_uuid) {
        return None;
    }
    let entries = std::fs::read_dir(base).ok()?;
    for entry in entries.flatten() {
        let candidate = entry.path().join(format!("{session_uuid}.jsonl"));
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

#[derive(serde::Deserialize)]
struct TitleRow {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "customTitle")]
    custom_title: Option<String>,
}

/// The newest `custom-title` on a transcript, which is what claude shows as
/// the session name, or `None` when it has none or is unreadable.
pub(crate) fn newest_custom_title(path: &Path) -> Option<String> {
    use std::io::BufRead;
    let reader = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut title = None;
    for line in reader.lines().map_while(Result::ok) {
        if !line.contains("\"custom-title\"") {
            continue;
        }
        let Ok(row) = serde_json::from_str::<TitleRow>(&line) else {
            continue;
        };
        if row.kind == "custom-title" {
            if let Some(text) = row.custom_title.filter(|t| !t.is_empty()) {
                title = Some(text);
            }
        }
    }
    title
}

/// True if `text` contains any detach sentinel.
pub fn contains_detach_sentinel(text: &str) -> bool {
    DETACH_SENTINELS.iter().any(|s| text.contains(s))
}

/// Current byte length of `path` (the baseline to read new transcript lines from),
/// or 0 if absent/unreadable.
pub fn transcript_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

#[cfg(test)]
#[path = "claude_drive_tests.rs"]
mod tests;
