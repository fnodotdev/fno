//! Additional-PR openness: whether a done node's `additional_prs` entry
//! still holds its worker. The recorded state answers first; the entry's
//! url is judged against every node's primary PR before anything reads a
//! tracker.

use crate::backlog::row_facts::RowFacts;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A pull request's live state, as one read reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrState {
    Open,
    Merged,
    Closed,
}

/// Normalized primary `pr_url` -> every node carrying it, with that node's
/// recorded `merge_status`.
pub(crate) type PrimaryIndex = HashMap<String, Vec<(String, Option<String>)>>;

/// Compare urls the way merges repeat them: case-insensitive, whitespace
/// trimmed, at most one trailing slash.
pub(crate) fn normalize_url(url: &str) -> String {
    let trimmed = url.trim();
    let stripped = trimmed.strip_suffix('/').unwrap_or(trimmed);
    stripped.to_ascii_lowercase()
}

/// Map every node's primary `pr_url` to the nodes carrying it.
pub(crate) fn primary_index(entries: &[Value]) -> PrimaryIndex {
    let mut index: PrimaryIndex = HashMap::new();
    for entry in entries {
        let Some(node_id) = RowFacts::id_of(entry) else {
            continue;
        };
        let Some(url) = entry.get("pr_url").and_then(Value::as_str) else {
            continue;
        };
        if url.trim().is_empty() {
            continue;
        }
        index.entry(normalize_url(url)).or_default().push((
            node_id.to_string(),
            entry
                .get("merge_status")
                .and_then(Value::as_str)
                .map(str::to_string),
        ));
    }
    index
}

/// Whether an `additional_prs` entry still holds its node's worker (`true`
/// is open, the fail-closed direction). Rules, first match settles:
///
/// 1. the entry's own `merge_status` reads `merged` or `closed`;
/// 2. its `url` is the primary of a node whose `merge_status` reads
///    `merged` - the node itself may be the holder;
/// 3. its `url` is the primary of a node OTHER than `node_id` - that node's
///    own worker holds on the PR, so this node's worker does not wait for
///    it.
///
/// An entry with no `url` matches neither rule 2 nor rule 3. Nothing here
/// queries a live tracker: recording the state at merge time is the merge
/// command's job, and the sweep's settle pass reads one PR only for an entry
/// these rules cannot settle.
pub(crate) fn additional_pr_open(extra: &Value, node_id: &str, primaries: &PrimaryIndex) -> bool {
    if matches!(
        extra.get("merge_status").and_then(Value::as_str),
        Some("merged") | Some("closed")
    ) {
        return false;
    }
    let Some(url) = extra.get("url").and_then(Value::as_str) else {
        return true;
    };
    let Some(holders) = primaries.get(&normalize_url(url)) else {
        return true;
    };
    !holders.iter().any(|(holder, merge_status)| {
        merge_status.as_deref() == Some("merged") || holder != node_id
    })
}

/// One planned stamp: the node, the PR, and the recorded outcome. A stamp
/// with `primary` set rides the node's own primary PR; the rest target one
/// `additional_prs` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrStamp {
    pub(crate) node: String,
    pub(crate) number: i64,
    pub(crate) url: Option<String>,
    pub(crate) merge_status: &'static str,
    pub(crate) primary: bool,
}

/// A GitHub PR url's REST path and its number:
/// `https://github.com/<owner>/<repo>/pull/<n>` gives
/// `repos/<owner>/<repo>/pulls/<n>` with that n. Any other shape falls
/// back to the caller's `{owner}/{repo}` placeholders and entry number.
/// The url is the read's authority, so the stamp names the PR the read
/// actually answered, never a diverging `number` field.
fn rest_path_and_number(url: &str) -> Option<(String, i64)> {
    let normalized = super::pr_link::canonical_pr_url(
        &normalize_url(url),
        &super::pr_link::repo_alias_map(None),
    );
    let rest = normalized.strip_prefix("https://github.com/")?;
    let mut segs = rest.split('/');
    let owner = segs.next()?;
    let repo = segs.next()?;
    let kind = segs.next()?;
    let n = segs.next()?;
    if kind != "pull" {
        return None;
    }
    let n: i64 = n.parse().ok()?;
    Some((format!("repos/{owner}/{repo}/pulls/{n}"), n))
}

