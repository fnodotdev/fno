//! What one board render reads from the store: every row's named fields plus
//! the board facts over the same rows, written as reply text.
//!
//! A row's text never waits for the rest of the graph. Each row takes its
//! defaults and becomes JSON text as it loads, and only a light row stays as
//! values: the fields the readiness overlay and the selection order read. The
//! whole-graph read this replaces held every row as a value tree three times.

use super::{each_stored_row, meta, nodes, read_connection, StoreDbError};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::path::Path;

/// What the readiness overlay (`graph_store::apply_readiness_overlay`) and
/// the board order (`backlog_ready::board_facts`) read off a row. The
/// store-exec suite holds the answer equal to the whole-row reads.
const ORDER_FIELDS: &[&str] = &[
    "id",
    "status",
    "type",
    "priority",
    "rank",
    "parent",
    "contained_in",
    "blocked_by",
    "created_at",
    "completed_at",
    "deferred_at",
    "superseded_by",
    "supersession",
    "session_id",
    "audience",
    "encounters",
    "orphan_ok",
];

/// Asked fields that settle only once every row has loaded.
const STATUS: &str = "status";
const NUMBER: &str = "_number";

/// Derived fields this read does not compute. A request that names one takes
/// the ordinary `rows` read.
const DERIVED_FIELDS: &[&str] = &["children", "blocked_reason", "_reading"];

/// The `rows` params that make a board read: both lists present, no filter.
#[derive(Deserialize)]
pub(crate) struct BoardRows {
    op: String,
    /// Live claim ids, which count an epic as underway.
    board_claimed: BTreeSet<String>,
    fields: Vec<String>,
    #[serde(default)]
    filter: Option<Value>,
}

impl BoardRows {
    /// The board read `params` ask for, or `None` for any other request.
    pub(crate) fn of(params: &Value) -> Option<Self> {
        let read = Self::deserialize(params).ok()?;
        let derived = |field: &String| DERIVED_FIELDS.contains(&field.as_str());
        (read.op == "rows" && read.filter.is_none() && !read.fields.iter().any(derived))
            .then_some(read)
    }

    /// Append `{"rows": [...], "version": n, "board": {...}}` to `out` and
    /// return the row count. A null field is left out. Every read rides one
    /// transaction, so a write that lands between two batches is not seen.
    pub(crate) fn write_result(
        &self,
        graph: &Path,
        now_ms: i64,
        out: &mut Vec<u8>,
    ) -> Result<usize, StoreDbError> {
        let connection = read_connection(graph)?;
        let snapshot = connection.unchecked_transaction()?;
        if meta(&snapshot, "version")?.is_none() {
            return Err("SQLite graph has no version".into());
        }
        let version: i64 = match meta(&snapshot, "api_version")? {
            Some(text) => text
                .parse::<i64>()
                .map_err(|error| format!("api_version is not an integer: {error}"))?,
            None => 0,
        };
        let numbers = if self.fields.iter().any(|field| field == NUMBER) {
            crate::numbers::labels_in(&snapshot, &crate::numbers::current_store())
        } else {
            Default::default()
        };
        let mut rows = self.load(&snapshot)?;
        drop(snapshot);

        rows.sort_by(|a, b| a.place.cmp(&b.place));
        let (mut light, texts): (Vec<Value>, Vec<Box<[u8]>>) =
            rows.into_iter().map(|row| (row.light, row.text)).unzip();
        crate::graph_store::apply_readiness_overlay(&mut light);
        let board = crate::graph_keeper::board_reply(&light, &self.board_claimed, now_ms);

        let count = light.len();
        let wants_status = self.fields.iter().any(|field| field == STATUS);
        out.reserve(texts.iter().map(|text| text.len() + 48).sum());
        out.extend_from_slice(b"{\"rows\":[");
        for (index, (row, text)) in light.iter().zip(texts).enumerate() {
            if index > 0 {
                out.push(b',');
            }
            out.push(b'{');
            if let Some(status) = row.get(STATUS).filter(|v| wants_status && !v.is_null()) {
                write_field(out, STATUS, status)?;
            }
            let id = crate::announce::row_str(row, "id");
            if let Some(number) = id.and_then(|id| numbers.get(id)) {
                write_field(out, NUMBER, number)?;
            }
            // The text opens with a comma, which the row's first field drops.
            let skip = usize::from(out.ends_with(b"{"));
            out.extend_from_slice(text.get(skip..).unwrap_or_default());
            out.push(b'}');
        }
        out.extend_from_slice(b"],\"version\":");
        serde_json::to_writer(&mut *out, &version)?;
        out.extend_from_slice(b",\"board\":");
        serde_json::to_writer(&mut *out, &board)?;
        out.push(b'}');
        Ok(count)
    }

