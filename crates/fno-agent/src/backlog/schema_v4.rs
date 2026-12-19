//! Schema 4: every table carries `created_at` and `updated_at`, every
//! timestamp column refuses a value that is not UTC ISO-8601, every harness,
//! model and session id points at an entity row, and relations point at real
//! nodes. The DDL lives with each owning module; this file holds the shared
//! column helpers and the one-way schema-3 migration that runs inside
//! `backlog::open`. docs/architecture/graph-db-schema.md is the reference.

use rusqlite::{Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The one spelling the store writes for its own timestamps.
pub const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";

/// The named CHECK a timestamp column carries, so a refusal names the column.
pub fn iso(table: &str, column: &str) -> String {
    format!(
        "CONSTRAINT {table}_{column}_iso CHECK ({column} IS NULL OR (datetime({column}) IS NOT NULL
           AND ({column} GLOB '*Z' OR {column} GLOB '*+00:00')))"
    )
}

/// The store-owned created_at and updated_at columns with their CHECKs.
/// Appended after a table's last column definition.
pub fn stamps(table: &str) -> String {
    format!(
        ",
  created_at TEXT NOT NULL DEFAULT ({NOW}),
  updated_at TEXT NOT NULL DEFAULT ({NOW}),
  {},
  {}",
        iso(table, "created_at"),
        iso(table, "updated_at")
    )
}

/// The store-owned updated_at column alone, for a table whose created_at
/// is a wire field it already carries.
pub fn updated(table: &str) -> String {
    format!(
        ",
  updated_at TEXT NOT NULL DEFAULT ({NOW}),
  {}",
        iso(table, "updated_at")
    )
}

/// The updated_at trigger: a write that did not set updated_at itself gets
/// the current time. `recursive_triggers` is off, so the inner UPDATE does
/// not re-fire it.
pub fn touch(table: &str) -> String {
    format!(
        "CREATE TRIGGER IF NOT EXISTS {table}_touch AFTER UPDATE ON {table}
         WHEN NEW.updated_at IS OLD.updated_at BEGIN
           UPDATE {table} SET updated_at = {NOW} WHERE rowid = NEW.rowid;
         END;\n"
    )
}

/// The node_claims mirror table exactly as schema 4 shipped it. The v4
/// migration's copy step still writes it; the mirror itself is retired and
/// nodes::ensure_table drops it on the open right after the migration.
pub fn v4_node_claims_ddl() -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS node_claims (
  node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
  locked_by TEXT, harness TEXT REFERENCES harnesses(id),
  harness_session TEXT REFERENCES agent_sessions(id), created_at TEXT{},
  {}
);",
        updated("node_claims"),
        iso("node_claims", "created_at")
    )
}

/// A value in the one form a UTC ISO-8601 CHECK accepts: `Z` or `+00:00`
/// and a parse. The model's legacy-key fold uses it, so a folded value
/// always passes the column's CHECK.
pub fn is_utc_iso(value: &str) -> bool {
    (value.ends_with('Z') || value.ends_with("+00:00"))
        && chrono::DateTime::parse_from_rfc3339(value).is_ok()
}

/// SQL for "this expression is a UTC ISO-8601 string", the CHECK's rule.
pub(crate) fn iso_sql(expr: &str) -> String {
    format!("(datetime({expr}) IS NOT NULL AND ({expr} GLOB '*Z' OR {expr} GLOB '*+00:00'))")
}

/// SQL normalizing a timestamp expression to the store's own form, NULL
/// when it does not parse.
pub(crate) fn norm_sql(expr: &str) -> String {
    format!("strftime('%Y-%m-%dT%H:%M:%fZ', {expr})")
}

/// The schema-3 tables the migration rebuilds, in copy order.
const V3_TABLES: &[&str] = &[
    "graph_meta",
    "nodes",
    "nodes_raw",
    "node_claims",
    "node_dispatch",
    "node_provenance",
    "supersessions",
    "sessions",
    "comments",
    "encounters",
    "pull_requests",
    "relations",
    "decisions",
    "node_decisions",
    "findings",
];

pub(crate) fn table_exists(connection: &Connection, name: &str) -> Result<bool, String> {
    connection
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |_| Ok(()),
        )
        .optional()
        .map(|found| found.is_some())
        .map_err(|error| error.to_string())
}

/// A store still in the schema-3 shape: a nodes table with no updated_at.
/// Shape, not the version string, decides, so no backend or version path
/// can skip the rebuild.
pub fn needs_migration(connection: &Connection) -> Result<bool, String> {
    if !table_exists(connection, "nodes")? {
        return Ok(false);
    }
    let has: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('nodes') WHERE name = 'updated_at'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    Ok(has == 0)
}

