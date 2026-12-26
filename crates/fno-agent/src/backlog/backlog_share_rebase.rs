//! What a refused send does for the node it named: read the node from the
//! primary, put this machine's queued changes on top ([`super::merge`]), and
//! queue the difference again. A change the primary did not keep goes to its
//! writer by mail. A node that keeps failing waits, and the rest of the queue
//! goes on without it.

use super::merge::{self, Kept, Loss, NodeRows, Row};
use super::{
    column_info, drop_sent, match_all, owner, queue, quoted, remove, replace, retain_refused,
    shared_columns, stamp_fresh, Change, Op, Queued, SqlValue, Writers, NODE_TABLES, SENDING,
};
use crate::backlog::StoreDbError;
use crate::store_remote::Remote;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// How long a node that failed every send of one flush waits for the next try.
const WAIT_MS: i64 = 60_000;
/// A node that waits longer than this gives one mail to its writer.
const TELL_AFTER_MS: i64 = 3_600_000;
/// Sends one mail gets, one try a minute, before the text goes to stderr.
const MAIL_TRIES: i64 = 60;
/// How far two machines' clocks can stand apart in the change log.
const CLOCK_SLACK_MS: i64 = 600_000;

/// The fields `fno backlog update` sets, for the command a mail names.
const SETTABLE: &[&str] = &[
    "audience",
    "details",
    "difficulty",
    "dispatch_brief",
    "domain",
    "done_means",
    "model",
    "parent",
    "plan_path",
    "priority",
    "size",
    "title",
    "type",
    "why",
];

pub(super) const LOCAL_DDL: &str = "CREATE TABLE IF NOT EXISTS main.backlog_waiting (
  node TEXT PRIMARY KEY,
  since INTEGER NOT NULL,
  next_at INTEGER NOT NULL,
  told INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS main.backlog_mail (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  session TEXT,
  node TEXT NOT NULL,
  parent TEXT,
  body TEXT NOT NULL,
  tries INTEGER NOT NULL DEFAULT 0
);";

/// What one rebase did for its node.
pub(super) struct Rebased {
    pub node: String,
    /// A change to the life of the node, such as a close, was not kept.
    pub lost_life: bool,
}

fn now_ms() -> i64 {
    crate::backlog::now_ms() as i64
}

/// The primary's rows of `node`, every table in one read.
fn fetch(
    remote: &Remote,
    columns: &BTreeMap<String, Vec<String>>,
    node: &str,
) -> Result<NodeRows, StoreDbError> {
    let tables: Vec<_> = NODE_TABLES
        .iter()
        .filter_map(|(table, key)| columns.get(*table).map(|names| (*table, *key, names)))
        .collect();
    let steps: Vec<_> = tables
        .iter()
        .map(|(table, key, names)| {
            let sql = select(table, key, names);
            (sql, vec![SqlValue::Text(node.to_string())])
        })
        .collect();
    let replies = remote.transaction(&steps).map_err(|(_, error)| error)?;
    let mut out = NodeRows::new();
    for ((table, _, names), reply) in tables.iter().zip(replies) {
        let row = |values: Vec<SqlValue>| names.iter().cloned().zip(values).collect::<Row>();
        let rows: Vec<Row> = reply.rows.into_iter().map(row).collect();
        if !rows.is_empty() {
            out.insert(table.to_string(), rows);
        }
    }
    Ok(out)
}

fn select(table: &str, key: &str, names: &[String]) -> String {
    let order = if names.iter().any(|n| n == "seq") {
        " ORDER BY seq"
    } else {
        ""
    };
    format!(
        "SELECT {} FROM \"{table}\" WHERE \"{key}\" = ?1{order}",
        quoted(names)
    )
}

