//! The kind of a spawn edge. A CHILD edge means the spawner orchestrates
//! and waits: a lead over its org, a lead over its join workers. A PEER
//! edge is a handoff: a blueprint launching its target, an advance dispatch
//! starting the next node. A PEER spawner is done and waits on nothing.
//!
//! The kind is derived, never stored at mint time: a CHILD is a row with a
//! joiner name, or a row whose spawner was teamed. Everything else reads
//! PEER. This module is the rule's single owner; the reaper calls
//! [`lineage_kind`] through [`live_child_of`] directly, and the liveness
//! sweep stamps the derived word onto rows through [`stamp_lineage_kinds`]
//! for readers that cannot call this crate.

use crate::state::{Lineage, RegistryEntry};

/// Whether a spawn edge means "waits on it" (Child) or "handed off to it"
/// (Peer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineageKind {
    Child,
    Peer,
}

impl LineageKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            LineageKind::Child => "child",
            LineageKind::Peer => "peer",
        }
    }
}

/// The kind of the edge from `parent_teamed` to the row named
/// `child_name`: teamed spawners hold their org, join workers
/// (`jn-t-`, legacy `j-`) hold their lead, and every other edge is a
/// handoff that holds nobody.
pub fn lineage_kind(child_name: &str, parent_teamed: bool) -> LineageKind {
    if parent_teamed || child_name.starts_with("jn-t-") || child_name.starts_with("j-") {
        LineageKind::Child
    } else {
        LineageKind::Peer
    }
}

/// The one live CHILD row `parent` waits on, if any. A row qualifies when
/// its name differs, its `spawned_by_session` names the parent's harness
/// session, the edge is CHILD, and the row can still hold a process: a
/// liveish status whose served liveness word is not `dead`. A PEER row
/// never qualifies, so a handoff holds its spawner for nothing.
pub fn live_child_of<'a>(
    parent: &RegistryEntry,
    entries: &'a [RegistryEntry],
) -> Option<&'a RegistryEntry> {
    let sid = parent.harness_session_id.as_deref().unwrap_or("").trim();
    if sid.is_empty() {
        return None;
    }
    let sid_lower = sid.to_ascii_lowercase();
    entries.iter().find(|child| {
        child.name != parent.name
            && child
                .spawned_by_session
                .as_deref()
                .is_some_and(|s| s.trim().to_ascii_lowercase() == sid_lower)
            && lineage_kind(&child.name, parent.role_level.is_some()) == LineageKind::Child
            && crate::spawn_gate::status_is_liveish(&child.status)
            && crate::row_truth::served_fresh_liveness(
                child.liveness.as_deref(),
                child.liveness_measured_at.as_deref(),
            ) != "dead"
    })
}

/// The one `agent_spawned` payload builder. A birth names its parent or
/// says why it could not - the rule `registry_schema.toml` states in both
/// trees and `registry.py::mint_agent_entry` enforces on the Python leg.
/// `extras` carries the per-door keys (`provider`, `lane`, `substrate`, ...)
/// and merges over the lineage keys, which never collide. A lineage with
/// neither a session nor a reason reads as `"birth built with no lineage"`:
/// the journal never says nothing. The birth guard (`birth_guard_tests.rs`)
/// fails any emit of that kind that bypasses this builder.
pub fn birth_event(name: &str, lineage: &Lineage, extras: serde_json::Value) -> serde_json::Value {
    let session = lineage
        .session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let reason = lineage
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut payload = serde_json::json!({
        "name": name,
        "spawned_by_session": session,
        "spawned_by_harness": lineage
            .harness
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        "spawned_by_cwd": lineage
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        "lineage_reason": reason,
    });
    if session.is_none() && reason.is_none() {
        payload["lineage_reason"] = serde_json::Value::String("birth built with no lineage".into());
    }
    if let (Some(base), Some(rest)) = (payload.as_object_mut(), extras.as_object()) {
        for (k, v) in rest {
            base.insert(k.clone(), v.clone());
        }
    }
    payload
}

/// Stamp the derived kind onto every row with a spawn edge, for readers
/// outside this crate (the sideline links crate `fno`, which cannot depend
/// on fno-agent). The liveness sweep calls this inside its lock window;
/// nothing else writes the field.
pub(crate) fn stamp_lineage_kinds(r: &mut crate::state::Registry) {
    let teamed: std::collections::HashSet<String> = r
        .entries
        .iter()
        .filter(|e| e.role_level.is_some())
        .filter_map(|e| {
            e.harness_session_id
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
        })
        .filter(|s| !s.is_empty())
        .collect();
    for row in r.entries.iter_mut() {
        let Some(edge) = row
            .spawned_by_session
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let kind = lineage_kind(&row.name, teamed.contains(&edge.to_ascii_lowercase()));
        if row.lineage_kind.as_deref() != Some(kind.as_str()) {
            row.lineage_kind = Some(kind.as_str().to_string());
        }
    }
}

/// Stamp the row's dispatch command code (the name grammar's own parse)
/// beside [`stamp_lineage_kinds`], for the same readers: the sideline
/// renders the mark from this served fact instead of re-parsing the name,
/// which is what lets a worker name drop its command prefix without
/// blindfolding a renderer. A name the grammar cannot parse (a bare pane,
/// a shell) stamps no code, and a rename re-derives it on the next sweep.
/// Same writer rule as the lineage kind: the sweep writes it, nothing
/// else does.
pub(crate) fn stamp_command_codes(r: &mut crate::state::Registry) {
    for row in r.entries.iter_mut() {
        let command_code =
            crate::naming::parse_dispatch_agent_name(Some(row.name.as_str())).map(|p| p.command);
        if row.command_code != command_code {
            row.command_code = command_code;
        }
    }
}

#[cfg(test)]
#[path = "spawn_edge_tests.rs"]
mod tests;
