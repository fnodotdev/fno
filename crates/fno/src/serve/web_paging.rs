//! `/hq/decisions.json` in pages. The whole log (4,287 rows, 3.7 MB) once
//! went to the page on every open to draw 300; now the filters run here, the
//! page asks `limit` rows from `offset`, and the log read is cached until the
//! decisions store changes on disk.

use crate::decisions_overlay::DecisionRow;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// Rows per page when the caller names no `limit`.
const PAGE: usize = 100;

/// The store's change stamp: mtime and length of the database and its
/// write-ahead log, which takes the writes between checkpoints.
type Stamp = Vec<(u64, u64)>;

/// The page's ask: the token, one page from `offset`, and the filters. An
/// empty filter reads as unset.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct DecisionsQuery {
    pub(crate) t: Option<String>,
    #[serde(default)]
    lane: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    audit: String,
    offset: Option<usize>,
    limit: Option<usize>,
}

/// Why the decisions read failed, in the words the page shows.
pub(crate) struct PageError(pub(crate) String);

static CACHE: Mutex<Option<(Stamp, Arc<Vec<DecisionRow>>)>> = Mutex::new(None);

fn stamp() -> Stamp {
    let db = crate::model_catalog::state_dir().join("decisions.db");
    let wal = db.with_extension("db-wal");
    [db, wal]
        .iter()
        .map(|p| {
            p.metadata().map_or((0, 0), |m| {
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos() as u64);
                (mtime, m.len())
            })
        })
        .collect()
}

/// Every decision, from the cache while the store is unchanged.
fn rows() -> Result<Arc<Vec<DecisionRow>>, PageError> {
    let now = stamp();
    if let Some((held, rows)) = CACHE.lock().ok().and_then(|c| c.clone()) {
        if held == now {
            return Ok(rows);
        }
    }
    let rows = Arc::new(crate::decisions_overlay::load().map_err(PageError)?);
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((now, rows.clone()));
    }
    Ok(rows)
}

/// The author bucket the page filters on: the user, an agent, or unknown.
fn author(r: &DecisionRow) -> &'static str {
    match r.authority_source.as_deref() {
        Some("chat_attested" | "operator") => "user",
        Some(s) if s != "unproven" => "agent",
        _ => "?",
    }
}

/// One page of decisions, newest first, after the `lane`, `state`,
/// `author` and `audit` filters. `total` counts the filtered rows, `all`
/// the log, so the page can say how many remain.
pub(crate) fn decisions_page(q: &DecisionsQuery) -> Result<Value, PageError> {
    let rows = rows()?;
    let reviewed = crate::decisions_overlay::load_reviewed(&crate::decisions_table::store_path());
    let audit = q.audit == "1";
    let mut shown: Vec<&DecisionRow> = rows
        .iter()
        .filter(|r| q.lane.is_empty() || r.lane == q.lane)
        .filter(|r| q.state.is_empty() || r.lifecycle == q.state)
        .filter(|r| q.author.is_empty() || author(r) == q.author)
        .filter(|r| {
            !audit
                || ((r.lane == "unattributed" || author(r) == "?")
                    && !reviewed.contains(&r.decision_id))
        })
        .collect();
    shown.sort_by(|a, b| b.ts.cmp(&a.ts));
    let total = shown.len();
    let offset = q.offset.unwrap_or(0);
    let page: Vec<&DecisionRow> = shown
        .into_iter()
        .skip(offset)
        .take(q.limit.unwrap_or(PAGE))
        .collect();
    Ok(json!({
        "decisions": page,
        "reviewed": reviewed,
        "offset": offset,
        "total": total,
        "all": rows.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authors_bucket_like_the_page() {
        let row = |source: Option<&str>| DecisionRow {
            authority_source: source.map(str::to_string),
            ..DecisionRow::default()
        };
        assert_eq!(author(&row(Some("operator"))), "user");
        assert_eq!(author(&row(Some("lead"))), "agent");
        assert_eq!(author(&row(Some("unproven"))), "?");
        assert_eq!(author(&row(None)), "?");
    }
}