/// This machine's rows of `node`.
fn held(
    connection: &Connection,
    columns: &BTreeMap<String, Vec<String>>,
    node: &str,
) -> Result<NodeRows, StoreDbError> {
    let mut out = NodeRows::new();
    for (table, key) in NODE_TABLES {
        let Some(names) = columns.get(*table) else {
            continue;
        };
        let mut statement = connection.prepare(&select(table, key, names))?;
        let rows = statement
            .query_map([node], |row| {
                (0..names.len())
                    .map(|i| row.get_ref(i).map(SqlValue::from))
                    .collect::<Result<Vec<_>, _>>()
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if !rows.is_empty() {
            let row = |values: Vec<SqlValue>| names.iter().cloned().zip(values).collect::<Row>();
            out.insert(table.to_string(), rows.into_iter().map(row).collect());
        }
    }
    Ok(out)
}

/// Why the primary holds no row for a node this machine changed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Absent {
    /// It never arrived, so it is sent whole.
    NeverSent,
    /// It was there and a peer deleted it.
    Deleted,
    /// Nothing proves either one.
    Unknown,
}

/// The value of `column` in one side, `o` or `n`, of the change-log row `op`.
fn logged(side: &str, column: &str) -> String {
    format!(
        "(SELECT json_extract(v.value, '$.value') FROM json_each(op.value, '$.c') AS c
          JOIN json_each(op.value, '$.{side}') AS v ON v.key = c.key
          WHERE c.value = '{column}')"
    )
}

/// The change-log row `op` is the node row of `?1`. Other rows name a node
/// too, as a parent or in a relation. The log can hold any number of those.
fn of_node() -> String {
    format!(
        "instr(ops, ?1) > 0 AND json_extract(op.value, '$.t') = 'nodes'
         AND ?1 IN ({}, {})",
        logged("o", "id"),
        logged("n", "id")
    )
}

/// Judge an absent node by proof only. The change log names every node row it
/// carried, so a node it names was there. A node younger than the whole log
/// that the log does not name never arrived.
fn judge_absent(
    remote: &Remote,
    node: &str,
    mine: &[Queued],
    local: &NodeRows,
) -> Result<Absent, StoreDbError> {
    let is_node = |c: &Change| c.table == "nodes";
    if mine
        .iter()
        .any(|q| is_node(&q.change) && q.change.op == Op::Insert)
    {
        return Ok(Absent::NeverSent);
    }
    // A sync brings a peer's delete to the local row too.
    let Some(row) = merge::rows_of(local, "nodes").first() else {
        return Ok(Absent::Deleted);
    };
    let named = remote.execute(
        &format!(
            "SELECT 1 FROM backlog_changes, json_each(ops) AS op WHERE {} LIMIT 1",
            of_node()
        ),
        &[SqlValue::Text(node.to_string())],
    )?;
    if !named.rows.is_empty() {
        return Ok(Absent::Deleted);
    }
    let oldest = remote.execute("SELECT at FROM backlog_changes ORDER BY seq LIMIT 1", &[])?;
    let oldest = oldest.rows.first().and_then(|r| r.first()?.integer());
    let born = merge::cell(row, "created_at")
        .and_then(SqlValue::text)
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.timestamp_millis());
    Ok(match (born, oldest) {
        (Some(born), Some(oldest)) if born > oldest + CLOCK_SLACK_MS => Absent::NeverSent,
        _ => Absent::Unknown,
    })
}

/// The machine that set the hold the primary has on `node`. A joined
/// hold names it, because its setter has no session in the shared rows.
fn hold_origin(
    remote: &Remote,
    node: &str,
    theirs: &NodeRows,
) -> Result<Option<String>, StoreDbError> {
    let extras = merge::rows_of(theirs, "nodes")
        .first()
        .and_then(|row| merge::cell(row, "extras")?.text());
    if !extras.is_some_and(|text| text.contains("\"dispatch_hold\":{")) {
        return Ok(None);
    }
    let sent = remote.execute(
        &format!(
            "SELECT origin FROM backlog_changes, json_each(ops) AS op
             WHERE instr(ops, 'dispatch_hold') > 0 AND {}
               AND json_extract({new}, '$.dispatch_hold') IS NOT NULL
               AND json_extract({new}, '$.dispatch_hold')
                   IS NOT json_extract({old}, '$.dispatch_hold')
             ORDER BY seq DESC LIMIT 1",
            of_node(),
            new = logged("n", "extras"),
            old = logged("o", "extras"),
        ),
        &[SqlValue::Text(node.to_string())],
    )?;
    let origin = sent.rows.first().and_then(|row| row.first()?.text());
    Ok(origin.map(str::to_string))
}