/// Where the pre-migration snapshot lands. The name avoids the `graph.db.`
/// prefix, so the hourly rotation never deletes it.
fn snapshot_path(graph: &Path) -> Result<PathBuf, String> {
    let parent = graph
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", graph.display()))?;
    let dir = parent.join("backups");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    Ok(dir.join(format!(
        "graph-pre-v4.db.{}",
        crate::graph_store::backup_stamp()
    )))
}

/// Counts the migration writes into `graph_meta.schema_v4_report`.
#[derive(Default, serde::Serialize)]
pub struct Report {
    pub snapshot: String,
    pub entities_created: i64,
    pub legacy_session_ids: i64,
    pub harness_conflicts: i64,
    pub quoted_at_fixed: i64,
    pub at_kept_in_extras: i64,
    pub relations_parked: i64,
    pub relations_dropped: i64,
    pub provenance_promoted: i64,
    pub cost_nodes_promoted: i64,
    pub cost_nodes_kept_in_extras: i64,
}

/// The one-way schema-3 to schema-4 rebuild. Runs in `backlog::open`
/// before the tables are ensured. Exactly one opener migrates: the shape is
/// re-read under the IMMEDIATE lock, and a loser returns with no snapshot
/// and no rebuild. A foreign_key_check failure rolls everything back and
/// names the row, the snapshot, and the rollback steps.
pub fn migrate_if_needed(connection: &mut Connection, graph: &Path) -> Result<(), String> {
    if !needs_migration(connection)? {
        return Ok(());
    }
    // foreign_keys cannot change inside a transaction, and the legacy
    // rename keeps the schema-3 tables' FK text pointing at the names the
    // new tables take.
    connection
        .execute_batch("PRAGMA foreign_keys=OFF; PRAGMA legacy_alter_table=ON;")
        .map_err(|error| error.to_string())?;
    // A second opener waits out the whole rebuild instead of failing busy.
    connection
        .busy_timeout(Duration::from_secs(120))
        .map_err(|error| error.to_string())?;
    let outcome = migrate_locked(connection, graph);
    let restored = connection
        .execute_batch("PRAGMA foreign_keys=ON; PRAGMA legacy_alter_table=OFF;")
        .map_err(|error| error.to_string())
        .and_then(|()| {
            connection
                .busy_timeout(Duration::from_secs(5))
                .map_err(|error| error.to_string())
        });
    outcome.and(restored)
}

fn migrate_locked(connection: &mut Connection, graph: &Path) -> Result<(), String> {
    let transaction = connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|error| error.to_string())?;
    if !needs_migration(&transaction)? {
        return Ok(());
    }
    let snapshot = snapshot_path(graph)?;
    // VACUUM INTO cannot run inside a transaction, so a second read-only
    // connection writes the snapshot of the committed schema-3 state while
    // this one holds the write lock.
    {
        let reader = Connection::open_with_flags(
            super::database_path(graph),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|error| error.to_string())?;
        reader
            .execute("VACUUM INTO ?1", [snapshot.display().to_string()])
            .map_err(|error| format!("schema v4 snapshot {}: {error}", snapshot.display()))?;
    }
    let mut report = Report {
        snapshot: snapshot.display().to_string(),
        ..Report::default()
    };
    rebuild(&transaction, &mut report).map_err(|error| failure(&snapshot, &error))?;
    let violations = foreign_key_violations(&transaction)?;
    if !violations.is_empty() {
        return Err(failure(
            &snapshot,
            &format!("foreign_key_check: {}", violations.join("; ")),
        ));
    }
    let current: i64 = super::meta(&transaction, "schema_version")?
        .and_then(|raw| raw.parse::<i64>().ok())
        .unwrap_or(2);
    // A schema-2 stamp stays for the json-backend rebuild that follows in
    // the same open; it stamps schema 4 itself.
    if current >= 3 {
        super::stamp_meta(&transaction, "schema_version", super::SCHEMA_VERSION)?;
    }
    let report = serde_json::to_string(&report).map_err(|error| error.to_string())?;
    super::stamp_meta(&transaction, "schema_v4_report", &report)?;
    transaction.commit().map_err(|error| error.to_string())
}

fn failure(snapshot: &Path, error: &str) -> String {
    format!(
        "schema v4 migration refused and rolled back: {error}. Nothing changed; the \
         pre-migration snapshot is {}. Fix what the error names with the previous \
         release, then retry. See docs/architecture/graph-db-schema.md for the rollback steps.",
        snapshot.display()
    )
}