/// The primary arm's one read: the REST path from the node's own `pr_url`,
/// else `repos/{owner}/{repo}/pulls/<pr_number>` when the url is blank or
/// missing, else no read at all - a url that does not parse is never
/// re-guessed into a repo. Only a `Merged` answer plans a stamp; `Open`,
/// `Closed` and an unreadable answer leave the node exactly as it was.
fn primary_read(
    entry: &Value,
    cwd: &str,
    read: &mut dyn FnMut(&str, &str) -> Option<PrState>,
) -> Option<PrStamp> {
    let node_id = RowFacts::id_of(entry)?.to_string();
    let pr_url = entry.get("pr_url").and_then(Value::as_str);
    let (path, number, url) = match pr_url.and_then(rest_path_and_number) {
        Some((path, n)) => (path, n, pr_url.map(str::to_string)),
        None => {
            if pr_url.is_some_and(|u| !u.trim().is_empty()) {
                return None;
            }
            let n = entry.get("pr_number").and_then(Value::as_i64)?;
            (format!("repos/{{owner}}/{{repo}}/pulls/{n}"), n, None)
        }
    };
    match read(&path, cwd)? {
        PrState::Merged => Some(PrStamp {
            node: node_id,
            number,
            url,
            merge_status: "merged",
            primary: true,
        }),
        PrState::Open | PrState::Closed => None,
    }
}

/// One GitHub read per unsettled PR on a held node, planned ahead of the
/// settle. A done node carrying an open do row and a `cwd` is visited: a
/// node whose own merge is unrecorded reads its primary once, and a merged
/// node's unsettled extras are each read once. A node with no `cwd` gets no
/// read, an entry with no number gets no path, and `Open` plus an
/// unreadable answer plan nothing.
pub(crate) fn plan_stamps(
    entries: &[Value],
    read: &mut dyn FnMut(&str, &str) -> Option<PrState>,
) -> Vec<PrStamp> {
    let mut stamps = Vec::new();
    let primaries = primary_index(entries);
    for entry in entries {
        let Some(node_id) = RowFacts::id_of(entry) else {
            continue;
        };
        if entry.get("status").and_then(Value::as_str) != Some("done") {
            continue;
        }
        let has_open_do = entry
            .get("sessions")
            .and_then(Value::as_array)
            .is_some_and(|rows| rows.iter().any(crate::graph_store::is_open_do_row));
        if !has_open_do {
            continue;
        }
        let Some(cwd) = entry.get("cwd").and_then(Value::as_str) else {
            continue;
        };
        let merge_status = entry.get("merge_status").and_then(Value::as_str);
        if merge_status == Some("merged") {
            // fall through to the extras
        } else if merge_status.is_none() {
            // An out-of-band merge the writers never recorded: the one gap
            // the reaper cannot settle past. One read records it; anything
            // else the read could answer leaves the node held.
            if let Some(stamp) = primary_read(entry, cwd, read) {
                stamps.push(stamp);
            } else {
                continue;
            }
        } else {
            // A recorded failure or closed outcome is a verdict, not a gap.
            continue;
        }
        stamps.extend(extra_stamps(entry, node_id, &primaries, cwd, read).0);
    }
    stamps
}

/// One read per unsettled extra on one node: the stamps for every extra
/// that read merged or closed, and whether EVERY unsettled extra settled
/// that way. An open, unreadable or numberless extra plans no stamp and
/// makes the second answer false.
fn extra_stamps(
    entry: &Value,
    node_id: &str,
    primaries: &PrimaryIndex,
    cwd: &str,
    read: &mut dyn FnMut(&str, &str) -> Option<PrState>,
) -> (Vec<PrStamp>, bool) {
    let mut stamps = Vec::new();
    let mut all_settled = true;
    for extra in entry
        .get("additional_prs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if !additional_pr_open(extra, node_id, primaries) {
            continue;
        }
        let url = extra.get("url").and_then(Value::as_str);
        let from_url = url.and_then(rest_path_and_number);
        let number = match from_url {
            Some((_, n)) => n,
            None => match extra.get("number").and_then(Value::as_i64) {
                Some(n) => n,
                None => {
                    all_settled = false;
                    continue;
                }
            },
        };
        let path = from_url
            .map(|(p, _)| p)
            .unwrap_or_else(|| format!("repos/{{owner}}/{{repo}}/pulls/{number}"));
        let merge_status = match read(&path, cwd) {
            Some(PrState::Merged) => "merged",
            Some(PrState::Closed) => "closed",
            Some(PrState::Open) | None => {
                all_settled = false;
                continue;
            }
        };
        stamps.push(PrStamp {
            node: node_id.to_string(),
            number,
            url: url.map(str::to_string),
            merge_status,
            primary: false,
        });
    }
    (stamps, all_settled)
}