/// Rebase this machine's queued changes to `node` onto the primary's rows.
/// `Ok(None)`: a case the merge does not know, and nothing was changed.
pub(super) fn rebase(
    remote: &Remote,
    connection: &mut Connection,
    node: &str,
    batch: &str,
    error: &str,
) -> Result<Option<Rebased>, StoreDbError> {
    let columns = shared_columns(connection)?;
    let mut keys = BTreeMap::new();
    for (table, _) in NODE_TABLES {
        let names = column_info(connection, table)?;
        let key = names.into_iter().filter(|(_, pk)| *pk > 0);
        keys.insert(table.to_string(), key.map(|(name, _)| name).collect());
    }
    // The primary is read before the local transaction opens.
    let theirs = fetch(remote, &columns, node)?;
    let absent = if theirs.contains_key("nodes") || theirs.contains_key("nodes_raw") {
        None
    } else {
        let mine = queued_for(connection, node)?;
        let local = held(connection, &columns, node)?;
        Some(judge_absent(remote, node, &mine, &local)?)
    };

    let holder = hold_origin(remote, node, &theirs)?;

    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mine = queued_for(&transaction, node)?;
    let local = held(&transaction, &columns, node)?;
    let changes: Vec<Change> = mine.iter().map(|q| q.change.clone()).collect();
    let writers: BTreeSet<String> = mine.iter().flat_map(Queued::writers).collect();
    let parent = merge::rows_of(&local, "nodes")
        .first()
        .and_then(|row| merge::cell(row, "parent_id")?.text())
        .map(str::to_string);
    let mut next = Vec::new();
    let mut losses = Vec::new();
    let mut said = String::new();
    match absent {
        None => {
            let Some(merged) = merge::merge(&changes, &local, &theirs) else {
                return Ok(None);
            };
            put(&transaction, node, &local, &merged.rows)?;
            next = merge::difference(&theirs, &merged.rows, &keys);
            losses = merged.losses;
            said = lost_text(node, &losses, holder.as_deref());
        }
        Some(Absent::NeverSent) => next = merge::difference(&theirs, &local, &keys),
        Some(Absent::Deleted) => {
            losses = merge::all_lost(&changes);
            put(&transaction, node, &local, &NodeRows::new())?;
            said = format!(
                "{node} was deleted on the shared backlog. Your change to it is gone: {}. \
                 File the task again if it is still needed.",
                named(losses.iter())
            );
        }
        Some(Absent::Unknown) => {
            losses = merge::all_lost(&changes);
            said = format!(
                "{node} is not on the shared backlog, and nothing proves that it was deleted. \
                 This machine keeps its copy. Your change was not sent: {}.",
                named(losses.iter())
            );
        }
    }
    drop_sent(&transaction, mine.iter().map(|q| q.id))?;
    transaction.execute("DELETE FROM graph_meta WHERE key = ?1", [SENDING])?;
    let session = (!writers.is_empty()).then(|| {
        writers
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(",")
    });
    for change in &next {
        queue(&transaction, change, session.as_deref())?;
    }
    let trimmed = retain_refused(&transaction, batch, error, &changes)?;
    if !losses.is_empty() {
        for writer in &writers {
            tell(&transaction, Some(writer), node, parent.as_deref(), &said)?;
        }
        // A hold that is not what its setter wrote concerns the lead too.
        if losses.iter().any(|l| l.hold) {
            tell(&transaction, None, node, parent.as_deref(), &said)?;
        }
    }
    stamp_fresh(&transaction, "rebase")?;
    transaction.commit()?;
    super::announce_refused_trim(&trimmed);
    super::record_refusal(&changes, batch, error);
    eprintln!(
        "backlog-share: a peer changed {node} first; {} change(s) of this machine go again on top{}",
        next.len(),
        if losses.is_empty() {
            ".".to_string()
        } else {
            format!("; both machines changed: {}.", named(losses.iter()))
        }
    );
    Ok(Some(Rebased {
        node: node.to_string(),
        lost_life: losses.iter().any(|l| l.life),
    }))
}

