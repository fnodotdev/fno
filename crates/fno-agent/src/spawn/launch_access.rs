//! The access a codex session was started with: folder, sandbox, roots, args.
//!
//! The daemon records it at the start, in the trust store. A load and a mail
//! turn take the access from here, and the registry row only shows it. A thread
//! from before this record has the access of its last turn, which codex's own
//! file names, and its first load records that.

use crate::codex_inject::ACCESS_UNREAD;
use crate::codex_posture::entry_posture_is_full_access;
use crate::codex_profile::IN_ROW;
use crate::state::RegistryEntry;
use crate::trust_store::{TrustError, TrustStore};
use serde_json::json;
use std::path::{Path, PathBuf};

/// The store did not answer. A short lock must not change what a worker may
/// do, so its load is refused and its mail waits.
pub(crate) const RECORD_UNREAD: &str = "access-record-unread";

const CODEX: &str = "codex";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Access {
    cwd: String,
    requested_permission_mode: Option<String>,
    sandbox_posture: Option<String>,
    granted_writable_roots: Vec<String>,
    harness_args: Vec<String>,
    turn_policy_source: Option<String>,
}

impl Access {
    /// Only for a row that this process built or settled itself.
    pub(crate) fn of(row: &RegistryEntry) -> Self {
        Self {
            cwd: row.cwd.clone(),
            requested_permission_mode: row.requested_permission_mode.clone(),
            sandbox_posture: row.sandbox_posture.clone(),
            granted_writable_roots: row.granted_writable_roots.clone(),
            harness_args: row.harness_args.clone(),
            turn_policy_source: row.turn_policy_source.clone(),
        }
    }

    pub(crate) fn put_on(&self, row: &mut RegistryEntry) {
        let access = self.clone();
        row.cwd = access.cwd;
        row.requested_permission_mode = access.requested_permission_mode;
        row.sandbox_posture = access.sandbox_posture;
        row.granted_writable_roots = access.granted_writable_roots;
        row.harness_args = access.harness_args;
        row.turn_policy_source = access.turn_policy_source;
    }

    /// The fields where `row` says something else. The source of the last
    /// turn's policy moves with each load, so it is not one of them.
    fn differing(&self, row: &RegistryEntry) -> Vec<&'static str> {
        let other = Self::of(row);
        [
            ("cwd", self.cwd == other.cwd),
            (
                "requested_permission_mode",
                self.requested_permission_mode == other.requested_permission_mode,
            ),
            (
                "sandbox_posture",
                self.sandbox_posture == other.sandbox_posture,
            ),
            (
                "granted_writable_roots",
                self.granted_writable_roots == other.granted_writable_roots,
            ),
            ("harness_args", self.harness_args == other.harness_args),
        ]
        .into_iter()
        .filter_map(|(field, same)| (!same).then_some(field))
        .collect()
    }

    /// Record this as the access of codex session `session`. The newest record
    /// counts. A bounded process may not write one.
    pub(crate) fn record(&self, session: &str, by: &str) -> Result<(), TrustError> {
        let root = root().ok_or_else(|| TrustError::Store("no state root".to_string()))?;
        TrustStore::open_at(&root)?.record_access(CODEX, session, by, &json!(self))
    }
}

/// Where a session's access came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Basis {
    Record,
    CodexFile,
    /// No record and no turn. Only the codex server knows.
    NoTurnYet,
}

/// A row that carries the access of its session.
#[derive(Debug, Clone)]
pub(crate) struct Settled {
    pub(crate) row: RegistryEntry,
    pub(crate) basis: Basis,
    differs: Vec<&'static str>,
}

/// One root for every process of this machine, so none reads another store than
/// the daemon writes.
fn root() -> Option<PathBuf> {
    crate::agents_config::state_dir(Path::new("/"))
}

fn recorded(session: &str) -> Result<Option<Access>, &'static str> {
    let root = root().ok_or(RECORD_UNREAD)?;
    let raw = crate::trust_store::read_access(&root, CODEX, session).map_err(|_| RECORD_UNREAD)?;
    raw.map(|raw| serde_json::from_str(&raw).map_err(|_| RECORD_UNREAD))
        .transpose()
}

/// `row` with the access of codex session `session`, whatever `row` says. It
/// reads files, so an async caller takes it off the loop.
pub(crate) fn settle(row: &RegistryEntry, session: &str) -> Result<Settled, &'static str> {
    let (access, basis) = match recorded(session)? {
        Some(access) => (access, Basis::Record),
        None => from_codex(row, session)?,
    };
    let mut settled = row.clone();
    access.put_on(&mut settled);
    Ok(Settled {
        differs: access.differing(row),
        row: settled,
        basis,
    })
}

/// The access without a record: the sandbox and folder of the last turn, the
/// grants a worker gets there today, and no typed args.
fn from_codex(row: &RegistryEntry, session: &str) -> Result<(Access, Basis), &'static str> {
    let turn = crate::codex_inject::read_last_turn(session);
    let basis = match (turn.found, turn.none_yet) {
        (true, _) => Basis::CodexFile,
        (_, true) => Basis::NoTurnYet,
        _ => return Err(ACCESS_UNREAD),
    };
    let sandbox = turn.sandbox();
    if turn.found && sandbox.is_none() && entry_posture_is_full_access(row) {
        return Err(ACCESS_UNREAD);
    }
    let cwd = match turn.cwd {
        Some(cwd) => cwd,
        None if turn.found => return Err(ACCESS_UNREAD),
        // codex loads no thread without a file, so this folder is only a name.
        None => PathBuf::from(&row.cwd),
    };
    // The profile only takes away, so a row may name it.
    let had_profile = turn.fenced || row.turn_policy_source.as_deref() == Some(IN_ROW);
    let access = Access {
        granted_writable_roots: crate::provider::codex_writable_roots_for(&cwd, false),
        cwd: cwd.to_string_lossy().into_owned(),
        requested_permission_mode: None,
        sandbox_posture: Some(sandbox.unwrap_or("workspace-write").to_string()),
        harness_args: Vec::new(),
        turn_policy_source: had_profile.then(|| IN_ROW.to_string()),
    };
    Ok((access, basis))
}

/// fno moved the session to `cwd`. Only a session with a record has one to move.
pub(crate) fn moved(session: &str, cwd: &str) -> Result<(), TrustError> {
    let before = recorded(session).map_err(|why| TrustError::Store(why.to_string()))?;
    let Some(mut access) = before.filter(|access| access.cwd != cwd) else {
        return Ok(());
    };
    access.cwd = cwd.to_string();
    access.record(session, "moved")
}

impl Settled {
    /// Say when the access did not come from a record, or the row differs.
    pub(crate) fn report(&self, home: &crate::paths::AgentsHome) {
        let from = match self.basis {
            Basis::Record if self.differs.is_empty() => return,
            Basis::Record => "record",
            Basis::CodexFile => "codex-file",
            Basis::NoTurnYet => return,
        };
        crate::agents_event::append_agents_event(
            &crate::client_commands::trace_events_path(home),
            "codex_access_settled",
            &[
                ("name", json!(self.row.name)),
                ("session_id", json!(self.row.harness_session_id)),
                ("from", json!(from)),
                ("sandbox", json!(self.row.sandbox_posture)),
                ("differs", json!(self.differs)),
            ],
        );
    }
}

#[cfg(test)]
#[path = "launch_access_tests.rs"]
mod tests;
