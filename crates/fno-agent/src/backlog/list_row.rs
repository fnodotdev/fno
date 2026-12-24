//! What one `fno agent session list` row shows beyond registry storage: the node's PR
//! and the basis-qualified MODEL and PR cells. A field with a basis shows the
//! basis beside it; no cell is blanked to avoid misleading.

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The primary PR of each named node, from ONE graph read. `None` when the
/// graph could not be read, so every row can word that instead of failing.
pub fn node_primary_prs<'a>(
    graph: &Path,
    nodes: impl IntoIterator<Item = &'a str>,
) -> Option<HashMap<String, Option<i64>>> {
    let wanted: HashSet<&str> = nodes.into_iter().collect();
    if wanted.is_empty() {
        return Some(HashMap::new());
    }
    let rows = crate::graph_store::read_rows_where(
        graph,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(wanted.iter().map(|id| (*id).to_string()).collect()),
                ..Default::default()
            },
            fields: Some(
                ["id", "pr_number", "pr_url", "additional_prs"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .ok()?;
    Some(
        rows.iter()
            .filter_map(|row| {
                let id = row.get("id").and_then(Value::as_str)?;
                wanted.contains(id).then(|| {
                    let pr = crate::org_board::prs::node_pr_refs(row)
                        .first()
                        .map(|(n, _)| *n);
                    (id.to_string(), pr)
                })
            })
            .collect(),
    )
}

/// The row's `pr` and `pr_basis`: `node`, `no-node`, `no-pr` or
/// `graph-unreadable`. A node the graph does not hold reads `no-pr`.
pub fn pr_pair(
    node: Option<&str>,
    prs: Option<&HashMap<String, Option<i64>>>,
) -> (Option<i64>, &'static str) {
    let Some(node) = node.filter(|n| !n.is_empty()) else {
        return (None, "no-node");
    };
    match prs {
        None => (None, "graph-unreadable"),
        Some(map) => match map.get(node).copied().flatten() {
            Some(n) => (Some(n), "node"),
            None => (None, "no-pr"),
        },
    }
}

fn nonempty<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// The MODEL cell. The observation wins over the stored request, and every
/// value names the basis it was read from.
pub fn model_cell(row: &Value) -> String {
    let observed = row
        .get("observed_model")
        .filter(|m| m.get("kind").and_then(Value::as_str) == Some("observed"))
        .and_then(|m| nonempty(m, "model"));
    if let Some(observed) = observed {
        let substituted = row.get("model_substituted").is_some_and(|m| !m.is_null());
        return match nonempty(row, "requested_model") {
            Some(requested) if substituted => {
                format!("{observed} (observed; requested {requested})")
            }
            _ => format!("{observed} (observed)"),
        };
    }
    if let Some(model) = nonempty(row, "model") {
        let basis = nonempty(row, "model_basis").unwrap_or("requested");
        return format!("{model} ({basis})");
    }
    match nonempty(row, "requested_model") {
        Some(requested) => format!("{requested} (requested)"),
        None => "- (unrequested)".to_string(),
    }
}

/// The PR cell, worded from `pr_basis`.
pub fn pr_cell(row: &Value) -> String {
    match (
        row.get("pr").and_then(Value::as_i64),
        nonempty(row, "pr_basis"),
    ) {
        (Some(n), _) => format!("#{n}"),
        (None, Some("no-pr")) => "none".to_string(),
        (None, Some("no-node")) => "- (no-node)".to_string(),
        (None, Some("graph-unreadable")) => "? (graph-unreadable)".to_string(),
        (None, Some(other)) => format!("? ({other})"),
        (None, None) => "? (unmeasured)".to_string(),
    }
}

#[cfg(test)]
#[path = "list_row_tests.rs"]
mod tests;