/// The primary holds the decision or the decision link that `changes[held]`
/// inserts. Take its row, and queue the rest of the batch again. Two answers
/// to one question take one number, so the primary can hold another ruling.
/// The first one stays, unless only the second is the user's own answer: that
/// one goes up as an update of the primary's row. The lead is told each time.
pub(super) fn adopt(
    remote: &Remote,
    connection: &mut Connection,
    changes: &[Change],
    held: usize,
    sent: &[i64],
    writers: &Writers,
) -> Result<(), StoreDbError> {
    let Some(change) = changes.get(held) else {
        return Ok(());
    };
    let (table, columns) = (&change.table, &change.columns);
    let key: Vec<String> = ["node_id", "event_id"]
        .iter()
        .filter(|name| table == "node_decisions" || **name == "event_id")
        .map(|name| name.to_string())
        .collect();
    let at = |row: &[SqlValue], name: &str| {
        let at = columns.iter().position(|c| c == name)?;
        row.get(at).cloned()
    };
    let owner: Vec<SqlValue> = key.iter().filter_map(|k| at(&change.new, k)).collect();
    let filter = match_all(&key, 1);
    let reply = remote.execute(
        &format!("SELECT {} FROM \"{table}\" WHERE {filter}", quoted(columns)),
        &owner,
    )?;
    let Some(row) = reply.rows.first() else {
        return Err(format!(
            "backlog-share: a {table} row left the primary. The next try sends it."
        )
        .into());
    };
    let ruling =
        |row: &[SqlValue]| -> Option<Value> { serde_json::from_str(at(row, "data")?.text()?).ok() };
    let (ours, theirs) = (ruling(&change.new), ruling(row));
    let users = user_answer(ours.as_ref(), at(&change.new, "created_at"));
    // The user's answer from a paired device is theirs too, but it replaces
    // no ruling.
    let device = users
        && ours
            .as_ref()
            .is_some_and(crate::decision_index::from_device);
    let ours_stands =
        ours != theirs && users && !device && !user_answer(theirs.as_ref(), at(row, "created_at"));
    let mut kept = row.clone();
    if ours_stands {
        kept = change.new.clone();
        // The key stays the primary's, so the other machines see one row.
        if let Some(i) = columns.iter().position(|c| c == "seq") {
            if let (Some(mine), Some(primary)) = (kept.get_mut(i), row.get(i)) {
                *mine = primary.clone();
            }
        }
    }

    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    remove(&transaction, table, &filter, &owner)?;
    replace(&transaction, table, columns, &kept)?;
    drop_sent(&transaction, sent.iter().copied())?;
    transaction.execute("DELETE FROM graph_meta WHERE key = ?1", [SENDING])?;
    for (i, other) in changes.iter().enumerate() {
        if i != held {
            queue(&transaction, other, writers.of(other).as_deref())?;
        }
    }
    let names = writers.of(change);
    if ours_stands {
        let update = Change {
            op: Op::Update,
            old: row.clone(),
            new: kept,
            ..change.clone()
        };
        queue(&transaction, &update, names.as_deref())?;
    }
    if ours != theirs {
        let id = at(&change.new, "event_id");
        let id = id.as_ref().and_then(SqlValue::text).unwrap_or(table);
        let gone = if ours_stands { &theirs } else { &ours };
        let gone = gone.as_ref().and_then(|r| r.pointer("/decision")?.as_str());
        let stays = match (ours_stands, device) {
            (true, _) => Stays::Ours,
            (false, true) => Stays::TheirsOverDevice,
            (false, false) => Stays::Theirs,
        };
        tell_ruling(&transaction, id, stays, gone, names.as_deref())?;
    }
    stamp_fresh(&transaction, "adopt")?;
    transaction.commit().map_err(StoreDbError::from)
}