    /// Every stored row, split as it loads.
    fn load(&self, snapshot: &rusqlite::Connection) -> Result<Vec<SplitRow>, StoreDbError> {
        let ids = snapshot
            .prepare("SELECT id, ordinal FROM nodes ORDER BY ordinal, id")?
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut wanted = self.fields.clone();
        wanted.extend(ORDER_FIELDS.iter().map(|field| (*field).to_string()));
        let claims = nodes::node_claims_by_id()?;
        let mut rows = Vec::with_capacity(ids.len());
        let mut scratch = Vec::new();
        let mut keep = |ordinal: i64, id: String, row: Value| -> Result<(), StoreDbError> {
            if let Some((light, text)) = self.split(row, &mut scratch)? {
                rows.push(SplitRow {
                    place: (ordinal, id),
                    light,
                    text,
                });
            }
            Ok(())
        };
        each_stored_row(snapshot, ids, Some(&wanted), &claims, &mut keep)?;
        for (id, ordinal, mut body) in nodes::raw_rows(snapshot)? {
            nodes::project_claim_value(&mut body, claims.get(&id).cloned().unwrap_or_default());
            keep(ordinal, id, body)?;
        }
        Ok(rows)
    }

    /// One row as its light part and the text of its other asked fields, each
    /// led by a comma. `None` for a junk row that is no object.
    fn split(
        &self,
        row: Value,
        scratch: &mut Vec<u8>,
    ) -> Result<Option<(Value, Box<[u8]>)>, StoreDbError> {
        let mut one = vec![row];
        crate::graph_store::apply_defaults_without_readiness_overlay(&mut one, false);
        let Some(Value::Object(row)) = one.pop() else {
            return Ok(None);
        };
        scratch.clear();
        for field in &self.fields {
            if field == STATUS || field == NUMBER {
                continue;
            }
            if let Some(value) = row.get(field).filter(|value| !value.is_null()) {
                scratch.push(b',');
                write_pair(scratch, field, value)?;
            }
        }
        let light: Map<String, Value> = row
            .into_iter()
            .filter(|(key, value)| !value.is_null() && ORDER_FIELDS.contains(&key.as_str()))
            .collect();
        Ok(Some((Value::Object(light), Box::from(scratch.as_slice()))))
    }
}

/// One loaded row: its place in store order, the values the whole-graph pass
/// reads, and its finished text.
struct SplitRow {
    place: (i64, String),
    light: Value,
    text: Box<[u8]>,
}

/// `"key":value`, after a comma unless it opens the object.
fn write_field(
    out: &mut Vec<u8>,
    key: &str,
    value: &impl serde::Serialize,
) -> Result<(), serde_json::Error> {
    if !out.ends_with(b"{") {
        out.push(b',');
    }
    write_pair(out, key, value)
}

fn write_pair(
    out: &mut Vec<u8>,
    key: &str,
    value: &impl serde::Serialize,
) -> Result<(), serde_json::Error> {
    serde_json::to_writer(&mut *out, key)?;
    out.push(b':');
    serde_json::to_writer(&mut *out, value)
}

#[cfg(test)]
#[path = "board_rows_tests.rs"]
mod tests;
