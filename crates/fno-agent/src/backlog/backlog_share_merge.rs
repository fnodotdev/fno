//! The three-way merge behind a refused shared-backlog send: this machine's
//! queued changes to one node, put on top of the primary's rows.
//!
//! *Seen* is every image of the node this machine held before one of its own
//! writes, *ours* is what its last write left, and *theirs* is the primary.
//! Fields that only make sense together move as one group. A value the primary
//! still holds as this machine saw it takes ours. A value a peer moved to
//! something else keeps the peer's, and the difference is a [`Loss`] the
//! writer is told about. Pure: rows in, rows and losses out.

use super::{Change, Op, SqlValue, NODE_TABLES};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Row = BTreeMap<String, SqlValue>;
/// One node's rows, by table.
pub(super) type NodeRows = BTreeMap<String, Vec<Row>>;

/// The tables that hold at most one row for a node. Each one merges whole.
const WHOLE: &[(&str, &str)] = &[
    ("node_dispatch", "@dispatch"),
    ("node_provenance", "@origin"),
    ("supersessions", "@supersession"),
];
const PRIMARY_PR: &str = "@pr";
/// The nodes a hold does not bind.
const EXEMPT: &str = "exempt";
const HOLD: &str = "extras.dispatch_hold";
const MARKER: &str = "extras.child_lists_present";

/// Fields that move together. A field no group names moves alone.
const GROUPS: &[&[&str]] = &[
    LIFE,
    &["queued_at", "queued_reason"],
    &[
        "parent_id",
        "extras.parented_at",
        "contained_in",
        "extras.containment_surfaces",
        "extras.group_slug",
    ],
    &["difficulty", "extras.difficulty_history"],
    &["priority", "extras.priority_history"],
    &["extras.audience", "extras.audience_history"],
];
/// The life of the node: open, closed, put off or replaced is one answer.
const LIFE: &[&str] = &[
    "completed_at",
    "completion_note",
    "session_id",
    "superseded_by",
    "@supersession",
    "deferred_at",
    "deferred_reason",
    "deferred_kind",
    "extras.deferred_by",
    "extras.released_from",
    "reopened_at",
    "reopened_reason",
    "archived_at",
    PRIMARY_PR,
];

/// Worked out from other facts, so a difference here is never a conflict and
/// never a reason to send.
const DERIVED: &[&str] = &[
    "id",
    "status",
    "ordinal",
    "version",
    "touched_at",
    "updated_at",
    "ownership_defect",
    "extras.children",
    "extras.blocked_reason",
    MARKER,
];

/// A stamp each machine sets for itself on a first note. The peer's is as
/// good, so nobody is told.
const NOTE_STAMP: &str = "extras.thread_migrated_at";

/// What stands after both sides moved one field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kept {
    Theirs,
    Ours,
    Both,
}

/// One value that both sides moved. Only a hold can stay ours or join.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Loss {
    pub field: String,
    pub ours: String,
    pub theirs: String,
    pub kept: Kept,
    /// The change set or cleared a hold or a blocking finding.
    pub hold: bool,
    /// The change was about the life of the node, so a close did not land.
    pub life: bool,
}

pub(super) struct Merged {
    pub rows: NodeRows,
    pub losses: Vec<Loss>,
}

fn image(columns: &[String], values: &[SqlValue]) -> Option<Row> {
    (!values.is_empty()).then(|| {
        columns
            .iter()
            .cloned()
            .zip(values.iter().cloned())
            .collect()
    })
}

pub(super) fn plain(value: &SqlValue) -> Value {
    match value {
        SqlValue::Null | SqlValue::Blob(_) => Value::Null,
        SqlValue::Integer(v) => json!(v),
        SqlValue::Real(v) => json!(v),
        SqlValue::Text(v) => json!(v),
    }
}

fn stored(value: &Value) -> SqlValue {
    match value {
        Value::Null => SqlValue::Null,
        Value::Bool(v) => SqlValue::Integer(i64::from(*v)),
        Value::String(v) => SqlValue::Text(v.clone()),
        Value::Number(v) => match (v.as_i64(), v.as_f64()) {
            (Some(v), _) => SqlValue::Integer(v),
            (None, Some(v)) => SqlValue::Real(v),
            (None, None) => SqlValue::Null,
        },
        other => SqlValue::Text(other.to_string()),
    }
}

