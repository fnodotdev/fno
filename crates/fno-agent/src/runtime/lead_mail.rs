//! The shared in-process lead-mail send: one durable bus envelope per live
//! team holder, appended under the same sidecar flock the Python appender
//! holds - no `fno` child. The daemon's mail-wake arm delivers undrained
//! durable mail exactly as it always has, so a caller loses its seam
//! crossing without losing the mail.
//!
//! Envelope key order mirrors `bus/log.py::to_json_line`; the durable shape
//! is the no-`delivery` row Python's `is_deliverable` reads as pending.
//! Address resolution mirrors `team.py::resolve_to_lead`: live rows whose
//! team answers the scope, one row per holder, read at send time.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;

/// The sender stamp `fno agent mail send --from-name` used to carry on this
/// lane; the settle arm's rows stay attributable after the shell-out goes.
pub const SETTLE_SENDER: &str = "fno/lead-settle";

/// Live team holders for `scope`, by row name, sorted and deduped - the
/// port of `resolve_to_lead` over the JSON rows: `role_level` present, the
/// held scope answers, status not terminal.
fn lead_holders(
    registry: &[Value],
    scope: &str,
    projects: Option<&HashMap<String, String>>,
) -> Vec<String> {
    let mut names: Vec<String> = registry
        .iter()
        .filter(|row| !crate::row_verdict::finished_json(row))
        .filter(|row| row.get("role_level").map(|c| !c.is_null()).unwrap_or(false))
        .filter(|row| {
            crate::announce::team_answers(
                crate::announce::row_str(row, "role_scope"),
                scope,
                projects,
            )
        })
        .filter_map(|row| crate::announce::row_str(row, "name").map(str::to_string))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Append one durable envelope under the bus sidecar flock. Body rides raw:
/// the bus is the delivery, and a fleet-plain row renders in every drain.
fn append_mail(
    bus_live: &Path,
    chats_dir: &Path,
    sender: &str,
    holder: &str,
    text: &str,
) -> Result<(), String> {
    let id = crate::announce::new_msg_id();
    let word_count = text.split_whitespace().count() as i64;
    let mut obj = Map::new();
    obj.insert("v".into(), json!(1));
    obj.insert("id".into(), json!(&id));
    obj.insert("ts".into(), json!(crate::announce::now_iso()));
    obj.insert("thread".into(), json!(&id));
    obj.insert("from".into(), json!(sender));
    obj.insert("to".into(), json!(holder));
    obj.insert("kind".into(), json!("send"));
    obj.insert("to_kind".into(), json!("name"));
    obj.insert("word_count".into(), json!(word_count));
    obj.insert("body".into(), json!(text));
    crate::announce::append_line(bus_live, &Value::Object(obj), chats_dir)
}

/// Send one lead mail in process: resolve the scope's live holders and
/// append one durable envelope each. A vacant or split team refuses, the
/// same rule `--to-lead` applied, so a send names why nothing moved.
/// Answers the holder names mailed.
pub fn send_at(
    registry: &Path,
    bus_live: &Path,
    chats_dir: &Path,
    sender: &str,
    scope: &str,
    text: &str,
) -> Result<Vec<String>, String> {
    let rows = crate::client_commands::load_registry_entries(registry)
        .map_err(|e| format!("lead mail: {e}"))?;
    let projects =
        crate::org_board::scope::project_map(&std::env::current_dir().unwrap_or_default()).ok();
    let holders = lead_holders(&rows, scope, projects.as_ref());
    match holders.len() {
        0 => Err(format!("lead mail: no live team answers {scope:?}")),
        1 => {
            append_mail(bus_live, chats_dir, sender, &holders[0], text)?;
            Ok(holders)
        }
        n => Err(format!(
            "lead mail: {scope:?} is a split team: {n} live rows hold it; no single owner to address"
        )),
    }
}

/// [`send_at`] with the ambient agents home. `None` under a test process
/// with no declared home - in-process callers read the send as failed
/// instead of panicking on the fence.
pub fn send(sender: &str, scope: &str, text: &str) -> Result<Vec<String>, String> {
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return Err("lead mail: no agents home; nothing is addressable".to_string());
    };
    let dot_fno = home
        .root()
        .parent()
        .unwrap_or_else(|| home.root())
        .to_path_buf();
    send_at(
        &home.registry_json(),
        &crate::mail_paths::bus_log_path(&dot_fno),
        &crate::chats::chats_dir(),
        sender,
        scope,
        text,
    )
}

/// Send one durable envelope addressed to one row BY NAME, resolving the
/// home the way [`send`] does. The take-over's old lead no longer answers
/// the scope after the commit, so resolution by team would bounce; a
/// failed append answers Err and the caller journals the failure without
/// undoing the transfer.
pub(crate) fn send_to_name(sender: &str, to: &str, text: &str) -> Result<(), String> {
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return Err("lead mail: no agents home; nothing is addressable".to_string());
    };
    let dot_fno = home
        .root()
        .parent()
        .unwrap_or_else(|| home.root())
        .to_path_buf();
    append_mail(
        &crate::mail_paths::bus_log_path(&dot_fno),
        &crate::chats::chats_dir(),
        sender,
        to,
        text,
    )
}

/// Why a send to a named live row did not land.
#[derive(Debug)]
pub enum LiveSendError {
    NoHome,
    Registry(String),
    NoLiveRow(String),
    Append(String),
}

impl std::fmt::Display for LiveSendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LiveSendError::NoHome => write!(f, "lead mail: no agents home; nothing is addressable"),
            LiveSendError::Registry(e) => write!(f, "lead mail: {e}"),
            LiveSendError::NoLiveRow(name) => write!(f, "lead mail: no live row named {name}"),
            LiveSendError::Append(e) => write!(f, "lead mail: {e}"),
        }
    }
}

/// [`send_to_name`] for a row that must be live: the named row exists in the
/// registry and has not finished, else the send refuses and names it.
pub fn send_to_live_name_at(
    registry: &Path,
    bus_live: &Path,
    chats_dir: &Path,
    sender: &str,
    name: &str,
    text: &str,
) -> Result<(), LiveSendError> {
    let rows =
        crate::client_commands::load_registry_entries(registry).map_err(LiveSendError::Registry)?;
    let live = rows.iter().any(|row| {
        crate::announce::row_str(row, "name") == Some(name)
            && !crate::row_verdict::finished_json(row)
    });
    if !live {
        return Err(LiveSendError::NoLiveRow(name.to_string()));
    }
    append_mail(bus_live, chats_dir, sender, name, text).map_err(LiveSendError::Append)
}

/// [`send_to_live_name_at`] with the ambient agents home.
pub fn send_to_live_name(sender: &str, name: &str, text: &str) -> Result<(), LiveSendError> {
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return Err(LiveSendError::NoHome);
    };
    let dot_fno = home
        .root()
        .parent()
        .unwrap_or_else(|| home.root())
        .to_path_buf();
    send_to_live_name_at(
        &home.registry_json(),
        &crate::mail_paths::bus_log_path(&dot_fno),
        &crate::chats::chats_dir(),
        sender,
        name,
        text,
    )
}

#[cfg(test)]
#[path = "lead_mail_tests.rs"]
mod tests;