/// The extras on one held node, settled by one GitHub read each: true when
/// every unsettled extra reads merged or closed and, with `write` set, every
/// stamp the store's own door applied. False on any open, unread or refused
/// answer, and on an unreadable graph: the hold stands.
/// The roster reaper asks it for the one node a `pr state contradicts`
/// hold names, so the reads stay bounded by the listed sessions.
pub(crate) fn settle_node_extras(
    home: &crate::paths::AgentsHome,
    node: &str,
    read: &mut dyn FnMut(&str, &str) -> Option<PrState>,
    write: bool,
) -> bool {
    let store = crate::backlog::api::Store::new(&crate::gc_sweep::graph_path(home));
    let Ok(rows) = crate::graph_store::read_rows_where(
        &store.graph,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(vec![node.to_string()]),
                ..Default::default()
            },
            fields: Some(
                [
                    "id",
                    "status",
                    "cwd",
                    "pr_url",
                    "merge_status",
                    "additional_prs",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ),
            ..Default::default()
        },
    ) else {
        return false;
    };
    let Some(entry) = rows.iter().find(|row| RowFacts::id_of(row) == Some(node)) else {
        return false;
    };
    let Some(cwd) = crate::backlog::row_facts::str_field(entry, "cwd") else {
        return false;
    };
    let (stamps, all_settled) = extra_stamps(entry, node, &primary_index(&rows), cwd, read);
    if !all_settled {
        return false;
    }
    !write
        || stamps.iter().all(|stamp| {
            crate::backlog::api::pull_request_stamp(
                &store,
                &stamp.node,
                stamp.number,
                stamp.url.as_deref(),
                stamp.merge_status,
            )
            .is_ok_and(|payload| payload.success)
        })
}

/// Write planned stamps into rows in memory, for the dry run. The first
/// matching entry per stamp wins; an already-settled entry is skipped. A
/// primary stamp fills the node's top-level `merge_status` when absent or
/// null; the extras arm is unchanged.
pub(crate) fn apply_stamps(entries: &mut [Value], stamps: &[PrStamp]) {
    for stamp in stamps {
        for entry in entries.iter_mut() {
            if RowFacts::id_of(entry) != Some(stamp.node.as_str()) {
                continue;
            }
            if stamp.primary {
                if matches!(entry.get("merge_status"), None | Some(Value::Null)) {
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert(
                            "merge_status".to_string(),
                            Value::String(stamp.merge_status.to_string()),
                        );
                    }
                }
                break;
            }
            let Some(extras) = entry
                .get_mut("additional_prs")
                .and_then(Value::as_array_mut)
            else {
                break;
            };
            for extra in extras {
                if extra.get("number").and_then(Value::as_i64) != Some(stamp.number) {
                    continue;
                }
                if let Some(want) = &stamp.url {
                    let got = extra.get("url").and_then(Value::as_str).map(normalize_url);
                    if got.as_deref() != Some(normalize_url(want).as_str()) {
                        continue;
                    }
                }
                if matches!(
                    extra.get("merge_status").and_then(Value::as_str),
                    Some("merged") | Some("closed")
                ) {
                    continue;
                }
                if let Some(obj) = extra.as_object_mut() {
                    obj.insert(
                        "merge_status".to_string(),
                        Value::String(stamp.merge_status.to_string()),
                    );
                }
                break;
            }
            break;
        }
    }
}

