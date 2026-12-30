//! What still holds a worktree for the session that worked in it last.
//!
//! A quiet session is not a dead one. It can wait on a watcher, it can park
//! on a person for a day, and anyone can resume it. So a takeover of its
//! dirty tree needs every read here to come back clear. A read that fails
//! holds the tree as well, because it proves nothing. The write guard asks
//! the narrower question: it stops a write only on positive evidence.

use std::fmt::Display;
use std::path::Path;

use crate::claims::{ClaimRecord, SessionLiveness};
use crate::claude_roster::ClaudeAgentsSnapshot;
use crate::harness::{AsHarness, Harness};
use crate::paths::AgentsHome;

/// How long a transcript is still before its tree can change hands: the
/// window the init helper gives a contested tree.
const QUIET_S: f64 = 900.0;

/// What one read of a session found: positive evidence that it runs, or a
/// read that failed and so proves nothing either way.
#[derive(Debug, PartialEq)]
enum Reading {
    Live(String),
    Unread(String),
}

/// Why `session` still holds `tree`, or `None` when nothing does. A read
/// that fails holds the tree too.
pub(crate) fn hold(record: &ClaimRecord, session: &str, tree: &Path) -> Option<String> {
    first(record, session, tree, true)
}

/// Positive evidence that `session` runs, or `None`. A read that fails is
/// no evidence here: a guard on every write must not stop one on a doubt.
pub(crate) fn live(record: &ClaimRecord, session: &str, tree: &Path) -> Option<String> {
    first(record, session, tree, false)
}

fn first(record: &ClaimRecord, session: &str, tree: &Path, unread_holds: bool) -> Option<String> {
    let harness = record.harness.as_deref().unwrap_or_default();
    let tree = tree.to_string_lossy();
    let arms: [&dyn Fn() -> Option<Reading>; 4] = [
        &|| witness(record),
        &|| process(session, harness),
        &|| lease(session),
        &|| {
            quiet(crate::backlog::worked::transcript_age_s(
                session, &tree, harness,
            ))
        },
    ];
    arms.iter().find_map(|arm| match arm()? {
        Reading::Live(why) => Some(why),
        Reading::Unread(why) => unread_holds.then_some(why),
    })
}

/// The session a tree's target manifest names, as a claim record the reads
/// above take. `None` when the manifest is unreadable or names no session.
pub(crate) fn manifest_owner(manifest: &Path, node: &str) -> Option<(String, ClaimRecord)> {
    let content = std::fs::read_to_string(manifest).ok()?;
    let field = |key: &str| crate::hook::stop::first_raw_field(&content, &[key]);
    let session = field("harness_session_id")?;
    let record = ClaimRecord {
        holder: format!("target-session:{session}"),
        session_id: Some(session.clone()),
        harness: field("harness"),
        ..super::target_start::placeholder_record(&format!("node:{node}"))
    };
    Some((session, record))
}

/// Positive evidence only. The witness also answers for a pane worker, which
/// no harness list names. Its other answers do not prove that a process ended.
fn witness(record: &ClaimRecord) -> Option<Reading> {
    let (witness, _) = crate::claim_commands::default_session_witness();
    match witness(record) {
        SessionLiveness::Live(basis) => Some(Reading::Live(format!("it reads live ({basis})"))),
        SessionLiveness::Absent | SessionLiveness::Unresolved => None,
    }
}

fn process(session: &str, harness: &str) -> Option<Reading> {
    match harness.as_harness() {
        Harness::Claude => {
            if crate::census::live_claude_holds_session(session) {
                return Some(Reading::Live("a claude process runs it".to_string()));
            }
            claude_listing(
                session,
                &crate::claude_roster::read_all_agents_union_fresh(),
            )
        }
        Harness::Codex => codex_thread(crate::codex_inject::thread_loaded(session)),
        _ => Some(Reading::Unread(format!(
            "nothing here can tell whether a {harness} session still runs"
        ))),
    }
}

fn claude_listing(session: &str, listing: &ClaudeAgentsSnapshot) -> Option<Reading> {
    if listing.holds_session(session) {
        return Some(Reading::Live(
            "claude lists a live process for it".to_string(),
        ));
    }
    (!listing.is_known()).then(|| unread("claude's session list", listing.warning_text()))
}

fn codex_thread(loaded: Result<bool, &'static str>) -> Option<Reading> {
    match loaded {
        Ok(true) => Some(Reading::Live("codex has its thread loaded".to_string())),
        Ok(false) => None,
        Err(reason) => Some(unread("codex's loaded threads", reason)),
    }
}

/// A watch or a park whose node claim lapsed. While the claim holds, start
/// never gets this far.
fn lease(session: &str) -> Option<Reading> {
    let home = AgentsHome::from_env();
    let now_ms = crate::claims::now_ms();
    let watch = match crate::watch_expiry::current_watch_bounds(&home, now_ms) {
        Err(error) => Some(unread("its watch", error)),
        Ok(bounds) => bounds
            .get(session)
            .is_some_and(|until| *until > now_ms)
            .then(|| Reading::Live("it holds an open watch".to_string())),
    };
    if matches!(watch, Some(Reading::Live(_))) {
        return watch;
    }
    let park = match crate::park_sweep::current_parks(&home, now_ms) {
        Err(error) => Some(unread("its park", error)),
        Ok(parks) => parks
            .iter()
            .any(|park| park.is(session))
            .then(|| Reading::Live("it is parked on a person".to_string())),
    };
    match park {
        Some(Reading::Live(_)) => park,
        _ => watch.or(park),
    }
}

fn quiet(age_s: Option<f64>) -> Option<Reading> {
    match age_s {
        None => Some(unread("its transcript", "no dated entry")),
        Some(age) if age < QUIET_S => {
            Some(Reading::Live(format!("its transcript moved {age:.0}s ago")))
        }
        Some(_) => None,
    }
}

fn unread(what: &str, error: impl Display) -> Reading {
    Reading::Unread(format!("{what} could not be read ({error})"))
}

#[cfg(test)]
#[path = "predecessor_tests.rs"]
mod tests;