/// The columns a table fills by itself: a different value there is not a
/// different row. A note, an encounter and a finding carry their own time.
pub(super) fn stamps(table: &str) -> &'static [&'static str] {
    match table {
        "comments" | "encounters" | "findings" => &["seq", "updated_at"],
        _ => &["seq", "updated_at", "created_at"],
    }
}

fn content(table: &str, row: &Row) -> Row {
    let mut row = row.clone();
    row.retain(|column, _| !stamps(table).contains(&column.as_str()));
    row
}

/// One column of a row.
pub(super) fn cell<'a>(row: &'a Row, column: &str) -> Option<&'a SqlValue> {
    row.get(column)
}

/// The rows of one table, or none.
pub(super) fn rows_of<'a>(rows: &'a NodeRows, table: &str) -> &'a [Row] {
    rows.get(table).map(Vec::as_slice).unwrap_or_default()
}

/// The part of a comment's extras that names it on every machine.
#[derive(Default, serde::Deserialize)]
struct CommentExtras {
    comment_id: Option<Value>,
}

/// What makes two rows of a list the same item on two machines.
pub(super) fn identity(table: &str, row: &Row) -> Vec<Value> {
    let get = |name: &str| row.get(name).map(plain).unwrap_or(Value::Null);
    let of = |names: &[&str]| names.iter().map(|n| get(n)).collect::<Vec<_>>();
    match table {
        "comments" => {
            let extras: CommentExtras = get("extras")
                .as_str()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default();
            match extras.comment_id {
                Some(id) if id.is_string() => vec![id],
                _ => of(&["created_at", "body"]),
            }
        }
        "sessions" => of(&["phase", "harness", "session_id", "started_at"]),
        "encounters" => of(&["session_id", "voter_key", "created_at", "evidence"]),
        "findings" => of(&["finding_id"]),
        "pull_requests" => of(&["number", "url"]),
        "node_costs" => of(&["session_id", "timestamp"]),
        _ => of(&["node_id", "related_node_id", "type"]),
    }
}

/// The node row and the one-row tables as one map of fields.
type Fields = BTreeMap<String, Value>;

fn node_fields(row: &Row) -> Fields {
    let mut out = Fields::new();
    for (column, value) in row {
        if column != "extras" {
            out.insert(column.clone(), plain(value));
            continue;
        }
        let extras = value.text().and_then(|t| serde_json::from_str(t).ok());
        for (key, value) in extras.unwrap_or_else(Map::<String, Value>::new) {
            out.insert(format!("extras.{key}"), value);
        }
    }
    out
}

fn whole_field(table: &str, row: Option<&Row>) -> Value {
    row.map_or(Value::Null, |row| {
        content(table, row)
            .iter()
            .map(|(column, value)| (column.clone(), plain(value)))
            .collect::<Map<_, _>>()
            .into()
    })
}

fn field<'a>(fields: &'a Fields, name: &str) -> &'a Value {
    fields.get(name).unwrap_or(&Value::Null)
}

/// This machine's side of the merge.
struct Ours {
    /// The images it held before its writes. Empty: it made the node.
    seen: Vec<Fields>,
    last: Fields,
    /// The fields its own writes changed. A sync can put a peer's value into
    /// the local row beside a queued change, and that is not this machine's.
    moved: BTreeSet<String>,
    /// The newest image it wrote of each one-row table and of its own PR.
    own: BTreeMap<&'static str, Row>,
    /// The rows it took out of, put into and rewrote in each list.
    removed: BTreeMap<String, Vec<Row>>,
    added: BTreeMap<String, Vec<Row>>,
    minted: bool,
}

