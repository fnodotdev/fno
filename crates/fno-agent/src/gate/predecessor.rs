//! What still holds a worktree for the session that worked in it last.
//!
//! A quiet session is not a dead one. It can wait on a watcher, it can park
//! on a person for a day, and anyone can resume it. So a takeover of its
//! dirty tree needs every read here to come back clear. A read that fails
//! holds the tree as well, because it proves nothing.

use std::fmt::Display;
use std::path::Path;

use crate::claims::{ClaimRecord, SessionLiveness};
use crate::claude_roster::ClaudeAgentsSnapshot;
use crate::harness::{AsHarness, Harness};
use crate::paths::AgentsHome;

/// How long a transcript is still before its tree can change hands: the
/// window the init helper gives a contested tree.
const QUIET_S: f64 = 900.0;

/// Why `session` still holds `tree`, or `None` when nothing does.
pub(crate) fn hold(record: &ClaimRecord, session: &str, tree: &Path) -> Option<String> {
    let harness = record.harness.as_deref().unwrap_or_default();
    witness(record)
        .or_else(|| process(session, harness))
        .or_else(|| lease(session))
        .or_else(|| {
            let tree = tree.to_string_lossy();
            quiet(crate::backlog::worked::transcript_age_s(
                session, &tree, harness,
            ))
        })
}

/// Positive evidence only. The witness also answers for a pane worker, which
/// no harness list names. Its other answers do not prove that a process ended.
fn witness(record: &ClaimRecord) -> Option<String> {
    let (witness, _) = crate::claim_commands::default_session_witness();
    match witness(record) {
        SessionLiveness::Live(basis) => Some(format!("it reads live ({basis})")),
        SessionLiveness::Absent | SessionLiveness::Unresolved => None,
    }
}

fn process(session: &str, harness: &str) -> Option<String> {
    match harness.as_harness() {
        Harness::Claude => {
            if crate::census::live_claude_holds_session(session) {
                return Some("a claude process runs it".to_string());
            }
            claude_listing(
                session,
                &crate::claude_roster::read_all_agents_union_fresh(),
            )
        }
        Harness::Codex => codex_thread(crate::codex_inject::thread_loaded(session)),
        _ => Some(format!(
            "nothing here can tell whether a {harness} session still runs"
        )),
    }
}

fn claude_listing(session: &str, listing: &ClaudeAgentsSnapshot) -> Option<String> {
    if listing.holds_session(session) {
        return Some("claude lists a live process for it".to_string());
    }
    (!listing.is_known()).then(|| unread("claude's session list", listing.warning_text()))
}

fn codex_thread(loaded: Result<bool, &'static str>) -> Option<String> {
    match loaded {
        Ok(true) => Some("codex has its thread loaded".to_string()),
        Ok(false) => None,
        Err(reason) => Some(unread("codex's loaded threads", reason)),
    }
}

/// A watch or a park whose node claim lapsed. While the claim holds, start
/// never gets this far.
fn lease(session: &str) -> Option<String> {
    let home = AgentsHome::from_env();
    let now_ms = crate::claims::now_ms();
    match crate::watch_expiry::current_watch_bounds(&home, now_ms) {
        Err(error) => return Some(unread("its watch", error)),
        Ok(bounds) if bounds.get(session).is_some_and(|until| *until > now_ms) => {
            return Some("it holds an open watch".to_string());
        }
        Ok(_) => {}
    }
    match crate::park_sweep::current_parks(&home, now_ms) {
        Err(error) => Some(unread("its park", error)),
        Ok(parks) => parks
            .iter()
            .any(|park| park.session_id == session)
            .then(|| "it is parked on a person".to_string()),
    }
}

fn quiet(age_s: Option<f64>) -> Option<String> {
    match age_s {
        None => Some(unread("its transcript", "no dated entry")),
        Some(age) if age < QUIET_S => Some(format!("its transcript moved {age:.0}s ago")),
        Some(_) => None,
    }
}

fn unread(what: &str, error: impl Display) -> String {
    format!("{what} could not be read ({error})")
}

#[cfg(test)]
#[path = "predecessor_tests.rs"]
mod tests;
