//! One cached decisions read per process, answering the merge gate's
//! repeated `fno backlog decisions` argv in process.
//!
//! Every spawned CLI re-read the whole decision store and, for a subject
//! that is no wellformed node id (`pr-hold:`, `merge-grant:`, waiver
//! shapes), also loaded the whole machine graph through `soft_entries`,
//! then read the store a second time for near misses. One decide pass
//! spawned six such reads and the decide+effect double pass repeated
//! them; under fleet contention each became a 60-80 s core, which is the load spike this module removes.
//! This module reads the store once per decision written (keyed on the
//! rows' own version, so a ruling that lands rebuilds on the next query and
//! another graph write does not) and renders the payload shape the CLI
//! stdout carries. The fields no gate parser reads (`plan_rulings`, the standing-law block) stay
//! unset: `operator_law_rows`, `user_ruling_rows` and `held()` consume
//! the `decisions` array alone.

use serde_json::{json, Value};

use super::decisions::ContentStamp;
use super::decisions_cli::CoreError;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

/// The argv shapes the gate asks: `backlog decisions [subject]
/// [--lane L] [--state S] [--limit N] [--subject S] --json`. `None`
/// when `args` is not that shape: an unknown flag, an `--output` ask,
/// or a missing `--json` falls through to the real CLI, which renders
/// or refuses exactly as today.
struct Query<'a> {
    subject: Option<&'a str>,
    lane: Option<&'a str>,
    state: Option<&'a str>,
    limit: u32,
}

fn parse_query(args: &[String]) -> Option<Query<'_>> {
    if args.len() < 2
        || args.first().map(String::as_str) != Some("backlog")
        || args.get(1).map(String::as_str) != Some("decisions")
    {
        return None;
    }
    let Some(rest) = args.get(2..) else {
        return None;
    };
    // The machine-output ask rides the shared contract helpers, which
    // accept both CLI spellings; a human-shaped argv falls through to the
    // CLI, which renders or refuses exactly as today.
    if !crate::json_output::requested(args) {
        return None;
    }
    let mut subject: Option<&str> = None;
    let mut lane = None;
    let mut state = None;
    let mut limit = 0u32;
    let mut i = 0usize;
    while let Some(arg) = rest.get(i) {
        let arg = arg.as_str();
        if crate::json_output::is_flag(arg) {
            i += 1;
            continue;
        }
        match arg {
            "--lane" => {
                lane = rest.get(i + 1).map(String::as_str);
                i += 2;
            }
            "--state" => {
                state = rest.get(i + 1).map(String::as_str);
                i += 2;
            }
            "--limit" => {
                // A value that does not parse falls through to the CLI,
                // which refuses it with usage; answering unlimited here
                // would read milder than the command the caller named.
                match rest.get(i + 1).and_then(|v| v.parse().ok()) {
                    Some(parsed) => limit = parsed,
                    None => return None,
                }
                i += 2;
            }
            "--subject" => {
                // Deprecated alias form: its value is the subject.
                if subject.is_some() {
                    return None;
                }
                subject = rest.get(i + 1).map(String::as_str);
                i += 2;
            }
            _ if arg.starts_with("--") => return None,
            _ => {
                if subject.is_some() {
                    return None;
                }
                subject = Some(arg);
                i += 1;
            }
        }
    }
    Some(Query {
        subject,
        lane,
        state,
        limit,
    })
}

type FileMeta = Option<(SystemTime, u64)>;

/// Decision-store identity behind the caches, read per call: the table's own
/// content version, plus the mtime and size of the journal files that hold
/// the rest. Those files move only when a decision lands; the graph store's
/// files move every few seconds under a working fleet, so they are no part
/// of it. The user key whose signature wide law needs is part of it too: an
/// installed certificate changes which rows are admitted and writes no row.
/// The authority recheck a long decide owes must see a decision that
/// lands mid-process, whichever side it lands on.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StoreKey {
    graph: PathBuf,
    rows: ContentStamp,
    files: [FileMeta; 4],
    user_key: Option<String>,
}