/// Which of two rulings under one number stays.
#[derive(Clone, Copy, PartialEq)]
enum Stays {
    Ours,
    Theirs,
    /// Theirs, and ours is the user's answer from a paired device.
    TheirsOverDevice,
}

/// Whether a stored ruling is the user's own answer, as the merge gates read
/// it. One that waits for proof is not.
fn user_answer(ruling: Option<&Value>, at: Option<SqlValue>) -> bool {
    let Some(mut ruling) = ruling.cloned() else {
        return false;
    };
    if let (Some(fields), Some(SqlValue::Text(at))) = (ruling.as_object_mut(), at) {
        fields.insert("ts".to_string(), at.into());
    }
    crate::decision_index::is_user_ruling(&ruling) && !crate::decision_index::is_unproven(&ruling)
}

/// Two rulings took the number `id`, and the one that reads `gone` does not
/// stay. The writer of ours is told when ours goes. The lead of the node it
/// rules on is told each time, because a ruling can have no known writer.
/// Only the user can settle an answer they gave from a paired device.
fn tell_ruling(
    connection: &Connection,
    id: &str,
    stays: Stays,
    gone: Option<&str>,
    writers: Option<&str>,
) -> Result<(), StoreDbError> {
    let gone: String = gone.unwrap_or("no text").chars().take(300).collect();
    let body = match stays {
        Stays::Ours => format!(
            "{id}: the user answered this question after another answer took the number. The \
             user's answer stands on each machine now. This one is gone: `{gone}`. Look at the \
             work that followed it."
        ),
        Stays::Theirs => format!(
            "{id}: another machine recorded a different ruling under this number first. That one \
             stays. This one is not kept: `{gone}`. Read both, and record it again if it still \
             applies."
        ),
        Stays::TheirsOverDevice => format!(
            "{id}: another ruling took this number first, and it stays. The one that is not kept \
             is the user's answer from a paired device: `{gone}`. A device answer replaces no \
             ruling, so ask the user which one stands."
        ),
    };
    eprintln!("backlog-share: {body}");
    let node: Option<(String, Option<String>)> = connection
        .query_row(
            "SELECT n.id, n.parent_id FROM node_decisions d JOIN nodes n ON n.id = d.node_id
             WHERE d.event_id = ?1 ORDER BY d.seq LIMIT 1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (node, parent) = node.unwrap_or_else(|| (id.to_string(), None));
    if stays != Stays::Ours {
        for writer in writers.iter().flat_map(|names| names.split(',')) {
            tell(connection, Some(writer), &node, parent.as_deref(), &body)?;
        }
    }
    tell(connection, None, &node, parent.as_deref(), &body)
}

fn queued_for(connection: &Connection, node: &str) -> Result<Vec<Queued>, StoreDbError> {
    let mut rows = super::queued(connection, i64::MAX)?;
    rows.retain(|q| owner(&q.change).as_deref() == Some(node));
    Ok(rows)
}

/// Make this machine's rows of `node` read as `rows`.
fn put(
    connection: &Connection,
    node: &str,
    local: &NodeRows,
    rows: &NodeRows,
) -> Result<(), StoreDbError> {
    for (table, key) in NODE_TABLES {
        if local.get(*table) == rows.get(*table) {
            continue;
        }
        let owner = [SqlValue::Text(node.to_string())];
        if local.contains_key(*table) {
            remove(connection, table, &format!("\"{key}\" = ?1"), &owner)?;
        }
        for row in rows.get(*table).into_iter().flatten() {
            let columns: Vec<String> = row.keys().cloned().collect();
            let values: Vec<SqlValue> = row.values().cloned().collect();
            replace(connection, table, &columns, &values)?;
        }
    }
    Ok(())
}

fn named<'a>(losses: impl Iterator<Item = &'a Loss>) -> String {
    let mut names: Vec<&str> = losses.map(|l| l.field.as_str()).collect();
    names.dedup();
    names.join(", ")
}