/// Fold the queued `changes` of one node, oldest first. `local` is the node as
/// this machine holds it now, for every field no change names. `None`: a shape
/// this merge does not know, such as a renamed node.
fn fold(changes: &[Change], local: &NodeRows) -> Option<Ours> {
    if changes.iter().any(|c| c.table == "nodes_raw") || local.contains_key("nodes_raw") {
        return None;
    }
    let held = rows_of(local, "nodes").first()?;
    let mut last = node_fields(held);
    for (table, name) in WHOLE {
        let row = local.get(*table).and_then(|rows| rows.first());
        last.insert(name.to_string(), whole_field(table, row));
    }
    let local_pr = rows_of(local, "pull_requests")
        .iter()
        .find(|r| is_primary(r));
    last.insert(PRIMARY_PR.into(), whole_field("pull_requests", local_pr));

    let mut seen: Vec<Fields> = Vec::new();
    let mut whole_seen: BTreeMap<&'static str, Vec<Value>> = BTreeMap::new();
    let mut own: BTreeMap<&'static str, Row> = BTreeMap::new();
    let mut moved = BTreeSet::new();
    let mut removed: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    let mut added: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    let mut minted = false;
    for change in changes {
        let old = image(&change.columns, &change.old);
        let new = image(&change.columns, &change.new);
        if change.table == "nodes" {
            let id = |row: &Option<Row>| row.as_ref().and_then(|r| cell(r, "id").cloned());
            if new.is_none() || (old.is_some() && id(&old) != id(&new)) {
                return None;
            }
            // A trimmed image names only what moved.
            let whole = |row: Row| {
                let mut full = held.clone();
                full.extend(row);
                node_fields(&full)
            };
            let now = new.map(whole).unwrap_or_default();
            let was = old.map(whole);
            minted |= was.is_none();
            let was_there = was.clone().unwrap_or_default();
            for name in was_there.keys().chain(now.keys()) {
                if field(&was_there, name) == field(&now, name) {
                    continue;
                }
                moved.insert(name.clone());
                match now.get(name) {
                    Some(value) => last.insert(name.clone(), value.clone()),
                    None => last.remove(name),
                };
            }
            seen.extend(was);
        } else if let Some(&(table, name)) = WHOLE.iter().find(|(t, _)| *t == change.table) {
            moved.insert(name.to_string());
            let was = whole_field(table, old.as_ref());
            whole_seen.entry(name).or_default().push(was);
            last.insert(name.to_string(), whole_field(table, new.as_ref()));
            own.extend(new.map(|row| (name, row)));
        } else {
            for (side, row) in [(&mut removed, old), (&mut added, new)] {
                if let Some(row) = row {
                    side.entry(change.table.clone()).or_default().push(row);
                }
            }
        }
    }
    cancel_out(&mut removed, &mut added);
    // The primary pull request belongs to the life of the node.
    let primaries = |side: &mut BTreeMap<String, Vec<Row>>| -> Vec<Row> {
        let Some(rows) = side.get_mut("pull_requests") else {
            return Vec::new();
        };
        let (primary, rest) = std::mem::take(rows).into_iter().partition(is_primary);
        *rows = rest;
        primary
    };
    let (old_pr, new_pr) = (primaries(&mut removed), primaries(&mut added));
    if !old_pr.is_empty() || !new_pr.is_empty() {
        moved.insert(PRIMARY_PR.to_string());
        let was = old_pr.first();
        whole_seen.insert(PRIMARY_PR, vec![whole_field("pull_requests", was)]);
        let now = new_pr.into_iter().next_back();
        let shown = whole_field("pull_requests", now.as_ref());
        last.insert(PRIMARY_PR.into(), shown);
        own.extend(now.map(|row| (PRIMARY_PR, row)));
    }
    if minted {
        seen.clear();
        moved.extend(last.keys().cloned());
    } else if seen.is_empty() {
        seen.push(node_fields(held));
    }
    spread_images(&mut seen, whole_seen, &last);
    Some(Ours {
        seen,
        last,
        moved,
        own,
        removed,
        added,
        minted,
    })
}

