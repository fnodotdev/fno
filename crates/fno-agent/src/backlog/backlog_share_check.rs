//! `fno agent claim backlog check`: this machine's replica against the
//! primary, row by row. A row that only one side holds is in no queue and in
//! no change log, so no flush and no sync ever repairs it.
//!
//! Without `--send` it only reads, on both sides. With it, the rows that
//! nothing contradicts go through the normal outbox, so a taken position or a
//! peer's change is settled as for any other write. A row that needs a
//! person's answer is named and stays.

use super::merge::{self, Row};
use super::{
    column_info, match_all, owner, parse_ops, primary_for, primary_rows, queue, queued, quoted,
    read_page, remove, replica, row_exists, shared_columns, stamp_fresh, writer_session, Change,
    Op, SqlValue, CURSOR, FLUSH_WAIT, PAGE, PRUNED_PAST, SHARED_TABLES,
};
use crate::backlog::StoreDbError;
use crate::store_remote::Remote;
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The lists of names. A row here says nothing by itself.
const NAMES: &[&str] = &["harnesses", "models", "agent_sessions"];

/// What the check does with one row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Verdict {
    /// Nothing contradicts it, so `--send` queues it.
    Send,
    /// `--send` deletes it here.
    Drop,
    /// It needs a person's answer. Nothing touches it.
    Named,
}

/// One row that the two sides do not share.
#[derive(Debug)]
pub(super) struct Found {
    /// The table and the key: `comments/x-1/3`.
    pub name: String,
    pub verdict: Verdict,
    why: &'static str,
    /// What the reader needs to judge or restore it.
    shown: Value,
    /// The row change behind it: an insert, or the update that fills it.
    change: Option<Change>,
}

#[derive(Debug, Default)]
pub(super) struct Report {
    pub found: Vec<Found>,
    /// Rows left out because a change to them is on its way.
    pub moving: usize,
}

type Rows = BTreeMap<String, Vec<SqlValue>>;

/// One shared table on both sides, by row name.
struct Table {
    name: String,
    columns: Vec<String>,
    key: Vec<String>,
    ours: Rows,
    theirs: Rows,
}

impl Table {
    fn row(&self, values: &[SqlValue]) -> Row {
        let names = self.columns.iter().cloned();
        names.zip(values.iter().cloned()).collect()
    }

    fn change(&self, op: Op, old: &[SqlValue], new: &[SqlValue]) -> Change {
        Change {
            op,
            table: self.name.clone(),
            columns: self.columns.clone(),
            old: old.to_vec(),
            new: new.to_vec(),
            narrowed: false,
        }
    }

    /// A list of one task's rows, keyed by position.
    fn is_list(&self) -> bool {
        self.key == ["node_id", "seq"]
    }
}

fn plain_text(value: &SqlValue) -> String {
    match value {
        SqlValue::Text(text) => text.clone(),
        SqlValue::Integer(number) => number.to_string(),
        other => merge::plain(other).to_string(),
    }
}

/// `table/key/key`, a name that needs no quotes in a shell.
fn row_name(table: &str, columns: &[String], key: &[String], values: &[SqlValue]) -> String {
    let mut name = table.to_string();
    for part in key {
        let value = columns.iter().zip(values).find(|(c, _)| *c == part);
        name.push('/');
        name.push_str(&value.map(|(_, v)| plain_text(v)).unwrap_or_default());
    }
    name
}

fn text_of(row: &Row, column: &str) -> String {
    merge::cell(row, column).map(plain_text).unwrap_or_default()
}

fn is_empty(value: &SqlValue) -> bool {
    match value {
        SqlValue::Null => true,
        SqlValue::Text(text) => matches!(text.as_str(), "" | "{}" | "[]"),
        _ => false,
    }
}

fn shown(row: &Row) -> Value {
    let cells = row.iter().map(|(c, v)| (c.clone(), merge::plain(v)));
    Value::Object(cells.collect::<Map<_, _>>())
}

/// The columns in which two rows differ, with both values.
fn shown_both(ours: &Row, theirs: &Row) -> Value {
    let differ = ours.iter().filter(|(c, v)| theirs.get(*c) != Some(*v));
    let cells = differ.map(|(c, v)| {
        let other = theirs.get(c).map(merge::plain);
        (
            c.clone(),
            json!({"here": merge::plain(v), "primary": other}),
        )
    });
    Value::Object(cells.collect::<Map<_, _>>())
}