/// What became of a hold that both machines changed.
fn hold_line(lost: &Loss, holder: &str) -> String {
    let (ours, theirs) = (&lost.ours, &lost.theirs);
    match lost.kept {
        Kept::Both => format!(" Your hold and the hold of machine {holder} now bind together."),
        Kept::Ours => " It took the old hold away. Your hold stands alone.".to_string(),
        Kept::Theirs if ours == "nothing" => {
            format!(" You took the old hold away. The hold of machine {holder} stays: `{theirs}`.")
        }
        Kept::Theirs => format!(
            " Your hold was not kept: `{ours}`. The hold of machine {holder} stays alone: `{theirs}`."
        ),
    }
}

/// One mail for one refusal: each field, both values for the first few, and
/// the command that sets it again.
pub(super) fn lost_text(node: &str, losses: &[Loss], holder: Option<&str>) -> String {
    let word = |field: &str| match field {
        "parent_id" => "parent".to_string(),
        "estimate" => "size".to_string(),
        "description" => "details".to_string(),
        other => other.to_string(),
    };
    // A hold comes first: the text for the later ones is cut to their names.
    let mut losses: Vec<&Loss> = losses.iter().collect();
    losses.sort_by_key(|lost| (lost.field != "dispatch_hold", !lost.hold));
    let mut out = format!("{node}: another machine changed the same thing first.");
    for lost in losses.iter().take(3) {
        out.push_str(&if lost.field == "dispatch_hold" {
            hold_line(lost, holder.unwrap_or("unknown"))
        } else {
            format!(
                " {}: yours `{}`, kept `{}`.",
                word(&lost.field),
                lost.ours,
                lost.theirs
            )
        });
    }
    if losses.len() > 3 {
        let rest = losses.get(3..).unwrap_or_default();
        out.push_str(&format!(" Also: {}.", named(rest.iter().copied())));
    }
    let settable = losses
        .iter()
        .map(|lost| word(&lost.field))
        .find(|field| SETTABLE.contains(&field.as_str()));
    if losses.iter().any(|l| l.life) {
        out.push_str(&format!(
            " Read it with `fno backlog get {node}`, and run your command again if it still applies."
        ));
    } else if let Some(field) = settable {
        out.push_str(&format!(
            " Set it again: `fno backlog update {node} {field}=...`"
        ));
    }
    out
}

fn tell(
    connection: &Connection,
    session: Option<&str>,
    node: &str,
    parent: Option<&str>,
    body: &str,
) -> Result<(), StoreDbError> {
    connection
        .execute(
            "INSERT INTO backlog_mail (session, node, parent, body) VALUES (?1, ?2, ?3, ?4)",
            params![session, node, parent, body],
        )
        .map(drop)
        .map_err(StoreDbError::from)
}

/// The nodes whose next try is not due yet, or `all` that wait.
pub(super) fn waiting(
    connection: &Connection,
    all: bool,
) -> Result<BTreeSet<String>, StoreDbError> {
    let mut statement =
        connection.prepare("SELECT node FROM backlog_waiting WHERE ?1 OR next_at > ?2")?;
    let nodes = statement
        .query_map(params![all, now_ms()], |row| row.get(0))?
        .collect::<Result<_, _>>()
        .map_err(StoreDbError::from);
    nodes
}