/// Drop the pairs of list rows that together change nothing.
fn cancel_out(removed: &mut BTreeMap<String, Vec<Row>>, added: &mut BTreeMap<String, Vec<Row>>) {
    // A row that went out and came back, moved or not, is no change.
    for (table, gone) in removed.iter_mut() {
        let Some(new) = added.get_mut(table) else {
            continue;
        };
        gone.retain(|row| {
            let same = new.iter().position(|other| {
                is_primary(other) == is_primary(row) && content(table, other) == content(table, row)
            });
            same.map(|at| new.remove(at)).is_none()
        });
    }
    // A relation changes its table when its far end appears or goes. That is
    // no change of the relation.
    for (from, to) in [
        ("relations", "relations_unresolved"),
        ("relations_unresolved", "relations"),
    ] {
        let (Some(gone), Some(new)) = (removed.get_mut(from), added.get_mut(to)) else {
            continue;
        };
        gone.retain(|row| {
            let key = identity(from, row);
            let same = new.iter().position(|other| identity(to, other) == key);
            same.map(|at| new.remove(at)).is_none()
        });
    }
}

/// Put the seen images of the one-row tables beside those of the node row.
fn spread_images(
    seen: &mut Vec<Fields>,
    mut whole_seen: BTreeMap<&'static str, Vec<Value>>,
    last: &Fields,
) {
    // A field outside the node row reads from its own table's images. Each
    // node image gets the first one, so a group compares whole, and each later
    // image was seen too.
    for name in WHOLE.iter().map(|(_, name)| *name).chain([PRIMARY_PR]) {
        let images = whole_seen.remove(name);
        let images = images.unwrap_or_else(|| vec![field(last, name).clone()]);
        for (nth, image) in images.into_iter().enumerate() {
            if nth == 0 {
                for fields in seen.iter_mut() {
                    fields.insert(name.to_string(), image.clone());
                }
            } else if let Some(mut fields) = seen.last().cloned() {
                fields.insert(name.to_string(), image);
                seen.push(fields);
            }
        }
    }
}

/// Slot 0 is the node's own pull request; the others follow from 1.
fn is_primary(row: &Row) -> bool {
    row.contains_key("number") && cell(row, "seq") == Some(&SqlValue::Integer(0))
}

/// Merge this machine's queued `changes` to one node onto the primary's rows.
/// `local` is the node as this machine holds it. `None`: not a case this merge
/// knows, and the caller takes the primary's rows back as before.
pub(super) fn merge(changes: &[Change], local: &NodeRows, theirs: &NodeRows) -> Option<Merged> {
    if theirs.contains_key("nodes_raw") {
        return None;
    }
    let their_node = rows_of(theirs, "nodes").first()?;
    let ours = fold(changes, local)?;
    let mut primary = node_fields(their_node);
    for (table, name) in WHOLE {
        let row = theirs.get(*table).and_then(|rows| rows.first());
        primary.insert(name.to_string(), whole_field(table, row));
    }
    let their_prs = rows_of(theirs, "pull_requests").to_vec();
    let their_pr = their_prs.iter().find(|r| is_primary(r));
    primary.insert(PRIMARY_PR.into(), whole_field("pull_requests", their_pr));
    // Two machines can mint one id for two different nodes. Those never join.
    if ours.minted && field(&primary, "created_at") != field(&ours.last, "created_at") {
        return None;
    }

    let mut losses = Vec::new();
    let mut out = primary.clone();
    let mut life_is_ours = false;
    let names: BTreeSet<&String> = primary.keys().chain(ours.last.keys()).collect();
    let mut done: BTreeSet<&str> = DERIVED.iter().copied().collect();
    for name in names {
        if done.contains(name.as_str()) {
            continue;
        }
        let alone: &[&str] = &[name.as_str()];
        let group = GROUPS
            .iter()
            .copied()
            .find(|g| g.contains(&name.as_str()))
            .unwrap_or(alone);
        done.extend(group.iter().filter(|n| *n != &name.as_str()));
        merge_group(group, &ours, &primary, &mut out, &mut losses);
        if group == LIFE {
            let same = |a: &Fields, b: &Fields| LIFE.iter().all(|n| field(a, n) == field(b, n));
            life_is_ours = same(&out, &ours.last) && !same(&out, &primary);
        }
    }
    settle_audience_tag(&mut out);
    let status = |f: &Fields| field(f, "status").clone();
    let ours_moved = ours.moved.contains("status");
    let peer_left_it = ours.seen.iter().any(|s| status(s) == status(&primary));
    if life_is_ours || (ours_moved && peer_left_it) {
        out.insert("status".into(), status(&ours.last));
    }

    let mut rows = theirs.clone();
    for (table, _) in NODE_TABLES {
        let list = !matches!(*table, "nodes" | "nodes_raw")
            && !WHOLE.iter().any(|(whole, _)| whole == table);
        if list {
            merge_list(table, &ours, &mut rows, &mut losses);
        }
    }
    for (table, name) in WHOLE {
        let own = ours.own.get(name);
        put_whole(table, field(&out, name), own, local, &mut rows);
    }
    let own = ours.own.get(PRIMARY_PR);
    put_whole(
        "pull_requests",
        field(&out, PRIMARY_PR),
        own,
        local,
        &mut rows,
    );
    rows.retain(|_, list| !list.is_empty());
    let material = out
        .iter()
        .any(|(k, v)| !DERIVED.contains(&k.as_str()) && field(&primary, k) != v)
        || rows
            .iter()
            .any(|(t, list)| t != "nodes" && theirs.get(t) != Some(list))
        || theirs.keys().any(|t| !rows.contains_key(t));
    if material {
        stamp(&mut out, &ours.last, &primary, &rows);
        rows.insert("nodes".into(), vec![node_row(&out, their_node)]);
    }
    Some(Merged { rows, losses })
}