fn file_meta(path: &Path) -> FileMeta {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// None when the table cannot be read: the caller then reads through and
/// caches nothing.
pub(crate) fn store_key(graph: &Path, jsonl: &Path) -> Option<StoreKey> {
    let store = crate::event_store::store_path(jsonl);
    let mut wal = store.as_os_str().to_os_string();
    wal.push("-wal");
    Some(StoreKey {
        graph: graph.to_path_buf(),
        rows: super::decisions::content_stamp(graph).ok()?,
        files: [
            file_meta(jsonl),
            file_meta(&store),
            file_meta(Path::new(&wal)),
            file_meta(&jsonl.with_file_name("decisions-archive.jsonl")),
        ],
        user_key: crate::identity::trusted_user_key(),
    })
}

struct CachedStore {
    key: StoreKey,
    rows: Arc<Vec<Value>>,
    damaged: usize,
}

fn cached_store() -> &'static Mutex<Option<CachedStore>> {
    static CACHE: OnceLock<Mutex<Option<CachedStore>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// One store read's outcome, typed rather than a string error: the rows
/// with their damaged count, or the reason the store could not be read.
enum StoreRead {
    Rows(Arc<Vec<Value>>, usize),
    Unreadable(String),
}

/// The store rows for this process, admitted and damaged-counted, read
/// once per decision written, so a long-lived gate process never answers
/// from stale rows.
fn store_rows() -> StoreRead {
    let graph = crate::graph_get::default_graph_path();
    let jsonl = crate::decision_index::default_state_path("decisions.jsonl");
    store_rows_at(&graph, &jsonl)
}

fn store_rows_at(graph: &Path, jsonl: &Path) -> StoreRead {
    // Taken before the read: a ruling landing mid-read leaves an old key,
    // and the next call reads again.
    let key = store_key(graph, jsonl);
    let Ok(mut guard) = cached_store().lock() else {
        return StoreRead::Unreadable("the store cache lock poisoned".to_string());
    };
    if let Some(hit) = guard.as_ref().filter(|hit| key.as_ref() == Some(&hit.key)) {
        return StoreRead::Rows(hit.rows.clone(), hit.damaged);
    }
    match crate::decision_index::read_store_rows(graph, jsonl) {
        Ok((rows, damaged)) => {
            let rows = Arc::new(rows);
            *guard = key.map(|key| CachedStore {
                key,
                rows: rows.clone(),
                damaged,
            });
            StoreRead::Rows(rows, damaged)
        }
        Err(reason) => StoreRead::Unreadable(reason),
    }
}

pub(crate) fn live() -> Result<crate::decision_index::Index, CoreError> {
    live_at(
        &crate::graph_get::default_graph_path(),
        &crate::decision_index::default_state_path("decisions.jsonl"),
    )
}

fn live_at(graph: &Path, jsonl: &Path) -> Result<crate::decision_index::Index, CoreError> {
    match store_rows_at(graph, jsonl) {
        StoreRead::Rows(rows, damaged) => {
            let mut index = crate::decision_index::derive_rows(rows.as_ref().clone(), damaged);
            crate::decision_index::drop_expired(&mut index, graph);
            Ok(index)
        }
        StoreRead::Unreadable(reason) => Err(CoreError::Read(reason)),
    }
}

/// The store at a few subjects, over the machine's default paths.
pub(crate) fn at_subjects(
    subjects: &[&str],
) -> Result<crate::decision_index::SubjectRows, CoreError> {
    at_subjects_in(
        &crate::graph_get::default_graph_path(),
        &crate::decision_index::default_state_path("decisions.jsonl"),
        subjects,
    )
}

/// The default reads skip archived rows, and the archive takes retractions
/// too. A retraction must keep counting, so a store with an archive is read
/// whole.
pub(crate) fn at_subjects_in(
    graph: &Path,
    jsonl: &Path,
    subjects: &[&str],
) -> Result<crate::decision_index::SubjectRows, CoreError> {
    let (rows, damaged) = if crate::decision_index::graph_archive(graph).exists() {
        crate::decision_index::read_store_rows_everything(graph, jsonl)
            .map_err(|error| CoreError::Read(error.0))?
    } else {
        match store_rows_at(graph, jsonl) {
            StoreRead::Rows(rows, damaged) => (rows.as_ref().clone(), damaged),
            StoreRead::Unreadable(reason) => return Err(CoreError::Read(reason)),
        }
    };
    let mut found = crate::decision_index::rows_at(rows, damaged, subjects);
    crate::decision_index::drop_expired(&mut found.live, graph);
    Ok(found)
}

/// The machine graph rows for expiry and resolution: the shared snapshot,
/// one read per graph change, so the merge gate's per-PR law listing stops
/// re-reading the whole graph on every call.
pub(crate) fn cached_graph_entries() -> Result<Arc<Vec<Value>>, CoreError> {
    crate::gc_sweep::graph_snapshot::working_rows(&crate::graph_get::default_graph_path())
        .map_err(|error| CoreError::Read(error.0))
}

/// The graph entries a subject query reads: its own row, or the whole graph
/// shared with every other query until the graph changes.
enum Soft {
    Own(Vec<Value>),
    Shared(Arc<Vec<Value>>),
}

impl Soft {
    fn rows(&self) -> &[Value] {
        match self {
            Soft::Own(rows) => rows,
            Soft::Shared(rows) => rows,
        }
    }
}

/// The graph entries a subject query needs. A scheme-shaped subject
/// (`pr-hold:`, `merge-grant:`, waiver) is no node spelling, so the
/// resolution tiers cannot answer it and the graph read the CLI pays
/// is pure waste; node ids keep the `read_one` fast path. Every other
/// spelling needs the whole graph, which the daemon's PR passes ask for
/// once per open PR: the shared snapshot serves them one read per graph
/// change, not one per PR.
fn entries_for(subject: Option<&str>, lane: Option<&str>) -> Option<Soft> {
    let subject = subject?;
    let subject = subject.trim();
    if !crate::backlog::node_ref::is_wellformed_node_id(subject) && subject.contains(':') {
        return None;
    }
    match super::decisions_cli::soft_scope(subject, lane) {
        super::decisions_cli::SoftScope::Row(row) => Some(Soft::Own(vec![row])),
        super::decisions_cli::SoftScope::Whole => whole_graph().map(Soft::Shared),
        super::decisions_cli::SoftScope::Nothing => None,
    }
}

/// The soft half of [`cached_graph_entries`]: an empty or unreadable graph
/// matches subjects literally, and a failed read says so.
fn whole_graph() -> Option<Arc<Vec<Value>>> {
    match cached_graph_entries() {
        Ok(rows) => (!rows.is_empty()).then_some(rows),
        Err(error) => {
            super::decisions_cli::note_unread_graph(&error.to_string());
            None
        }
    }
}

/// One cached answer: the payload bytes the CLI stdout would carry, or
/// the unreadable-store line the CLI would print at exit 1. Typed rather
/// than a string error (docs/rust-style.md R6).
pub(crate) enum Answer {
    Bytes(Vec<u8>),
    Unreadable(String),
}

/// The cached answer for one decisions argv, or `None` when `args` is
/// not a cacheable decisions query (the caller spawns the CLI).
pub(crate) fn payload(args: &[String]) -> Option<Answer> {
    let query = parse_query(args)?;
    if crate::gc_sweep::graph_snapshot::background() {
        return Some(render(&query));
    }
    let graph = crate::graph_get::default_graph_path();
    let jsonl = crate::decision_index::default_state_path("decisions.jsonl");
    // A render reads the graph too, so its version rides the key here.
    let key = store_key(&graph, &jsonl).zip(crate::backlog::api_version(&graph).ok());
    if let Some(bytes) = key.as_ref().and_then(|key| rendered_hit(key, args)) {
        return Some(Answer::Bytes(bytes));
    }
    let answer = render(&query);
    if let (Some(key), Answer::Bytes(bytes)) = (key, &answer) {
        remember_rendered(key, args, bytes);
    }
    Some(answer)
}

/// How long one rendered answer serves the same argv over the same store
/// version. One gate pass asks the identical law listing several times per
/// PR; the bound keeps the clock-read expiry lifecycle current.
const RENDER_REUSE: std::time::Duration = std::time::Duration::from_secs(5);
const RENDERED_CAP: usize = 16;

type RenderKey = (StoreKey, i64);

struct Rendered {
    key: RenderKey,
    args: Vec<String>,
    at: std::time::Instant,
    bytes: Vec<u8>,
}

fn rendered() -> &'static Mutex<Vec<Rendered>> {
    static RENDERED: OnceLock<Mutex<Vec<Rendered>>> = OnceLock::new();
    RENDERED.get_or_init(|| Mutex::new(Vec::new()))
}