/// Let `node` wait: this flush gave up on it.
pub(super) fn hold_back(connection: &Connection, node: &str) -> Result<(), StoreDbError> {
    let now = now_ms();
    connection.execute(
        "INSERT INTO backlog_waiting (node, since, next_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(node) DO UPDATE SET next_at = excluded.next_at",
        params![node, now, now + WAIT_MS],
    )?;
    Ok(())
}

/// Forget the waiting nodes whose changes landed, and tell the writers of a
/// node that waits too long.
pub(super) fn settle_waiting(connection: &mut Connection) -> Result<(), StoreDbError> {
    let any = "SELECT EXISTS (SELECT 1 FROM backlog_waiting)";
    let any: bool = connection.query_row(any, [], |r| r.get(0))?;
    if !any {
        return Ok(());
    }
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = now_ms();
    let known: Vec<(String, i64, bool)> = {
        let mut statement = transaction.prepare("SELECT node, since, told FROM backlog_waiting")?;
        let rows = statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };
    for (node, since, told) in known {
        let mine = queued_for(&transaction, &node)?;
        if mine.is_empty() {
            transaction.execute("DELETE FROM backlog_waiting WHERE node = ?1", [&node])?;
        } else if !told && now - since > TELL_AFTER_MS {
            let body = format!(
                "{node}: your change waits on this machine for over an hour. The shared backlog \
                 refuses it each time. It is kept and tried each minute. Look at the refusal: \
                 `fno agent claim backlog sync`"
            );
            let writers: BTreeSet<String> = mine.iter().flat_map(Queued::writers).collect();
            for writer in &writers {
                tell(&transaction, Some(writer), &node, None, &body)?;
            }
            transaction.execute(
                "UPDATE backlog_waiting SET told = 1 WHERE node = ?1",
                [&node],
            )?;
        }
    }
    transaction.commit().map_err(StoreDbError::from)
}

/// Send the mails the rebases left. Runs on the daemon's beat, off every
/// writer's path. A mail that no try delivers goes to stderr.
pub(super) fn deliver_mail(graph: &Path) -> Result<(), StoreDbError> {
    type Mail = (i64, Option<String>, String, Option<String>, String, i64);
    let connection = super::replica(graph)?;
    let mails: Vec<Mail> = {
        let mut statement = connection.prepare(
            "SELECT id, session, node, parent, body, tries FROM backlog_mail
                 ORDER BY tries, id LIMIT 10",
        )?;
        let rows = statement
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };
    if mails.is_empty() {
        return Ok(());
    }
    let leads: Vec<Value> = if mails.iter().any(|m| m.1.is_none()) {
        crate::graph_store::read_rows(graph)?
    } else {
        Vec::new()
    };
    for (id, session, node, parent, body, tries) in mails {
        let to = match session {
            Some(session) => Some(vec![session]),
            None => [Some(node.as_str()), parent.as_deref()]
                .into_iter()
                .flatten()
                .find_map(|id| crate::backlog::holding_lead::scope_of_id(id, &leads))
                .map(|scope| vec!["--to-lead".to_string(), scope]),
        };
        let sent = to.is_some_and(|to| {
            let mut args: Vec<String> = ["fno", "mail", "send", "--from-name", "fno"]
                .map(str::to_string)
                .to_vec();
            args.extend(["--origin".to_string(), "scheduler".to_string()]);
            args.extend(to);
            args.push(body.clone());
            let (code, out, _) = crate::burn_watch::run_command(&args, "");
            crate::mail_inject::mail_send_accepted(code, &out)
                || crate::mail_inject::mail_send_queued_for_drain(&out)
        });
        let done = sent || tries + 1 >= MAIL_TRIES;
        if done && !sent {
            eprintln!("backlog-share: no reader took this mail: {body}");
        }
        let sql = if done {
            "DELETE FROM backlog_mail WHERE id = ?1"
        } else {
            "UPDATE backlog_mail SET tries = tries + 1 WHERE id = ?1"
        };
        connection.execute(sql, [id])?;
    }
    Ok(())
}