fn merge_group(
    group: &[&str],
    ours: &Ours,
    primary: &Fields,
    out: &mut Fields,
    losses: &mut Vec<Loss>,
) {
    let same = |a: &Fields, b: &Fields| group.iter().all(|n| field(a, n) == field(b, n));
    // Only the peer moved it, or both sides agree.
    if !group.iter().any(|name| ours.moved.contains(*name)) || same(primary, &ours.last) {
        return;
    }
    // The primary holds a value this machine saw before it wrote.
    if ours.seen.iter().any(|seen| same(primary, seen)) {
        for name in group {
            match ours.last.get(*name) {
                Some(value) => out.insert(name.to_string(), value.clone()),
                None => out.remove(*name),
            };
        }
        return;
    }
    let first = ours.seen.first();
    if let [name] = group {
        let base = first.map_or(&Value::Null, |seen| field(seen, name));
        let (mine, peer) = (field(&ours.last, name), field(primary, name));
        if *name == HOLD {
            let mut lost = loss(name, mine, peer);
            (lost.ours, lost.theirs) = (hold_text(mine), hold_text(peer));
            if let Some(joined) = join_holds(mine, peer) {
                out.insert(name.to_string(), joined);
                lost.kept = if peer.is_null() {
                    Kept::Ours
                } else {
                    Kept::Both
                };
            }
            losses.push(lost);
            return;
        }
        if *name == "cost_usd" {
            let n = |v: &Value| v.as_f64().unwrap_or(0.0);
            out.insert(name.to_string(), json!(n(peer) + n(mine) - n(base)));
            return;
        }
        if let (Some(base), Some(mine), Some(peer)) = (words(base), words(mine), words(peer)) {
            let kept = peer
                .iter()
                .filter(|w| mine.contains(w) || !base.contains(w));
            let new = mine
                .iter()
                .filter(|w| !base.contains(w) && !peer.contains(w));
            out.insert(name.to_string(), kept.chain(new).copied().collect());
            return;
        }
    }
    for name in group {
        let (mine, peer) = (field(&ours.last, name), field(primary, name));
        if ours.moved.contains(*name) && mine != peer && *name != NOTE_STAMP {
            losses.push(loss(name, mine, peer));
        }
    }
}