fn rendered_hit(key: &RenderKey, args: &[String]) -> Option<Vec<u8>> {
    let guard = rendered().lock().ok()?;
    guard
        .iter()
        .find(|r| r.key == *key && r.args == args && r.at.elapsed() < RENDER_REUSE)
        .map(|r| r.bytes.clone())
}

fn remember_rendered(key: RenderKey, args: &[String], bytes: &[u8]) {
    let Ok(mut guard) = rendered().lock() else {
        return;
    };
    guard.retain(|r| r.key == key && r.args != args && r.at.elapsed() < RENDER_REUSE);
    if guard.len() >= RENDERED_CAP {
        guard.clear();
    }
    guard.push(Rendered {
        key,
        args: args.to_vec(),
        at: std::time::Instant::now(),
        bytes: bytes.to_vec(),
    });
}

/// The cached answer shaped as a spawned CLI's `(exit code, stdout,
/// stderr)`, so a probe swaps the spawn for it without a second match.
pub(crate) fn as_cli_output(args: &[String]) -> Option<(Option<i32>, Vec<u8>, Vec<u8>)> {
    Some(match payload(args)? {
        Answer::Bytes(bytes) => (Some(0), bytes, Vec::new()),
        Answer::Unreadable(reason) => (Some(1), Vec::new(), format!("{reason}\n").into_bytes()),
    })
}

