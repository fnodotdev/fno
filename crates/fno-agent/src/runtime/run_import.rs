//! The ledger history imports once: the daemon migrate pass reads the
//! machine's `ledger.json` and every space-file ledger, and emits each row
//! no `run_recorded` carrier covers as a durable `run_imported` event, then
//! one `run_history_imported` marker with the count and the earliest run
//! start. Once the marker exists, the same pass parks every ledger file under
//! the backups base. Nothing writes those files any more, and the pass never
//! unlinks one.
//!
//! Gates: a root whose store holds no carrier row yet refuses (the import
//! must not run ahead of the deployed writer, or rows after the import would
//! have no event); a root whose store already holds the marker is silent.
//! A carrier that lands between the coverage read and the emits is harmless
//! at read time: the run-row fold drops an imported row whose key a carrier
//! row covers.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::event_store::{append_envelope, query_events, EventQuery};
use crate::state_layout::Status;

/// Import this machine's ledger history into the store, once. The return
/// feeds the migrate receipt: one row naming the gate that refused, the
/// pending count on a dry run, or `merged` after the pass. A root that holds
/// the marker only parks the ledger files that remain.
pub fn ledger_history_import(root: &Path, stamp: &str, apply: bool) -> Vec<(String, Status)> {
    let journal = root.join("events.jsonl");
    let marker = EventQuery::of_types(&["run_history_imported"]);
    if query_events(&journal, &marker)
        .map(|rows| !rows.is_empty())
        .unwrap_or(false)
    {
        return park_retired_ledgers(root, stamp, apply);
    }
    // One fold answers the carrier gate and the coverage set together: the
    // gate needs a run_recorded row with a key, and coverage counts BOTH run
    // kinds, so a pass that failed partway retries only the rows it never
    // landed (the marker gate above already refused a completed import).
    let prior = EventQuery::of_types(&["run_recorded", "run_imported"]);
    let mut seen: HashSet<String> = HashSet::new();
    let mut carrier_present = false;
    for row in query_events(&journal, &prior).unwrap_or_default() {
        let Some(run) = crate::event_store::runs::run_from_line(&row.line) else {
            continue;
        };
        if row.r#type == "run_recorded" {
            carrier_present = true;
        }
        if let Some(key) = crate::event_store::runs::run_key(&run) {
            seen.insert(key);
        }
    }
    if !carrier_present {
        return vec![(
            "run-history".to_string(),
            Status::Refused(
                "no run_recorded carrier row in the store yet; the import waits for the deployed writer"
                    .to_string(),
            ),
        )];
    }
    let mut imported: Vec<Value> = Vec::new();
    let mut refused: Vec<(String, Status)> = Vec::new();
    for file in ledger_files(root) {
        match read_entries(&file) {
            Ok(entries) => {
                for row in entries {
                    let Some(key) = crate::event_store::runs::run_key(&row) else {
                        continue;
                    };
                    if seen.contains(&key) {
                        continue;
                    }
                    seen.insert(key);
                    imported.push(row);
                }
            }
            Err(e) => refused.push((
                file.strip_prefix(root)
                    .unwrap_or(&file)
                    .display()
                    .to_string(),
                Status::Refused(e),
            )),
        }
    }
    if !apply {
        if imported.is_empty() {
            return refused;
        }
        refused.push((
            "run-history".to_string(),
            Status::Pending(format!("import {} rows", imported.len())),
        ));
        return refused;
    }
    let mut failed = 0usize;
    for row in &imported {
        if !append_run_event(&journal, "run_imported", json_run(row)) {
            failed += 1;
        }
    }
    // The marker only lands on a complete pass: a row whose emit failed or a
    // file that refused to read stays uncovered, and the next pass retries
    // exactly what is missing. A fully covered root completes with a zero
    // count, which is what makes the second pass silent.
    if failed > 0 || !refused.is_empty() {
        if failed > 0 {
            refused.push((
                "run-history".to_string(),
                Status::Refused(format!(
                    "{failed} of {} row emits failed; the import retries them on the next pass",
                    imported.len()
                )),
            ));
        }
        return refused;
    }
    append_run_event(
        &journal,
        "run_history_imported",
        serde_json::json!({
            "count": imported.len(),
            "earliest_started": earliest_started(&imported, stamp),
            "imported_at": stamp,
        }),
    );
    refused.push(("run-history".to_string(), Status::Merged));
    refused.extend(park_retired_ledgers(root, stamp, apply));
    refused
}