/// A list of plain words, which merges as a set. Null is the empty list.
fn words(value: &Value) -> Option<Vec<&str>> {
    match value {
        Value::Null => Some(Vec::new()),
        Value::Array(items) => items.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

fn loss(name: &str, ours: &Value, theirs: &Value) -> Loss {
    let shown = |v: &Value| match v {
        Value::Null => "nothing".to_string(),
        Value::String(text) => text.chars().take(60).collect(),
        other => other.to_string().chars().take(60).collect(),
    };
    Loss {
        field: name.trim_start_matches("extras.").replace('@', ""),
        ours: shown(ours),
        theirs: shown(theirs),
        kept: Kept::Theirs,
        hold: name == HOLD,
        life: LIFE.contains(&name),
    }
}

/// A hold for a mail. A hold that is not kept must still tell its condition.
fn hold_text(hold: &Value) -> String {
    let read = |at: &str| hold.pointer(at).and_then(Value::as_str);
    let text = match (read("/reason"), read("/release_when")) {
        _ if hold.is_null() => "nothing".to_string(),
        (Some(reason), Some(release)) => format!("{reason} Release when: {release}"),
        _ => hold.to_string(),
    };
    text.chars().take(300).collect()
}

/// Both sides moved the hold. A hold goes away only by a side that saw that
/// same hold, so one side's clear never lifts the other side's new hold, and
/// two different holds bind together. `None` keeps the peer's.
fn join_holds(ours: &Value, theirs: &Value) -> Option<Value> {
    if ours.is_null() {
        return None;
    }
    if theirs.is_null() {
        return Some(ours.clone());
    }
    // A hold neither side can read stays as it is: a broken hold still holds.
    let (Some(a), Some(b)) = (theirs.as_object(), ours.as_object()) else {
        return None;
    };
    let text = |hold: &Map<String, Value>, key: &str| -> Option<String> {
        let text = hold.get(key)?.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_string())
    };
    let mut out = a.clone();
    for key in ["reason", "release_when", "set_by"] {
        let (x, y) = (text(a, key)?, text(b, key)?);
        // A hold the user set needs the user's ruling to lift.
        let user = key == "set_by" && [&x, &y].iter().any(|s| s.eq_ignore_ascii_case("user"));
        let joined = if user {
            "user".to_string()
        } else if x == y {
            x
        } else {
            format!("{}, and {y}", x.trim_end_matches('.'))
        };
        out.insert(key.into(), joined.into());
    }
    // ISO dates sort as text, so the earlier one is the smaller one.
    let review = text(a, "review_on")?.min(text(b, "review_on")?);
    out.insert("review_on".into(), review.into());
    let exempt = |hold: &Map<String, Value>| {
        let list = hold.get(EXEMPT).and_then(Value::as_array);
        list.cloned().unwrap_or_default()
    };
    let theirs = exempt(b);
    let both: Vec<Value> = exempt(a)
        .into_iter()
        .filter(|n| theirs.contains(n))
        .collect();
    out.insert(EXEMPT.into(), both.into());
    Some(out.into())
}

/// The audience also stands in the tags. The merged audience decides it.
fn settle_audience_tag(out: &mut Fields) {
    let audience = field(out, "extras.audience").as_str().map(str::to_string);
    let Some(Value::Array(tags)) = out.get_mut("extras.tags") else {
        return;
    };
    let is_audience = |t: &Value| t.as_str().is_some_and(|t| t.starts_with("audience:"));
    let wanted = audience.map(|a| Value::String(format!("audience:{a}")));
    let there: Vec<&Value> = tags.iter().filter(|t| is_audience(t)).collect();
    if there.is_empty() || there == wanted.iter().collect::<Vec<_>>() {
        return;
    }
    tags.retain(|t| !is_audience(t));
    tags.extend(wanted);
}

fn merge_list(table: &str, ours: &Ours, rows: &mut NodeRows, losses: &mut Vec<Loss>) {
    let empty = Vec::new();
    let removed = ours.removed.get(table).unwrap_or(&empty);
    let mut added = ours.added.get(table).cloned().unwrap_or_default();
    if removed.is_empty() && added.is_empty() {
        return;
    }
    let other = match table {
        "relations" => "relations_unresolved",
        "relations_unresolved" => "relations",
        _ => "",
    };
    let elsewhere: Vec<Vec<Value>> = rows
        .get(other)
        .map(|list| list.iter().map(|r| identity(other, r)).collect())
        .unwrap_or_default();
    let list = rows.entry(table.to_string()).or_default();
    let item = |row: &Row| identity(table, row);
    for gone in removed {
        let key = item(gone);
        let now = added.iter().position(|row| item(row) == key);
        let now = now.map(|at| added.remove(at));
        let peer = list.iter().position(|r| item(r) == key && !is_primary(r));
        let same = peer.and_then(|at| list.get(at));
        let same = same.is_some_and(|row| content(table, row) == content(table, gone));
        match (now, peer) {
            (None, Some(at)) if same => drop(list.remove(at)),
            // Taken out here, changed by the peer: it stays.
            (None, Some(_)) => losses.push(list_loss(table, "removed", "changed")),
            (None, None) => {}
            (Some(now), Some(at)) => {
                if let Some(row) = list.get_mut(at) {
                    rewrite(table, gone, &now, row, losses);
                }
            }
            // The peer took out a row this machine changed: the change stays.
            (Some(now), None) => added.push(now),
        }
    }
    for row in added {
        let key = item(&row);
        if elsewhere.contains(&key) {
            continue;
        }
        if let Some(peer) = list.iter_mut().find(|r| item(r) == key) {
            // The peer has the same item. Only what it lacks comes from here.
            let base = peer.clone();
            for (column, value) in &row {
                if base.get(column) == Some(&SqlValue::Null) {
                    peer.insert(column.clone(), value.clone());
                }
            }
            continue;
        }
        let mut row = row;
        if row.contains_key("seq") && !table.starts_with("relations") {
            let first = i64::from(table == "pull_requests");
            let taken = list.iter().filter_map(|r| cell(r, "seq")?.integer()).max();
            let next = taken.map_or(first, |seq| (seq + 1).max(first));
            row.insert("seq".into(), SqlValue::Integer(next));
        }
        list.push(row);
    }
}

fn list_loss(table: &str, ours: &str, theirs: &str) -> Loss {
    Loss {
        field: table.to_string(),
        ours: ours.to_string(),
        theirs: theirs.to_string(),
        kept: Kept::Theirs,
        hold: table == "findings",
        life: false,
    }
}

/// This machine rewrote a row it saw as `seen` into `now`. Put that onto the
/// peer's copy, column by column.
fn rewrite(table: &str, seen: &Row, now: &Row, row: &mut Row, losses: &mut Vec<Loss>) {
    let peer = row.clone();
    for (column, mine) in now {
        if stamps(table).contains(&column.as_str()) || peer.get(column) == Some(mine) {
            continue;
        }
        if peer.get(column) == seen.get(column) {
            row.insert(column.clone(), mine.clone());
        } else if seen.get(column) != Some(mine) {
            let shown = |v: Option<&SqlValue>| v.map(plain).unwrap_or_default();
            let mut lost = loss(column, &shown(Some(mine)), &shown(peer.get(column)));
            lost.field = format!("{table}.{column}");
            lost.hold = table == "findings";
            lost.life = false;
            losses.push(lost);
        }
    }
    // A finding holds until a side that saw it as it is resolves it.
    let open = |r: &Row| cell(r, "resolved_at") == Some(&SqlValue::Null);
    if table == "findings"
        && content(table, &peer) != content(table, seen)
        && (open(&peer) != open(now))
    {
        row.insert("resolved_at".into(), SqlValue::Null);
        row.insert("resolved_by_session_id".into(), SqlValue::Null);
        losses.push(list_loss(table, "one side resolved it", "open"));
    }
}

/// Every change as a loss, for a node the primary no longer holds.
pub(super) fn all_lost(changes: &[Change]) -> Vec<Loss> {
    let mut out: Vec<Loss> = Vec::new();
    for change in changes {
        let fields = |values: &[SqlValue]| {
            let row: Option<Row> = image(&change.columns, values);
            row.as_ref().map(node_fields).unwrap_or_default()
        };
        if change.table == "nodes" {
            let (old, new) = (fields(&change.old), fields(&change.new));
            let names = new.keys().filter(|n| !DERIVED.contains(&n.as_str()));
            let moved = names.filter(|n| field(&old, n) != field(&new, n));
            out.extend(moved.map(|n| loss(n, field(&new, n), &Value::Null)));
        } else {
            out.push(list_loss(&change.table, "changed", "gone"));
        }
    }
    let mut seen = BTreeSet::new();
    out.retain(|lost| seen.insert(lost.field.clone()));
    out
}

/// Write a whole-row field back as a row. The value is always one side's own,
/// so that side's row brings the stamps along: the primary's row that is
/// there, the row this machine wrote, or the one it holds.
fn put_whole(table: &str, value: &Value, own: Option<&Row>, local: &NodeRows, rows: &mut NodeRows) {
    let slot = |row: &Row| table != "pull_requests" || is_primary(row);
    let list = rows.entry(table.to_string()).or_default();
    let there = list.iter().position(slot);
    let is_it = |row: &&Row| slot(row) && whole_field(table, Some(*row)) == *value;
    if there.is_some_and(|at| list.get(at).as_ref().is_some_and(is_it)) {
        return;
    }
    list.retain(|row| !slot(row));
    let held = local.get(table).into_iter().flatten();
    if let Some(row) = own.into_iter().chain(held).find(is_it) {
        list.insert(0, row.clone());
    }
}

/// The fields every material write moves.
fn stamp(out: &mut Fields, ours: &Fields, primary: &Fields, rows: &NodeRows) {
    let number = |f: &Fields| field(f, "version").as_i64().unwrap_or(0);
    out.insert(
        "version".into(),
        json!(number(ours).max(number(primary)) + 1),
    );
    let touched = |f: &Fields| field(f, "touched_at").as_str().map(str::to_string);
    out.insert(
        "touched_at".into(),
        json!(touched(ours).max(touched(primary))),
    );
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
    out.insert("updated_at".into(), json!(now.to_string()));
    // The marker names each list that is there, even an empty one.
    let mut named: BTreeSet<String> = [ours, primary]
        .iter()
        .filter_map(|f| words(field(f, MARKER)))
        .flatten()
        .map(str::to_string)
        .collect();
    for table in ["sessions", "comments", "encounters", "findings"] {
        if rows.contains_key(table) {
            named.insert(table.to_string());
        }
    }
    let prs = rows_of(rows, "pull_requests");
    let has = |primary: bool| prs.iter().any(|r| is_primary(r) == primary);
    if has(false) {
        named.insert("additional_prs".to_string());
    }
    if has(true) {
        named.insert("primary_pr".to_string());
    } else {
        named.remove("primary_pr");
    }
    out.insert(MARKER.into(), named.into_iter().collect());
}

fn node_row(fields: &Fields, shape: &Row) -> Row {
    let mut extras = Map::new();
    let mut row = Row::new();
    for (name, value) in fields {
        if let Some(key) = name.strip_prefix("extras.") {
            extras.insert(key.to_string(), value.clone());
        } else if !name.starts_with('@') && shape.contains_key(name) {
            row.insert(name.clone(), stored(value));
        }
    }
    let extras = Value::Object(extras).to_string();
    row.insert("extras".into(), SqlValue::Text(extras));
    row
}

/// The changes that turn `from` into `to`, as whole row images. `keys` names
/// each table's key columns.
pub(super) fn difference(
    from: &NodeRows,
    to: &NodeRows,
    keys: &BTreeMap<String, Vec<String>>,
) -> Vec<Change> {
    let mut out = Vec::new();
    let empty = Vec::new();
    for (table, _) in NODE_TABLES {
        let (old, new) = (
            from.get(*table).unwrap_or(&empty),
            to.get(*table).unwrap_or(&empty),
        );
        let Some(key) = keys.get(*table) else {
            continue;
        };
        let of = |row: &Row| key.iter().map(|k| row.get(k).cloned()).collect::<Vec<_>>();
        let mut push = |op: Op, old: Option<&Row>, new: Option<&Row>| {
            let Some(shape) = new.or(old) else { return };
            let values = |row: Option<&Row>| -> Vec<SqlValue> {
                row.map_or_else(Vec::new, |row| {
                    let of = |c: &String| row.get(c).cloned().unwrap_or(SqlValue::Null);
                    shape.keys().map(of).collect()
                })
            };
            out.push(Change {
                op,
                table: table.to_string(),
                columns: shape.keys().cloned().collect(),
                old: values(old),
                new: values(new),
                narrowed: false,
            });
        };
        for row in old {
            match new.iter().find(|other| of(other) == of(row)) {
                None => push(Op::Delete, Some(row), None),
                Some(other) if other != row => push(Op::Update, Some(row), Some(other)),
                Some(_) => {}
            }
        }
        for row in new {
            if !old.iter().any(|other| of(other) == of(row)) {
                push(Op::Insert, None, Some(row));
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "backlog_share_merge_tests.rs"]
mod tests;
