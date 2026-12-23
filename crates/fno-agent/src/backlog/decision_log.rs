//! The readable decision log: one markdown file beside the project's plans
//! dir (`<plans dir>/../decision-log.md`), rewritten on every law write,
//! retract, restore and renew. `fno backlog decisions --log` rewrites it on
//! demand and prints its path. The decision store stays the record; this file
//! is where a person reads what was decided.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

/// A retired ruling stays in the log this long, so a reader sees what died.
const RETIRED_DAYS: i64 = 30;

/// The listing fields the log prints, read once per row.
#[derive(Deserialize, Default)]
#[serde(default)]
struct LogRow {
    decision_id: String,
    number: Option<String>,
    lane: String,
    lifecycle: String,
    subject: Option<String>,
    ts: String,
    authority_source: Option<String>,
    proof: Option<String>,
    scope: Option<String>,
    decision: String,
    superseded_by: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum LogError {
    #[error("no plans dir resolves for this project")]
    NoPlansDir,
    #[error("{0} is outside the test temp dir")]
    OutsideTestDir(PathBuf),
    #[error("the decision store is unreadable ({0})")]
    Store(String),
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
}

/// The log's path for the project at the working directory.
pub(crate) fn log_path() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let anchor = crate::paths::canonical_repo_root(&cwd).unwrap_or(cwd);
    let plans = crate::plans_path::plans_content_dir(&anchor)?;
    Some(plans.parent()?.join("decision-log.md"))
}

fn bullet(row: &LogRow) -> String {
    let id = row.number.as_deref().unwrap_or(&row.decision_id);
    let day = row.ts.get(..10).unwrap_or("");
    let mut authority = row.authority_source.clone().unwrap_or_default();
    if let Some(proof) = row.proof.as_deref().filter(|p| *p != authority) {
        authority.push_str(&format!(" ({proof})"));
    }
    let mut line = format!(
        "- **{id}** {day}, {authority}, {}: {}",
        row.scope.as_deref().unwrap_or("project"),
        crate::law_match::one_line(&row.decision, 600)
    );
    if let Some(by) = &row.superseded_by {
        line.push_str(&format!(" (superseded by {})", crate::numbers::display(by)));
    }
    line
}

/// The log's markdown over decision rows (newest first, the listing order).
pub(crate) fn render(rows: &[Value], now: chrono::DateTime<chrono::Utc>) -> String {
    let rulings: Vec<LogRow> = rows
        .iter()
        .filter_map(|r| LogRow::deserialize(r).ok())
        // Stored rows predate the user/agent rename; both spellings read as
        // the same lane.
        .filter(|r| matches!(r.lane.as_str(), "law" | "user" | "unattributed"))
        .collect();
    let live: Vec<&LogRow> = rulings.iter().filter(|r| r.lifecycle == "live").collect();
    // Subjects keep the order of their newest live ruling.
    let mut order: Vec<&str> = Vec::new();
    let mut by_subject: BTreeMap<&str, Vec<&LogRow>> = BTreeMap::new();
    for row in &live {
        let subject = row
            .subject
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("(no subject)");
        if !by_subject.contains_key(subject) {
            order.push(subject);
        }
        by_subject.entry(subject).or_default().push(row);
    }
    let cutoff = (now - chrono::Duration::days(RETIRED_DAYS))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let retired: Vec<&LogRow> = rulings
        .iter()
        .filter(|r| matches!(r.lifecycle.as_str(), "superseded" | "retracted" | "expired"))
        .filter(|r| r.ts >= cutoff)
        .collect();
    let mut out = format!(
        "---\ntitle: Decision log\ngenerated: {}\nsource: fno backlog decisions\nnote: generated on every decision write; regenerate with `fno backlog decisions --log`, never edit\n---\n\n# Decision log\n\n{} live ruling(s) under {} subject(s). Read one with `fno backlog decisions <id>`.\n\n## Live rulings\n",
        now.format("%Y-%m-%dT%H:%M:%SZ"),
        live.len(),
        order.len()
    );
    for subject in order {
        out.push_str(&format!("\n### {subject}\n\n"));
        for row in by_subject.get(subject).into_iter().flatten() {
            out.push_str(&bullet(row));
            out.push('\n');
        }
    }
    out.push_str(&format!("\n## Retired in the last {RETIRED_DAYS} days\n\n"));
    if retired.is_empty() {
        out.push_str("None.\n");
    }
    for row in retired {
        out.push_str(&format!("{} [{}]\n", bullet(row), row.lifecycle));
    }
    out
}

/// Rewrite the log.
pub(crate) fn write_log() -> Result<PathBuf, LogError> {
    let path = log_path().ok_or(LogError::NoPlansDir)?;
    if cfg!(test) && !crate::paths::under_temp_dir(&path) {
        return Err(LogError::OutsideTestDir(path));
    }
    let rows = crate::backlog::decisions_cli::all_rows_for_log()
        .map_err(|e| LogError::Store(format!("{e:?}")))?;
    let text = render(&rows, chrono::Utc::now());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| LogError::Io(dir.to_path_buf(), e))?;
    }
    let tmp = path.with_extension("md.tmp");
    std::fs::write(&tmp, text).map_err(|e| LogError::Io(tmp.clone(), e))?;
    std::fs::rename(&tmp, &path).map_err(|e| LogError::Io(path.clone(), e))?;
    Ok(path)
}

/// The best-effort rewrite after a law write: a failure is one stderr line.
pub(crate) fn refresh() {
    if let Err(reason) = write_log() {
        eprintln!("decision: decision log not rewritten ({reason})");
    }
    // Every door that changes a decision's state lands here, so the reach
    // copies follow the live set from the same call.
    crate::backlog::decision_reach::sync();
}

/// [`refresh`] after a door that changed a law's state; the door's exit code
/// passes through.
pub(crate) fn refresh_after(code: i32) -> i32 {
    if code == 0 {
        refresh();
    }
    code
}

/// `fno backlog decisions --log`.
pub(crate) fn run_log() -> i32 {
    match write_log() {
        Ok(path) => {
            println!("{}", path.display());
            0
        }
        Err(reason) => {
            eprintln!("backlog decisions: cannot write the decision log: {reason}");
            1
        }
    }
}

#[cfg(test)]
#[path = "decision_log_tests.rs"]
mod tests;