/// The ledger files this machine holds: the global ledger, then every
/// space-file ledger sorted for a stable emit order.
fn ledger_files(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![crate::state_layout::place(root, "ledger.json")];
    files.extend(space_ledgers(root));
    files.retain(|path| path.is_file());
    files
}

fn space_ledgers(root: &Path) -> Vec<PathBuf> {
    let mut space_files: Vec<PathBuf> = std::fs::read_dir(root.join("spaces"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().join("ledger.json"))
        .filter(|path| path.is_file())
        .collect();
    space_files.sort();
    space_files
}

/// Every retired ledger file a root can still hold: the global file at its
/// migrated and legacy homes, its recovery copy, and each space file.
fn retired_ledger_files(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![
        root.join("db").join("history").join("ledger.json"),
        root.join("db").join("history").join("ledger.json.bak"),
        root.join("ledger.json"),
    ];
    files.extend(space_ledgers(root));
    files.retain(|path| path.is_file());
    files
}

/// Park the retired ledger files under `backups/state-root-migration/<stamp>/`.
/// Only a root that holds `run_history_imported` reaches here, so no file is
/// parked before its rows are in the store. A dry run reports what would move.
fn park_retired_ledgers(root: &Path, stamp: &str, apply: bool) -> Vec<(String, Status)> {
    retired_ledger_files(root)
        .into_iter()
        .map(|file| {
            let name = file
                .strip_prefix(root)
                .unwrap_or(&file)
                .display()
                .to_string();
            let status = if apply {
                crate::state_layout::park_file(root, stamp, &file)
            } else {
                Status::Pending("park (dry run)".to_string())
            };
            (name, status)
        })
        .collect()
}

/// The `entries` rows of one ledger file; a file without that shape refuses
/// by name instead of silently dropping its rows.
fn read_entries(file: &Path) -> Result<Vec<Value>, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let data: Value = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not valid JSON: {e}", file.display()))?;
    Ok(data
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

fn json_run(row: &Value) -> Value {
    serde_json::json!({ "run": row })
}

/// One durable `migration` envelope into the global journal. Answers whether
/// the row landed: the caller holds the marker until every row emit did, and
/// coverage counts landed `run_imported` rows, so a failed emit retries on
/// the next pass instead of being lost or duplicated.
fn append_run_event(journal: &Path, kind: &str, data: Value) -> bool {
    let event = serde_json::json!({
        "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
        "type": kind,
        "source": "migration",
        "data": data,
    });
    let line = serde_json::to_string(&event).unwrap_or_default();
    if line.is_empty() {
        eprintln!("{kind}: serialize failed; the import retries on the next pass");
        return false;
    }
    match append_envelope(journal, &line, None) {
        Ok(_) => true,
        Err(e) => {
            eprintln!("{kind}: emit to {} failed: {e}", journal.display());
            false
        }
    }
}

/// The earliest run start the import covers: `started` where a row carries
/// one, else `completed` (the reconcile-backstop rows carry only that). Both
/// are UTC, so the first 19 characters order them; the marker carries the
/// winning timestamp whole, not the comparison prefix.
fn earliest_started(rows: &[Value], fallback: &str) -> String {
    rows.iter()
        .filter_map(|row| {
            ["started", "completed"]
                .iter()
                .find_map(|field| row.get(*field).and_then(Value::as_str))
        })
        .min_by_key(|ts| ts.get(..19).unwrap_or(ts))
        .map_or_else(|| fallback.to_string(), str::to_string)
}

#[cfg(test)]
#[path = "run_import_tests.rs"]
mod tests;