/// How long a `(path, cwd)` answer is trusted across separate retirement
/// sweeps before the next sweep pays for a fresh one. A PR's open/merged
/// state does not flip faster than this, and a stale answer only ever
/// holds a row longer (never retires on stale data), so widening the
/// window costs nothing but launches. Chosen to span several sweep ticks
/// at the governor's steady-state cadence: the cross-pass win depends on
/// this exceeding the real interval between sweeps, never on undercutting
/// it.
const PR_STATE_CACHE_TTL: Duration = Duration::from_secs(600);

/// No eviction beyond the TTL check on read: entries for a session that
/// never comes up again sit until the process exits. The daemon restarts
/// often enough (an update, a crash watchdog) that one process's lifetime
/// bounds the key count to roughly one roster's worth, never an
/// unbounded history.
fn pr_state_cache() -> &'static Mutex<HashMap<(String, String), (Instant, Option<PrState>)>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, String), (Instant, Option<PrState>)>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The state-shaped REST read behind the sweep's PR questions: `gh api
/// <path>` in the given cwd. `None` unreadable - an unreadable answer never
/// stamps and never retires. Bounded 30s; the caller caches per
/// `(path, cwd)` for one pass, and this cache carries the answer across
/// passes for `PR_STATE_CACHE_TTL`, so a roster of many sessions does not
/// relaunch `gh` for every one of them on every retirement sweep.
pub(crate) fn gh_pr_state(path: &str, cwd: &str) -> Option<PrState> {
    let key = (path.to_string(), cwd.to_string());
    {
        let cache = pr_state_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((seen, state)) = cache.get(&key) {
            if seen.elapsed() < PR_STATE_CACHE_TTL {
                return *state;
            }
        }
    }
    let state = gh_pr_state_uncached(path, cwd);
    pr_state_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, (Instant::now(), state));
    state
}

fn gh_pr_state_uncached(path: &str, cwd: &str) -> Option<PrState> {
    // The sweep repeats these reads, so a door-eligible GET rides the ETag
    // door; a refusal degrades to the same None an unreadable answer
    // reads as. The plain spawn is the fallback for ineligible argv.
    let cwd_path = std::path::Path::new(cwd);
    let argv = ["api".to_string(), path.to_string()];
    let spawn = |args: &[&str]| {
        crate::loopcheck::bounded_read(
            "gh".as_ref(),
            args,
            cwd_path,
            "gc-sweep",
            std::time::Duration::from_secs(30),
        )
        .map(|out| (out.status.success(), out.stdout, String::new()))
        .map_err(|e| crate::loopcheck::bounded_read_diagnostic("gc-sweep", &e))
    };
    let answer = crate::gh_etag::route(&argv, cwd_path, &spawn).unwrap_or_else(|| {
        spawn(&["api", path])
            .map(|(ok, out, err)| (ok, String::from_utf8_lossy(&out).into_owned(), err))
    });
    let (ok, body, _) = answer.ok()?;
    if !ok {
        return None;
    }
    let v: Value = serde_json::from_str(&body).ok()?;
    if v.get("merged_at").and_then(Value::as_str).is_some() {
        return Some(PrState::Merged);
    }
    match v.get("state").and_then(Value::as_str) {
        Some("open") => Some(PrState::Open),
        Some("closed") => Some(PrState::Closed),
        _ => None,
    }
}

/// The production reader for one settle or dry-run pass: every
/// `(path, cwd)` answer is read once and cached for the pass.
pub(crate) fn gh_pr_state_reader() -> impl FnMut(&str, &str) -> Option<PrState> {
    let mut cache: HashMap<(String, String), Option<PrState>> = HashMap::new();
    move |path: &str, cwd: &str| {
        *cache
            .entry((path.to_string(), cwd.to_string()))
            .or_insert_with(|| gh_pr_state(path, cwd))
    }
}

