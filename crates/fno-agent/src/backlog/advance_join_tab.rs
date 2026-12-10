//! Join-tab placement: the live children of one epic sit together in one tab.
//!
//! One wave of an epic is the set of its children that have a live worker.
//! The first child of a wave opens a tab, the next three split it into a 2x2
//! grid, and a fifth opens a new tab. A wave that has finished leaves no live
//! worker, so the next wave opens a fresh tab. The old tab stays: a portal
//! closes only by the operator's gesture.
//!
//! Placement is a convenience. Every read here fails open to "no placement",
//! and a refused placement is retried without it by the caller.

use std::path::Path;

/// Panes in one join tab: a 2x2 grid.
pub const JOIN_TAB_CAP: usize = 4;

/// Sibling statuses that mean more of the wave is still to come.
const PENDING: [&str; 3] = ["ready", "next", "in_progress"];

/// Where one spawn lands: the `fno agent spawn` flags and the word the
/// dispatch event records (`new`, `right` or `down`).
#[derive(Debug, PartialEq, Eq)]
pub struct JoinSlot {
    pub flags: Vec<(&'static str, String)>,
    pub word: &'static str,
}

/// The slot for the next child, given the names of the live siblings in
/// spawn order. Slot 1 splits right of the first, slot 2 splits the first
/// down, slot 3 splits the second down.
pub fn slot_for_live(live: &[String]) -> JoinSlot {
    let filled = live.len() % JOIN_TAB_CAP;
    let group = live.get(live.len() - filled..).unwrap_or_default();
    let (word, anchor) = match group {
        [first] => ("right", first),
        [first, _] => ("down", first),
        [_, second, ..] => ("down", second),
        [] => {
            return JoinSlot {
                flags: vec![("--tab", "new".to_string())],
                word: "new",
            }
        }
    };
    JoinSlot {
        flags: vec![("--split", word.to_string()), ("--from", anchor.clone())],
        word,
    }
}

/// Whether a spawn died on its placement before any worker started. Only
/// this case is retried without placement.
pub fn placement_refused(out: &std::process::Output) -> bool {
    !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("no worker started")
}

/// The graph columns the slot read needs.
#[derive(serde::Deserialize, Default)]
struct NodeRow {
    #[serde(default)]
    id: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    parent: Option<String>,
}

/// The registry rows `fno agent session list --json` prints.
#[derive(serde::Deserialize, Default)]
struct Registry {
    #[serde(default)]
    agents: Vec<AgentRow>,
}

#[derive(serde::Deserialize, Default)]
struct AgentRow {
    #[serde(default)]
    name: String,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    liveness: String,
    #[serde(default)]
    created_at: String,
}

/// The slot for `node_id`, or `None` when it has no epic, no sibling is live
/// or still to come, or a read failed.
pub fn slot_for_node(node_id: &str) -> Option<JoinSlot> {
    let graph = super::settings::graph_path();
    let parent = read_rows(
        &graph,
        crate::backlog::api::NodeFilter {
            id_in: Some(vec![node_id.to_string()]),
            ..Default::default()
        },
    )?
    .into_iter()
    .find_map(|row| row.parent.filter(|p| !p.trim().is_empty()))?;
    let siblings = read_rows(
        &graph,
        crate::backlog::api::NodeFilter {
            parent: Some(parent),
            ..Default::default()
        },
    )?;
    let mut ids = Vec::new();
    let mut pending = false;
    for row in siblings.into_iter().filter(|r| r.id != node_id) {
        pending |= PENDING.contains(&row.status.as_str());
        ids.push(row.id);
    }
    let live = live_workers(&ids)?;
    (pending || !live.is_empty()).then(|| slot_for_live(&live))
}

fn read_rows(graph: &Path, filter: crate::backlog::api::NodeFilter) -> Option<Vec<NodeRow>> {
    let rows = crate::graph_store::read_rows_where(
        graph,
        &crate::backlog::RowQuery {
            filter,
            ..Default::default()
        },
    )
    .ok()?;
    Some(
        rows.into_iter()
            .filter_map(|row| serde_json::from_value(row).ok())
            .collect(),
    )
}

/// Names of the live workers on `node_ids`, oldest first.
fn live_workers(node_ids: &[String]) -> Option<Vec<String>> {
    let out = super::advance_dispatch::exec_agents(
        &["session", "list"],
        &["--json".to_string()],
        &std::collections::BTreeMap::new(),
        false,
        30,
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let listed: Registry = serde_json::from_slice(&out.stdout).ok()?;
    Some(live_names(listed, node_ids))
}

fn live_names(listed: Registry, node_ids: &[String]) -> Vec<String> {
    let mut rows: Vec<(String, String)> = listed
        .agents
        .into_iter()
        .filter(|a| a.liveness == "alive" && !a.name.is_empty())
        .filter(|a| {
            a.node
                .as_deref()
                .is_some_and(|n| node_ids.iter().any(|id| id == n))
        })
        .map(|a| (a.created_at, a.name))
        .collect();
    rows.sort();
    rows.into_iter().map(|(_, name)| name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("w{i}")).collect()
    }

    #[test]
    fn a_wave_fills_a_2x2_grid_then_opens_a_new_tab() {
        let flags = |n: usize| slot_for_live(&names(n)).flags;
        assert_eq!(flags(0), vec![("--tab", "new".to_string())]);
        assert_eq!(
            flags(1),
            vec![
                ("--split", "right".to_string()),
                ("--from", "w0".to_string())
            ]
        );
        assert_eq!(
            flags(2),
            vec![
                ("--split", "down".to_string()),
                ("--from", "w0".to_string())
            ]
        );
        assert_eq!(
            flags(3),
            vec![
                ("--split", "down".to_string()),
                ("--from", "w1".to_string())
            ]
        );
        assert_eq!(slot_for_live(&names(4)).word, "new");
        // The fifth worker's tab anchors on its own group, not the first tab.
        assert_eq!(
            flags(5),
            vec![
                ("--split", "right".to_string()),
                ("--from", "w4".to_string())
            ]
        );
    }

    #[test]
    fn only_alive_workers_of_sibling_nodes_count_oldest_first() {
        let listed = json!({"agents": [
            {"name": "b", "node": "x-2", "liveness": "alive", "created_at": "2026-12-07T10:02:00Z"},
            {"name": "a", "node": "x-1", "liveness": "alive", "created_at": "2026-12-07T10:01:00Z"},
            {"name": "gone", "node": "x-1", "liveness": "dead", "created_at": "2026-12-07T10:00:00Z"},
            {"name": "other", "node": "x-9", "liveness": "alive", "created_at": "2026-12-07T10:00:00Z"},
        ]});
        let ids = vec!["x-1".to_string(), "x-2".to_string()];
        let listed: Registry = serde_json::from_value(listed).unwrap();
        assert_eq!(live_names(listed, &ids), vec!["a", "b"]);
    }
}
