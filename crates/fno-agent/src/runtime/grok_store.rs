//! grok's session store: where a session's accepted turns are recorded, and
//! how one session id resolves to its `chat_history.jsonl`.
//!
//! Layout (grok 1.0.34, bundled sessions guide): each session lives in
//! `$GROK_HOME/sessions/<encoded-cwd>/<session-id>/`, and
//! `chat_history.jsonl` inside it holds the raw chat messages sent to the
//! model, with the typed prompt recorded JSON-escaped. That file is the one
//! local accepted-turn record both the Stop-gate transcript read and the
//! keeper-mail content confirm need.

use crate::pi::SessionLookup;
use std::path::{Path, PathBuf};

/// grok's home directory: `$GROK_HOME` when set and non-empty, else
/// `$HOME/.grok`. grok derives its base directory from GROK_HOME with
/// `~/.grok` as the default.
pub fn grok_home() -> PathBuf {
    std::env::var("GROK_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".grok"))
}

/// grok's sessions root: `<grok_home>/sessions`.
pub fn grok_sessions_root() -> PathBuf {
    grok_home().join("sessions")
}

/// Resolve one grok session id to its `chat_history.jsonl`.
///
/// grok groups sessions under a URL-encoded working directory and falls back
/// to a slug-plus-hash name when that encoding passes 255 bytes, so the group
/// name is not worth re-deriving. Scan one level deep for
/// `<group>/<session-id>/chat_history.jsonl` instead: the id is a UUID and the
/// scan is encoding-agnostic. The `One`/`None`/`Duplicate`/`Unknown`
/// vocabulary and its discipline are pi's, reused verbatim.
pub fn lookup_session(root: &Path, session_id: &str) -> SessionLookup {
    // An empty id can never name a session, and PathBuf::join("") would turn
    // each group path into its own candidate root, matching a stray file.
    if session_id.is_empty() {
        return SessionLookup::None;
    }
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) => {
            return SessionLookup::Unknown {
                dir: root.to_path_buf(),
                reason: error.to_string(),
            }
        }
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for group in entries.filter_map(Result::ok) {
        let candidate = group.path().join(session_id).join("chat_history.jsonl");
        if candidate.is_file() {
            files.push(candidate);
        }
    }
    files.sort();
    match files.len() {
        0 => SessionLookup::None,
        1 => SessionLookup::One {
            file: files.remove(0),
        },
        _ => SessionLookup::Duplicate { files },
    }
}

#[cfg(test)]
#[path = "grok_store_tests.rs"]
mod tests;