/// The stamp pass ahead of the settle: one GitHub read per unsettled PR on
/// a held node, one store stamp per answer - the primary's through
/// `primary_pr_stamp`, an extra's through `pull_request_stamp` - each write
/// confirmed on the returned node. Every stamp refusal is named, and its
/// row keeps its hold. An unreadable graph plans nothing here: the settle's
/// own read names the refusal, and both legs share the store.
pub(crate) fn stamp_pass(
    home: &crate::paths::AgentsHome,
    read: &mut dyn FnMut(&str, &str) -> Option<PrState>,
) -> (Vec<(String, String)>, Option<Vec<Value>>) {
    let mut refusals = Vec::new();
    let store = crate::backlog::api::Store::new(&crate::gc_sweep::graph_path(home));
    let Ok(entries) = crate::graph_store::read_rows_where(
        &store.graph,
        &crate::backlog::RowQuery {
            fields: Some(
                [
                    "deferred_kind",
                    "id",
                    "status",
                    "cwd",
                    "sessions",
                    "pr_number",
                    "pr_url",
                    "merge_status",
                    "additional_prs",
                    "completed_at",
                    "superseded_by",
                    "deferred_at",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .map_err(|error| crate::backlog::api::ApiError(error.to_string())) else {
        return (refusals, None);
    };
    let stamps = plan_stamps(&entries, read);
    // With no stamp planned this pass wrote nothing, so its rows still
    // describe the store and the settle pass may read them instead.
    let unchanged = stamps.is_empty().then_some(entries);
    for stamp in stamps {
        let kind = if stamp.primary {
            "primary stamp"
        } else {
            "stamp"
        };
        let result = if stamp.primary {
            crate::backlog::api::primary_pr_stamp(
                &store,
                &stamp.node,
                stamp.number,
                stamp.url.as_deref(),
                stamp.merge_status,
            )
        } else {
            crate::backlog::api::pull_request_stamp(
                &store,
                &stamp.node,
                stamp.number,
                stamp.url.as_deref(),
                stamp.merge_status,
            )
        };
        match result {
            Ok(payload) if payload.success => {
                let confirmed = payload.node.as_ref().is_some_and(|node| {
                    if stamp.primary {
                        node.primary_pr.as_ref().is_some_and(|pr| {
                            pr.number == Some(stamp.number)
                                && pr.merge_status.as_deref() == Some(stamp.merge_status)
                        })
                    } else {
                        node.additional_prs.iter().flatten().any(|extra| {
                            extra.number == Some(stamp.number)
                                && extra.merge_status.as_deref() == Some(stamp.merge_status)
                        })
                    }
                });
                if !confirmed {
                    refusals.push((
                        stamp.node.clone(),
                        format!("{kind} refused: returned node lacks the stamp"),
                    ));
                }
            }
            Ok(_) => refusals.push((
                stamp.node.clone(),
                if stamp.primary {
                    "primary stamp refused: no matching unrecorded primary".to_string()
                } else {
                    "stamp refused: no matching unsettled entry".to_string()
                },
            )),
            Err(err) => refusals.push((stamp.node.clone(), format!("{kind} refused: {}", err.0))),
        }
    }
    (refusals, unchanged)
}

/// The dry-run settle plan with its stamp plan: reads the store, plans
/// stamps, applies them in memory, and returns the stale rows the stamped
/// graph still yields plus the stamps behind them. Writes nothing.
pub(crate) fn plan_settle(
    home: &crate::paths::AgentsHome,
    read: &mut dyn FnMut(&str, &str) -> Option<PrState>,
) -> (Vec<crate::gc_sweep::StaleDoRow>, Vec<PrStamp>) {
    let store = crate::backlog::api::Store::new(&crate::gc_sweep::graph_path(home));
    match crate::graph_store::read_rows_where(
        &store.graph,
        &crate::backlog::RowQuery {
            fields: Some(
                [
                    "id",
                    "status",
                    "cwd",
                    "sessions",
                    "pr_number",
                    "pr_url",
                    "merge_status",
                    "additional_prs",
                    "completed_at",
                    "superseded_by",
                    "deferred_at",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .map_err(|error| crate::backlog::api::ApiError(error.to_string()))
    {
        Ok(mut entries) => {
            let stamps = plan_stamps(&entries, read);
            apply_stamps(&mut entries, &stamps);
            (crate::gc_sweep::stale_open_do_rows(&entries), stamps)
        }
        Err(_) => (Vec::new(), Vec::new()),
    }
}

#[cfg(test)]
#[path = "additional_prs_tests.rs"]
mod tests;
