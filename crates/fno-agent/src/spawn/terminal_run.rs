//! Terminal-run receipts for spawned workers that finished their run.
//!
//! A released bg `/target` worker parks at its idle prompt with its registry
//! row still `live`; the terminal-stop marker refuses that shape while the
//! PR is open, so the spawn gate's lead_share count charges the row to its
//! lead forever. The receipt changes the COUNT, not the session: `finalize`
//! drops one keyed by the manifest harness session id on a releasing
//! terminal, the gate's `share_reading` skips a held row whose
//! `harness_session_id` carries one, and the next non-terminal loop-check
//! fire in that session clears it (the loop is live, the seat is in use
//! again). Rows without a harness session id never match and keep counting.
//!
//! Mirrors `terminal_stop.rs`: one pure decision, thin I/O helpers, unit
//! tests beside.

use crate::paths::AgentsHome;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Decide whether this fire maintains the receipt. Pure. Same population as
/// the terminal-stop marker minus the open-PR gate: footnote-spawned, not
/// loop-run-driven, and a syntactically-valid harness session id so the
/// filename can never escape the dir.
pub fn should_record(agent_self: bool, driver_lib: bool, key: Option<&str>) -> Option<&str> {
    if !agent_self || driver_lib {
        return None;
    }
    key.filter(|k| is_valid_key(k))
}

/// A harness session id usable as a filename: word characters and dashes
/// only, bounded, so it can never carry `/`, `..`, or NUL.
fn is_valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Write a receipt file named by `key`, content = `reason`. Revalidates the
/// key at this effect boundary so the write is self-defending; best-effort
/// at the call site.
pub fn write_receipt(home: &AgentsHome, key: &str, reason: &str) -> std::io::Result<PathBuf> {
    if !is_valid_key(key) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("refusing to write terminal-run receipt for invalid key: {key:?}"),
        ));
    }
    let dir = home.terminal_runs_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(key);
    std::fs::write(&path, reason.as_bytes())?;
    Ok(path)
}

/// Remove a session's receipt (the loop went live again, or the sweep
/// stopped the row). Best-effort; a missing file is not an error. An
/// unexpected failure is logged, never silent: a stuck receipt would keep
/// a live loop off its lead's share.
pub fn remove_receipt(home: &AgentsHome, key: &str) {
    if !is_valid_key(key) {
        return;
    }
    if let Err(e) = std::fs::remove_file(home.terminal_runs_dir().join(key)) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!("terminal_run: failed to remove receipt {key}: {e}");
        }
    }
}

/// The set of session ids carrying a receipt, read once per gate read. A
/// missing or unreadable dir reads as EMPTY: no skips, today's counting.
pub fn read_keys(dir: &Path) -> HashSet<String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return HashSet::new(),
    };
    let mut out = HashSet::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(key) = name.to_str() {
            if is_valid_key(key) {
                out.insert(key.to_string());
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "terminal_run_tests.rs"]
mod tests;
