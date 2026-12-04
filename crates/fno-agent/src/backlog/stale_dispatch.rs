//! The node-stale-before-dispatch condition: a bug node older than seven
//! days whose cited paths a merged PR changed, with no recurrence since that
//! PR, closes with the PR as its evidence before a worker is spent on it.
//! The read is the freshness verdict advance never consulted before.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};

/// A node younger than this is still news, whatever merged.
pub const MIN_AGE_S: i64 = 7 * 86_400;

/// A PR merged more recently than this has had no time to recur.
pub const QUIET_S: i64 = 2 * 86_400;

fn ts_s(row: &Value, key: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(row.get(key)?.as_str()?)
        .ok()
        .map(|t| t.timestamp())
}

/// Whether the node's own trouble recurred after `since_s`. Only a
/// refusal-fold node has a recurrence the fleet measures, in the correction
/// journal. Any other node is unmeasured (None), so a quiet encounter list
/// never reads as a fixed bug. An unreadable journal is unmeasured too.
fn recurred(row: &Value, since_s: i64) -> Option<bool> {
    let key = row
        .get("origin_evidence")
        .and_then(Value::as_str)
        .filter(|k| k.starts_with("refusal-fold:"))?;
    let encountered = row
        .get("encounters")
        .and_then(Value::as_array)
        .is_some_and(|rows| rows.iter().any(|e| ts_s(e, "created_at") > Some(since_s)));
    if encountered {
        return Some(true);
    }
    crate::refusal_fold::recurred_since(key, since_s * 1000)
}

fn old_bug(row: &Value, now_s: i64) -> bool {
    row.get("type").and_then(Value::as_str) == Some("bug")
        && ts_s(row, "created_at").is_some_and(|c| now_s - c >= MIN_AGE_S)
}

/// The evidence line when dispatch should close `row` instead of spending a
/// worker, else None. `verdict` is `freshness::premise_verdict` for the row.
/// `recurred` reads the node's recurrence since the named PR merged, and a
/// None answer keeps the worker.
pub fn evidence(
    row: &Value,
    verdict: &Value,
    now_s: i64,
    recurred: impl FnOnce(i64) -> Option<bool>,
) -> Option<String> {
    if !old_bug(row, now_s) || verdict.get("verdict").and_then(Value::as_str) != Some("changed") {
        return None;
    }
    let named = verdict.get("evidence").and_then(Value::as_str)?;
    if !named.contains("(#") {
        return None;
    }
    let latest = verdict.get("latest_ts").and_then(Value::as_i64)?;
    if now_s - latest < QUIET_S {
        return None;
    }
    (!recurred(latest)?).then(|| format!("{named}; no recurrence since"))
}

/// The evidence for the node dispatch just picked. The git read runs only
/// for an old bug node, so every other pick pays one graph read.
pub fn stale_evidence(node_id: &str, cwd: Option<&str>, now_s: i64) -> Option<String> {
    let row = read_row(node_id, cwd)?;
    if !old_bug(&row, now_s) {
        return None;
    }
    let repo = Path::new(cwd.unwrap_or("."));
    let verdict = super::freshness::premise_verdict(repo, node_id, &row);
    evidence(&row, &verdict, now_s, |since| recurred(&row, since))
}

fn read_row(node_id: &str, cwd: Option<&str>) -> Option<Value> {
    let graph = super::settings::graph_path_at(cwd.map(Path::new));
    let query = super::RowQuery {
        filter: super::api::NodeFilter {
            id_in: Some(vec![node_id.to_string()]),
            ..Default::default()
        },
        ..Default::default()
    };
    super::graph_store::read_rows_where(&graph, &query)
        .ok()?
        .into_iter()
        .next()
}

/// Close the node with the evidence. `fno backlog reopen` reverses it.
pub fn close(node_id: &str, cwd: Option<&str>, evidence: &str) -> std::io::Result<()> {
    let mut cmd = Command::new("fno");
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.args([
        "backlog",
        "done",
        node_id,
        "--force",
        "--reason",
        &format!("stale before dispatch: {evidence}"),
    ])
    .stdin(Stdio::null());
    let out = crate::bounded_cmd::output_with_timeout_result(cmd, 30)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

#[cfg(test)]
#[path = "stale_dispatch_tests.rs"]
mod tests;