fn render(query: &Query) -> Answer {
    match store_rows() {
        StoreRead::Rows(rows, damaged) => render_rows(&rows, damaged, query),
        StoreRead::Unreadable(reason) => Answer::Unreadable(reason),
    }
}

/// The pure render over given rows: the store seam tests inject against,
/// and the shape the CLI stdout carries for the fields the gate reads.
fn render_rows(rows: &[Value], damaged: usize, query: &Query) -> Answer {
    let soft = entries_for(query.subject, query.lane);
    // The law listing (no subject) needs the graph when any row reads it:
    // the cached read answers with no store clone and one graph read per
    // store version, instead of one per render.
    let cached_read = if soft.is_none()
        && super::decisions_cli::any_row_reads_graph(rows, query.subject, query.lane)
    {
        Some(cached_graph_entries())
    } else {
        None
    };
    let (graph_rows, unread) = match cached_read {
        Some(Ok(rows)) => (Some(rows), None),
        Some(Err(e)) => (None, Some(e.to_string())),
        None => (None, None),
    };
    let ent = super::decisions_cli::GraphEntries {
        graph: soft
            .as_ref()
            .map(Soft::rows)
            .or(graph_rows.as_deref().map(|v| &v[..])),
        unread: unread.as_deref(),
    };
    let listing = super::decisions_cli::list_core_over(
        rows,
        damaged,
        ent,
        query.subject,
        query.lane,
        query.state,
        false,
    );
    let uncapped = listing.rows.len();
    let mut decisions = listing.rows;
    if query.limit > 0 && decisions.len() > query.limit as usize {
        decisions.truncate(query.limit as usize);
    }
    let truncated = decisions.len() < uncapped;
    // The near-miss scan reads the cached rows, never a second store
    // read: the rows are the same set the CLI's second read would
    // return within one process lifetime.
    let near = query
        .subject
        .map(|subject| super::decisions_cli::near_miss_subjects(subject, rows, ent.graph))
        .unwrap_or_default();
    let payload = json!({
        "subject": listing.label,
        "decisions": decisions,
        "total": uncapped,
        "truncated": truncated,
        "damaged": listing.damaged,
        "matched_by": Value::Null,
        "near_misses": near
            .iter()
            .map(|(subject, count)| json!({"subject": subject, "count": count}))
            .collect::<Vec<Value>>(),
    });
    match serde_json::to_vec(&payload) {
        Ok(bytes) => Answer::Bytes(bytes),
        Err(reason) => Answer::Unreadable(reason.to_string()),
    }
}

#[cfg(test)]
#[path = "decisions_cache_tests.rs"]
mod tests;