fn table_key(connection: &Connection, table: &str) -> Result<Vec<String>, StoreDbError> {
    let mut key = column_info(connection, table)?;
    key.retain(|(_, at)| *at > 0);
    key.sort_by_key(|(_, at)| *at);
    Ok(key.into_iter().map(|(name, _)| name).collect())
}

fn local_rows(
    connection: &Connection,
    table: &str,
    columns: &[String],
) -> Result<Vec<Vec<SqlValue>>, StoreDbError> {
    let sql = format!("SELECT {} FROM \"{table}\"", quoted(columns));
    let mut statement = connection.prepare(&sql)?;
    let rows = statement
        .query_map([], |row| {
            (0..columns.len())
                .map(|i| row.get_ref(i).map(SqlValue::from))
                .collect::<Result<Vec<_>, _>>()
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// The row names and the tasks that a change on its way touches.
#[derive(Default)]
struct Moving {
    names: BTreeSet<String>,
    nodes: BTreeSet<String>,
}

impl Moving {
    fn add(&mut self, change: &Change, keys: &BTreeMap<String, Vec<String>>) {
        let key = keys.get(&change.table).map(Vec::as_slice);
        for image in [&change.old, &change.new] {
            if !image.is_empty() {
                let key = key.unwrap_or_default();
                let name = row_name(&change.table, &change.columns, key, image);
                self.names.insert(name);
            }
        }
        self.nodes.extend(owner(change));
    }
}

/// The changes the primary logged after `seq`.
fn logged_after(remote: &Remote, mut seq: i64) -> Result<Vec<Change>, StoreDbError> {
    let sql = "SELECT seq, ops FROM backlog_changes WHERE seq > ?1 ORDER BY seq LIMIT ?2";
    let mut limit = PAGE;
    let mut out = Vec::new();
    loop {
        let page = read_page(remote, sql, seq, &mut limit)?;
        if page.rows.is_empty() {
            return Ok(out);
        }
        for row in &page.rows {
            let at = row.first().and_then(SqlValue::integer).unwrap_or(0);
            if at != seq + 1 {
                return Err(StoreDbError::Refused(format!(
                    "{PRUNED_PAST}: run `fno agent claim backlog sync` first"
                )));
            }
            seq = at;
            let ops = row.get(1).and_then(SqlValue::text).unwrap_or("[]");
            out.extend(parse_ops(ops)?);
        }
    }
}

/// Every shared table on both sides, and what is on its way between them. The
/// local rows, the cursor and the outbox come from one read transaction. A row
/// that moved after the older of the two reads is not judged.
fn read_both(remote: &Remote, graph: &Path) -> Result<(Vec<Table>, Moving), StoreDbError> {
    let db = crate::backlog::database_path(graph);
    let mut connection = crate::store_conn::open_read(&db)?;
    let columns = shared_columns(&connection)?;
    let mut keys = BTreeMap::new();
    for table in columns.keys() {
        keys.insert(table.clone(), table_key(&connection, table)?);
    }
    let top = remote
        .execute("SELECT COALESCE(MAX(seq), 0) FROM backlog_changes", &[])?
        .rows
        .first()
        .and_then(|r| r.first().and_then(SqlValue::integer))
        .unwrap_or(0);
    let mut theirs: BTreeMap<String, Vec<Vec<SqlValue>>> =
        primary_rows(remote, &columns)?.into_iter().collect();
    let snapshot = connection.transaction()?;
    let cursor = crate::backlog::meta(&snapshot, CURSOR)?
        .and_then(|v| v.parse::<i64>().ok())
        .ok_or_else(|| {
            StoreDbError::Refused(
                "this machine never synced: run `fno agent claim backlog sync` first".to_string(),
            )
        })?;
    let mut tables = Vec::new();
    for name in SHARED_TABLES {
        let (Some(columns), Some(key)) = (columns.get(*name), keys.get(*name)) else {
            continue;
        };
        let named = |rows: Vec<Vec<SqlValue>>| -> Rows {
            rows.into_iter()
                .map(|row| (row_name(name, columns, key, &row), row))
                .collect()
        };
        tables.push(Table {
            name: name.to_string(),
            columns: columns.clone(),
            key: key.clone(),
            ours: named(local_rows(&snapshot, name, columns)?),
            theirs: named(theirs.remove(*name).unwrap_or_default()),
        });
    }
    let mut moving = Moving::default();
    for row in queued(&snapshot, i64::MAX)? {
        moving.add(&row.change, &keys);
    }
    for change in logged_after(remote, top.min(cursor))? {
        moving.add(&change, &keys);
    }
    Ok((tables, moving))
}

/// What the rows of other tables say about a row that only this machine holds.
struct Primary {
    /// The status of each task.
    status: BTreeMap<String, String>,
    decisions: BTreeSet<String>,
}

impl Primary {
    fn of(tables: &[Table]) -> Self {
        let mut out = Primary {
            status: BTreeMap::new(),
            decisions: BTreeSet::new(),
        };
        for table in tables {
            for values in table.theirs.values() {
                match table.name.as_str() {
                    "nodes" => {
                        let row = table.row(values);
                        out.status
                            .insert(text_of(&row, "id"), text_of(&row, "status"));
                    }
                    "decisions" => {
                        let row = table.row(values);
                        out.decisions.insert(text_of(&row, "event_id"));
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn replaced(&self, node: &str) -> bool {
        self.status.get(node).is_some_and(|s| s == "superseded")
    }
}

/// The primary holds the same list item at another position and says at least
/// as much. `None` when it holds no such item.
fn copied(table: &Table, row: &Row) -> Option<bool> {
    let item = merge::identity(&table.name, row);
    if item.iter().all(Value::is_null) {
        return None;
    }
    let prefix = format!("{}/{}/", table.name, text_of(row, "node_id"));
    let mut found = None;
    let same_task = table.theirs.range(prefix.clone()..);
    for (name, values) in same_task.take_while(|(name, _)| name.starts_with(&prefix)) {
        let twin = table.row(values);
        if merge::identity(&table.name, &twin) != item {
            continue;
        }
        let stamps = merge::stamps(&table.name);
        let covers = row.iter().all(|(column, value)| {
            stamps.contains(&column.as_str())
                || is_empty(value)
                || twin.get(column).is_some_and(|v| !is_empty(v))
        });
        // Without the primary's row here, a drop would lose the item.
        found = Some(covers && table.ours.get(name) == Some(values));
        if found == Some(true) {
            break;
        }
    }
    found
}

/// A row that only this machine holds.
fn judge_ours(table: &Table, row: &Row, primary: &Primary) -> (Verdict, &'static str) {
    use Verdict::{Drop, Named, Send};
    let on_primary = |column: &str| primary.status.contains_key(&text_of(row, column));
    let link = |text: &str| table.name == "relations" && text_of(row, "type") == text;
    match table.name.as_str() {
        name if NAMES.contains(&name) => {
            return (Named, "no row that is sent names it");
        }
        "nodes" | "nodes_raw" | "edges" => {
            return (Named, "the primary holds no such task");
        }
        "decisions" if primary.decisions.contains(&text_of(row, "event_id")) => {
            return (
                Named,
                "the primary holds this decision under another number",
            );
        }
        "decisions" => return (Send, "only this machine holds it"),
        _ => {}
    }
    let held = match table.name.as_str() {
        "relations" => on_primary("node_id") && on_primary("related_node_id"),
        // The other end of this link is not known anywhere.
        "relations_unresolved" => on_primary("listed_on"),
        _ => on_primary("node_id"),
    };
    if !held {
        return (Named, "the primary does not hold its task");
    }
    let replaced = match table.name.as_str() {
        "supersessions" => primary.replaced(&text_of(row, "node_id")),
        _ if link("supersedes") => primary.replaced(&text_of(row, "related_node_id")),
        _ => true,
    };
    if !replaced {
        return (Named, "the replaced task is not superseded on the primary");
    }
    match table.is_list().then(|| copied(table, row)).flatten() {
        Some(true) => (Drop, "the primary holds it at another position"),
        Some(false) => (Named, "the primary holds this item with other values"),
        None => (Send, "only this machine holds it"),
    }
}

/// A row that both sides hold with other values.
fn judge_both(table: &Table, ours: &Row, theirs: &Row) -> (Verdict, &'static str) {
    let clash = ours.iter().any(|(column, value)| {
        let other = theirs.get(column);
        column != "updated_at" && other.is_some_and(|v| v != value && !is_empty(v))
    });
    let gives = ours.iter().any(|(column, value)| {
        column != "updated_at" && !is_empty(value) && theirs.get(column).is_none_or(is_empty)
    });
    if table.name == "nodes" {
        (
            Verdict::Named,
            "a task's own fields change only through `fno backlog`",
        )
    } else if clash || !gives {
        (Verdict::Named, "the two sides hold other values")
    } else if text_of(theirs, "updated_at") > text_of(ours, "updated_at") {
        // A peer can have cleared the value on purpose.
        (
            Verdict::Named,
            "the primary's row is newer and holds no value there",
        )
    } else {
        (Verdict::Send, "the primary holds no value there")
    }
}

/// Every row the two sides do not share, with its verdict. `drops` names rows
/// that a person ruled on: only this machine holds them, and they go.
pub(super) fn compare(
    remote: &Remote,
    graph: &Path,
    drops: &BTreeSet<String>,
) -> Result<Report, StoreDbError> {
    let (tables, moving) = read_both(remote, graph)?;
    let primary = Primary::of(&tables);
    let mut report = Report::default();
    let mut ruled = BTreeSet::new();
    for table in &tables {
        let names: BTreeSet<&String> = table.ours.keys().chain(table.theirs.keys()).collect();
        for name in names {
            let (ours, theirs) = (table.ours.get(name), table.theirs.get(name));
            if ours == theirs {
                continue;
            }
            let image = ours.or(theirs).map(Vec::as_slice).unwrap_or_default();
            let change = match (ours, theirs) {
                (Some(new), Some(old)) => table.change(Op::Update, old, new),
                _ => table.change(Op::Insert, &[], image),
            };
            let task = owner(&change);
            if moving.names.contains(name) || task.is_some_and(|t| moving.nodes.contains(&t)) {
                report.moving += 1;
                continue;
            }
            let row = table.row(image);
            let (verdict, why, shown) = match (ours, theirs) {
                (Some(_), None) if drops.contains(name) => {
                    ruled.insert(name.clone());
                    (Verdict::Drop, "named with --drop", shown(&row))
                }
                (Some(_), None) => {
                    let (verdict, why) = judge_ours(table, &row, &primary);
                    (verdict, why, shown(&row))
                }
                (Some(_), Some(old)) => {
                    let old = table.row(old);
                    let (verdict, why) = judge_both(table, &row, &old);
                    (verdict, why, shown_both(&row, &old))
                }
                _ => (Verdict::Named, "only the primary holds it", shown(&row)),
            };
            report.found.push(Found {
                name: name.clone(),
                verdict,
                why,
                shown,
                change: ours.map(|_| change),
            });
        }
    }
    if let Some(name) = drops.difference(&ruled).next() {
        return Err(StoreDbError::Refused(format!(
            "--drop {name}: this machine alone holds no such row, or a change to it is on its way. Nothing was written."
        )));
    }
    settle(&mut report.found, &primary);
    Ok(report)
}

/// Every text of the rows to send, from the tables that `wanted` takes.
fn sent_texts(found: &[Found], wanted: impl Fn(&str) -> bool) -> BTreeSet<String> {
    found
        .iter()
        .filter(|f| f.verdict == Verdict::Send)
        .filter_map(|f| f.change.as_ref())
        .filter(|c| wanted(&c.table))
        .flat_map(|c| c.new.iter().filter_map(SqlValue::text))
        .map(str::to_string)
        .collect()
}

/// Judge the rows that depend on another row of this report. A link to a
/// decision goes only when the decision is there or goes too. A name goes only
/// when a sent row names it.
fn settle(found: &mut [Found], primary: &Primary) {
    let decisions = sent_texts(found, |table| table == "decisions");
    for row in found.iter_mut().filter(|f| f.verdict == Verdict::Send) {
        let Some(change) = row.change.as_ref() else {
            continue;
        };
        let event = row_text(change, "event_id");
        if change.table == "node_decisions"
            && !primary.decisions.contains(&event)
            && !decisions.contains(&event)
        {
            row.verdict = Verdict::Named;
            row.why = "the primary does not hold its decision";
        }
    }
    let used = sent_texts(found, |table| !NAMES.contains(&table));
    for row in found.iter_mut().filter(|f| f.verdict == Verdict::Named) {
        let Some(change) = row.change.as_ref() else {
            continue;
        };
        let name = NAMES.contains(&change.table.as_str()) && change.op == Op::Insert;
        if name && used.contains(&row_text(change, "id")) {
            row.verdict = Verdict::Send;
            row.why = "a row that is sent names it";
        }
    }
}

/// One column of the row that `change` writes, as text.
fn row_text(change: &Change, column: &str) -> String {
    let mut cells = change.columns.iter().zip(&change.new);
    let cell = cells.find(|(name, _)| *name == column);
    cell.map(|(_, value)| plain_text(value)).unwrap_or_default()
}

/// Which of the rows the primary still lacks. A row can land there between the
/// compare and the send.
fn still_absent(remote: &Remote, inserts: &[&Change]) -> Result<Vec<bool>, StoreDbError> {
    let steps: Vec<_> = inserts
        .iter()
        .map(|change| {
            let filter = match_all(&change.columns, 1);
            let sql = format!("SELECT COUNT(*) FROM \"{}\" WHERE {filter}", change.table);
            (sql, change.new.clone())
        })
        .collect();
    if steps.is_empty() {
        return Ok(Vec::new());
    }
    let replies = remote.transaction(&steps).map_err(|(_, error)| error)?;
    let count = |reply: &crate::store_remote::Reply| {
        let row = reply.rows.first()?;
        row.first()?.integer()
    };
    Ok(replies.iter().map(|r| count(r) == Some(0)).collect())
}

/// Queue the rows to send and delete the rows to drop, in one local
/// transaction. A row that changed since the compare is left alone. Returns
/// how many rows were queued and how many went.
pub(super) fn repair(
    remote: &Remote,
    graph: &Path,
    report: &Report,
) -> Result<(usize, usize), StoreDbError> {
    let db = crate::backlog::database_path(graph);
    // The flush holds this lock too, so no second check queues a row twice.
    let _lock = crate::graph_store::BoundedLock::acquire(&db.with_extension("share"), FLUSH_WAIT)?;
    let of = |verdict: Verdict| {
        let rows = report.found.iter().filter(move |f| f.verdict == verdict);
        rows.filter_map(|f| f.change.as_ref())
    };
    let sends: Vec<&Change> = of(Verdict::Send).collect();
    let absent = still_absent(remote, &sends)?;
    let mut connection = replica(graph)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let waiting: Vec<Change> = queued(&transaction, i64::MAX)?
        .into_iter()
        .map(|row| row.change)
        .collect();
    let session = writer_session();
    let (mut sent, mut dropped) = (0, 0);
    for (change, absent) in sends.into_iter().zip(absent) {
        let here = row_exists(&transaction, change, &change.new)?;
        if absent && here && !waiting.contains(change) {
            queue(&transaction, change, session.as_deref())?;
            sent += 1;
        }
    }
    for change in of(Verdict::Drop) {
        if row_exists(&transaction, change, &change.new)? {
            let filter = match_all(&change.columns, 1);
            remove(&transaction, &change.table, &filter, &change.new)?;
            dropped += 1;
        }
    }
    stamp_fresh(&transaction, "check")?;
    transaction.commit()?;
    Ok((sent, dropped))
}

fn print(report: &Report) {
    for row in &report.found {
        let word = match row.verdict {
            Verdict::Send => "send ",
            Verdict::Drop => "drop ",
            Verdict::Named => "named",
        };
        // A row that is sent stays readable here. The others need their text.
        match row.verdict {
            Verdict::Send => println!("{word}  {}  {}", row.name, row.why),
            _ => println!("{word}  {}  {}  {}", row.name, row.why, row.shown),
        }
    }
}

/// `check [--send] [--drop <row>]...`. The rows go to stdout one per line, and
/// the counts are the last line.
pub(super) fn run(graph: &Path, flags: &[&str]) -> Result<Value, StoreDbError> {
    let mut send = false;
    let mut drops = BTreeSet::new();
    let mut words = flags.iter();
    while let Some(word) = words.next() {
        match (*word, words.clone().next()) {
            ("--send", _) => send = true,
            ("--drop", Some(name)) => {
                drops.insert(name.to_string());
                words.next();
            }
            _ => {
                return Err(StoreDbError::Refused(format!(
                    "check takes --send and --drop <row>, not {word}"
                )))
            }
        }
    }
    let remote = primary_for(graph)?.ok_or_else(|| {
        StoreDbError::Refused("this machine does not share its backlog".to_string())
    })?;
    let report = compare(&remote, graph, &drops)?;
    print(&report);
    let count = |verdict: Verdict| report.found.iter().filter(|f| f.verdict == verdict).count();
    let mut receipt = json!({
        "send": count(Verdict::Send), "drop": count(Verdict::Drop),
        "named": count(Verdict::Named), "moving": report.moving,
    });
    if send {
        let (queued, dropped) = repair(&remote, graph, &report)?;
        let sent = super::flush(graph)?;
        receipt = json!({"found": receipt, "queued": queued, "dropped": dropped, "sent": sent});
    }
    Ok(receipt)
}
