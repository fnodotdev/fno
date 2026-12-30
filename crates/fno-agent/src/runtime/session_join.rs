//! The session-to-node join the top view reads: the graph's `sessions[]`
//! rows and the node claims of the sessions asked for, keyed by lowercased
//! harness session id, a live claim outranking the graph record.

use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// The join for `wanted` sessions. Sessions the fleet no longer runs outnumber
/// the live ones by hundreds to one, so only the named ones' nodes are read.
pub fn sessions_map<'a>(wanted: impl Iterator<Item = &'a str>) -> Map<String, Value> {
    let claims = crate::claim_store::records_db(Some("node:"), true, None).unwrap_or_default();
    join(
        &crate::graph_get::default_graph_path(),
        &wanted.map(|s| s.trim().to_ascii_lowercase()).collect(),
        claims
            .iter()
            .filter_map(|r| Some((r.key.strip_prefix("node:")?, r.holder.as_str())))
            .collect(),
    )
}

/// The nodes whose `sessions[]` rows name one of `wanted`, in graph order:
/// the first node that names a session keeps it.
fn session_nodes(graph: &Path, wanted: &BTreeSet<String>) -> Option<Vec<String>> {
    let connection = crate::backlog::read_connection(graph).ok()?;
    let mut statement = connection
        .prepare(
            "SELECT id, ordinal FROM nodes WHERE id IN (
                 SELECT node_id FROM sessions
                 WHERE lower(trim(session_id)) IN (SELECT value FROM json_each(?1)))
             UNION
             SELECT id, ordinal FROM nodes_raw WHERE id IS NOT NULL
             ORDER BY ordinal, id",
        )
        .ok()?;
    let ids = statement
        .query_map([json!(wanted).to_string()], |row| row.get::<_, String>(0))
        .ok()?
        .collect::<Result<_, _>>()
        .ok()?;
    Some(ids)
}

fn join(graph: &Path, wanted: &BTreeSet<String>, claims: Vec<(&str, &str)>) -> Map<String, Value> {
    const ID_BATCH: usize = 400;
    let claims: Vec<(&str, String)> = claims
        .into_iter()
        .filter(|(node, _)| !node.is_empty())
        .filter_map(|(node, holder)| {
            let sid = holder.strip_prefix("target-session:")?;
            Some((node, sid.trim().to_ascii_lowercase()))
        })
        .filter(|(_, sid)| wanted.contains(sid))
        .collect();
    let mut ids = session_nodes(graph, wanted).unwrap_or_default();
    ids.extend(claims.iter().map(|(node, _)| node.to_string()));
    let mut out: Map<String, Value> = Map::new();
    let mut node_pr: HashMap<String, Option<i64>> = HashMap::new();

    // Graph rows first: the lower-precedence answer, and the pr_number
    // source a claim's node reuses.
    for batch in ids.chunks(ID_BATCH) {
        let Ok(rows) = crate::graph_store::read_rows_where(
            graph,
            &crate::backlog::RowQuery {
                filter: crate::backlog::api::NodeFilter {
                    id_in: Some(batch.to_vec()),
                    ..Default::default()
                },
                fields: Some(["id", "sessions", "pr_number"].map(str::to_string).to_vec()),
                with_blockers: true,
                ..Default::default()
            },
        ) else {
            continue;
        };
        for row in &rows {
            let Some(node) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            node_pr.insert(
                node.to_ascii_lowercase(),
                row.get("pr_number").and_then(Value::as_i64),
            );
            let Some(sessions) = row.get("sessions").and_then(Value::as_array) else {
                continue;
            };
            for s in sessions {
                let Some(sid) = s
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| wanted.contains(&s.to_ascii_lowercase()))
                else {
                    continue;
                };
                out.entry(sid.to_ascii_lowercase()).or_insert_with(|| {
                    let pr = row.get("pr_number").and_then(Value::as_i64);
                    json!({
                        "node": node,
                        "pr": pr,
                        "pr_basis": if pr.is_some() { "node" } else { "no-pr" },
                        "basis": "graph",
                    })
                });
            }
        }
    }

    // A live node claim is the session's own work order: it overwrites.
    for (node, sid) in claims {
        let pr = node_pr.get(&node.to_ascii_lowercase()).copied().flatten();
        out.insert(
            sid,
            json!({
                "node": node,
                "pr": pr,
                "pr_basis": if pr.is_some() { "node" } else { "no-pr" },
                "basis": "claim",
            }),
        );
    }

    out
}

#[cfg(test)]
#[path = "session_join_tests.rs"]
mod tests;