fn foreign_key_violations(connection: &Connection) -> Result<Vec<String>, String> {
    let mut statement = connection
        .prepare("PRAGMA foreign_key_check")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok(format!(
                "{} rowid {} -> {}",
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?
                    .map_or("?".to_string(), |id| id.to_string()),
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|error| error.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|error| error.to_string())?);
        if out.len() >= 10 {
            break;
        }
    }
    Ok(out)
}

fn rebuild(connection: &Connection, report: &mut Report) -> Result<(), String> {
    // A schema-2 store has no extras columns yet; the copies read them.
    for add in [
        super::sessions::migrate_add_extras,
        super::comments::migrate_add_extras,
        super::encounters::migrate_add_extras,
        super::pull_requests::migrate_add_extras,
    ] {
        add(connection)?;
    }
    let present: Vec<&str> = V3_TABLES
        .iter()
        .copied()
        .filter(|table| table_exists(connection, table).unwrap_or(false))
        .collect();
    // Indexes and triggers on the old tables keep their names through a
    // rename; drop them so the new tables can take the same names.
    let mut owned = Vec::new();
    {
        let mut statement = connection
            .prepare(
                "SELECT type, name, tbl_name FROM sqlite_master
                 WHERE type IN ('index', 'trigger') AND sql IS NOT NULL",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| error.to_string())?;
        for row in rows {
            owned.push(row.map_err(|error| error.to_string())?);
        }
    }
    for (kind, name, table) in owned {
        if present.contains(&table.as_str()) {
            connection
                .execute_batch(&format!(
                    "DROP {} IF EXISTS \"{name}\";",
                    kind.to_uppercase()
                ))
                .map_err(|error| error.to_string())?;
        }
    }
    for table in &present {
        connection
            .execute_batch(&format!("ALTER TABLE {table} RENAME TO {table}_v3;"))
            .map_err(|error| error.to_string())?;
    }
    // The new tables, with no triggers yet: the copies below must not
    // fire updated_at, entity or relation triggers.
    for ddl in [
        super::graph_meta_ddl(),
        super::entities::ddl(),
        super::nodes::ddl(),
        // The v4 migration owns this table's birth: the copy step below
        // still writes it, and nodes::ensure_table drops it right after
        // ensure on every open (the mirror retires under the migration,
        // never under an edited v4 step).
        v4_node_claims_ddl(),
        super::sessions::ddl(),
        super::comments::ddl(),
        super::encounters::ddl(),
        super::pull_requests::ddl(),
        super::relations::ddl(),
        super::decisions::ddl(),
        super::costs::ddl(),
        super::findings::ddl(),
    ] {
        connection
            .execute_batch(&ddl)
            .map_err(|error| error.to_string())?;
    }
    let (made, legacy, conflicts) = super::entities::backfill_from_v3(connection)?;
    report.entities_created = made;
    report.legacy_session_ids = legacy;
    report.harness_conflicts = conflicts;
    super::copy_graph_meta_from_v3(connection)?;
    report.provenance_promoted = super::nodes::copy_from_v3(connection)?;
    let (fixed, kept) = super::sessions::copy_from_v3(connection)?;
    report.quoted_at_fixed = fixed;
    report.at_kept_in_extras = kept;
    super::comments::copy_from_v3(connection)?;
    super::encounters::copy_from_v3(connection)?;
    super::pull_requests::copy_from_v3(connection)?;
    let (parked, dropped) = super::relations::copy_from_v3(connection)?;
    report.relations_parked = parked;
    report.relations_dropped = dropped;
    if present.contains(&"decisions") {
        super::decisions::copy_from_v3(connection, present.contains(&"node_decisions"))?;
    }
    if present.contains(&"findings") {
        super::findings::copy_from_v3(connection)?;
    }
    let (promoted, kept) = super::costs::promote_from_extras(connection)?;
    super::nodes::strip_extras_key(connection, "cost_sessions", &promoted)?;
    report.cost_nodes_promoted = promoted.len() as i64;
    report.cost_nodes_kept_in_extras = kept;
    for table in &present {
        connection
            .execute_batch(&format!("DROP TABLE {table}_v3;"))
            .map_err(|error| error.to_string())?;
    }
    super::ensure_triggers(connection)?;
    super::search::ensure_table(connection)?;
    super::search::rebuild(connection)?;
    Ok(())
}

#[cfg(test)]
#[path = "schema_v4_tests.rs"]
mod tests;
