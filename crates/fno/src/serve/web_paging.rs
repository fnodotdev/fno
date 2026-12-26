//! `/hq/decisions.json` in pages. The whole log (4,287 rows, 3.7 MB) once
//! went to the page on every open to draw 300; now the filters run here, the
//! page asks `limit` rows from `offset`, and the log read is cached until the
//! decisions store changes on disk.

use crate::decisions_overlay::DecisionRow;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Rows per page when the caller names no `limit`.
const PAGE: usize = 100;

/// The store's change stamp: mtime and length of the database and its
/// write-ahead log, which takes the writes between checkpoints.
type Stamp = Vec<(u64, u64)>;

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
fn rows() -> Result<Arc<Vec<DecisionRow>>, String> {
    let now = stamp();
    if let Some((held, rows)) = CACHE.lock().ok().and_then(|c| c.clone()) {
        if held == now {
            return Ok(rows);
        }
    }
    let rows = Arc::new(crate::decisions_overlay::load()?);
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
pub(crate) fn decisions_page(q: &HashMap<String, String>) -> Result<Value, String> {
    let rows = rows()?;
    let reviewed = crate::decisions_overlay::load_reviewed(&crate::decisions_table::store_path());
    let pick = |k: &str| q.get(k).map(String::as_str).filter(|v| !v.is_empty());
    let num = |k: &str, d: usize| pick(k).and_then(|v| v.parse().ok()).unwrap_or(d);
    let audit = pick("audit") == Some("1");
    let mut shown: Vec<&DecisionRow> = rows
        .iter()
        .filter(|r| pick("lane").is_none_or(|l| r.lane == l))
        .filter(|r| pick("state").is_none_or(|s| r.lifecycle == s))
        .filter(|r| pick("author").is_none_or(|a| author(r) == a))
        .filter(|r| {
            !audit
                || ((r.lane == "unattributed" || author(r) == "?")
                    && !reviewed.contains(&r.decision_id))
        })
        .collect();
    shown.sort_by(|a, b| b.ts.cmp(&a.ts));
    let total = shown.len();
    let offset = num("offset", 0);
    let page: Vec<&DecisionRow> = shown
        .into_iter()
        .skip(offset)
        .take(num("limit", PAGE))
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
