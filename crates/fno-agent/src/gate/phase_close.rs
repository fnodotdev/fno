//! When a session row's phase ends without its own writer saying so. A ship
//! row ends when its PR merges, at the merge instant, or when the PR closes
//! unmerged, at its close. A think, blueprint or review row ends when its
//! session retires, at the transcript's last event. A do row keeps its own
//! settle in gc_sweep, which gates on additional PRs. No time is invented:
//! a row whose end has no recorded source stays open.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::backlog::api::{self, Store};
use crate::backlog::row_facts::RowFacts;
use crate::paths::AgentsHome;

/// Phases whose row ends with its session: do has its own settle, ship
/// ends with its PR.
const SESSION_BOUND_PHASES: [&str; 3] = ["think", "blueprint", "review"];

/// The merge path's stamp: each (node, merge instant) pair ends that node's
/// open ship rows. Returns (node, reason) for every close that did not land.
pub(crate) fn close_ship_rows_at(
    store: &Store,
    ends: &[(String, String)],
    ended_by: &str,
) -> Vec<(String, String)> {
    if ends.is_empty() {
        return Vec::new();
    }
    let Ok(entries) = crate::graph_store::read_rows_where(
        &store.graph,
        &crate::backlog::RowQuery {
            fields: Some(
                ["id", "sessions", "cwd", "pr_number", "merge_status"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            ),
            with_blockers: true,
            // Only the ended nodes: the merge reaper calls this every pass,
            // and a whole-graph `sessions` read was most of that pass.
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(ends.iter().map(|(node, _)| node.clone()).collect()),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .map_err(|error| crate::backlog::api::ApiError(error.to_string())) else {
        return vec![("*".into(), "graph unreadable".into())];
    };
    let open: HashSet<&str> = entries
        .iter()
        .filter(|entry| open_ship(entry))
        .filter_map(RowFacts::id_of)
        .collect();
    let plan: Vec<(String, String, &str)> = ends
        .iter()
        .filter(|(node, _)| open.contains(node.as_str()))
        .map(|(node, at)| (node.clone(), at.clone(), ended_by))
        .collect();
    end_ship(store, &plan)
}

/// The sweep's ship pass, which is also the backfill: every open ship row on
/// a node whose PR merged ends at the merge commit's time on its repo's
/// origin/main. A PR closed unmerged ends at GitHub's closed_at. A merge
/// not yet on the local origin/main waits for a later pass.
pub(crate) fn settle_ship_rows(home: &AgentsHome) -> Vec<(String, String)> {
    let store = Store::new(&crate::gc_sweep::graph_path(home));
    let Ok(entries) = crate::graph_store::read_rows_where(
        &store.graph,
        &crate::backlog::RowQuery {
            fields: Some(
                ["id", "sessions", "cwd", "pr_number", "merge_status"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .map_err(|error| crate::backlog::api::ApiError(error.to_string())) else {
        return vec![("*".into(), "graph unreadable".into())];
    };
    end_ship(&store, &ship_backfill_plan(&entries))
}

/// (node, ended_at, ended_by) for each open ship row a recorded merge or
/// close can end, looked up in git and GitHub.
pub(crate) fn ship_backfill_plan(entries: &[Value]) -> Vec<(String, String, &'static str)> {
    let mut merges: HashMap<String, Option<HashMap<u64, String>>> = HashMap::new();
    plan_ship_ends(entries, &mut |cwd, pr, merged| {
        if merged {
            merges
                .entry(cwd.to_string())
                .or_insert_with(|| merge_commit_times(cwd))
                .as_ref()?
                .get(&pr)
                .cloned()
        } else {
            gh_closed_at(pr, cwd)
        }
    })
}

/// Close the think, blueprint and review rows of sessions that just retired,
/// each at its transcript's last event, or now when that cannot be read.
pub(crate) fn close_retired_rows<'a>(
    home: &AgentsHome,
    retired: impl Iterator<Item = &'a crate::state::RegistryEntry>,
) -> Vec<(String, String)> {
    let sessions: HashSet<String> = retired
        .filter_map(|entry| entry.harness_session_id.as_deref())
        .map(|sid| sid.trim().to_ascii_lowercase())
        .filter(|sid| !sid.is_empty())
        .collect();
    if sessions.is_empty() {
        return Vec::new();
    }
    close_session_rows(&Store::new(&crate::gc_sweep::graph_path(home)), &sessions)
}

fn close_session_rows(store: &Store, sessions: &HashSet<String>) -> Vec<(String, String)> {
    let Ok(entries) = crate::graph_store::read_rows_where(
        &store.graph,
        &crate::backlog::RowQuery {
            fields: Some(
                ["id", "sessions", "cwd", "pr_number", "merge_status"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .map_err(|error| crate::backlog::api::ApiError(error.to_string())) else {
        return vec![("*".into(), "graph unreadable".into())];
    };
    let mut refused = Vec::new();
    for (node, harness, session_id, phase) in plan_retired_closes(&entries, sessions) {
        let tail = crate::claude_adopt::transcript_stamp(&session_id);
        if let Err(err) = api::session_end(
            store,
            &node,
            &session_id,
            "reap-sweep",
            Some(phase),
            Some(&harness),
            tail.as_deref(),
        ) {
            refused.push((node, format!("{phase} row: {}", err.0)));
        }
    }
    refused
}

fn end_ship(store: &Store, plan: &[(String, String, &str)]) -> Vec<(String, String)> {
    match api::phase_end(store, "ship", plan) {
        Ok(_) => Vec::new(),
        Err(err) => vec![("*".into(), format!("ship rows: {}", err.0))],
    }
}

fn sessions_of(entry: &Value) -> impl Iterator<Item = &Value> {
    entry
        .get("sessions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn open_ship(entry: &Value) -> bool {
    sessions_of(entry).any(|row| {
        row.get("phase").and_then(Value::as_str) == Some("ship")
            && row
                .get("ended_at")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
    })
}

/// (node, ended_at, ended_by) for each node holding an open ship row whose
/// PR is recorded merged or closed, where `end_of(cwd, pr, merged)` finds
/// the recorded instant.
fn plan_ship_ends(
    entries: &[Value],
    end_of: &mut dyn FnMut(&str, u64, bool) -> Option<String>,
) -> Vec<(String, String, &'static str)> {
    let mut plan = Vec::new();
    for entry in entries.iter().filter(|entry| open_ship(entry)) {
        let (Some(id), Some(pr), Some(cwd)) = (
            RowFacts::id_of(entry),
            entry.get("pr_number").and_then(Value::as_u64),
            entry.get("cwd").and_then(Value::as_str),
        ) else {
            continue;
        };
        let merged = match entry.get("merge_status").and_then(Value::as_str) {
            Some("merged") => true,
            Some("closed") => false,
            _ => continue,
        };
        if let Some(at) = end_of(cwd, pr, merged) {
            let by = if merged { "merge-commit" } else { "pr-closed" };
            plan.push((id.to_string(), at, by));
        }
    }
    plan
}

fn plan_retired_closes(
    entries: &[Value],
    sessions: &HashSet<String>,
) -> Vec<(String, String, String, &'static str)> {
    let mut plan = Vec::new();
    for entry in entries {
        let Some(id) = RowFacts::id_of(entry) else {
            continue;
        };
        for row in sessions_of(entry) {
            let Some(phase) = SESSION_BOUND_PHASES
                .into_iter()
                .find(|phase| crate::graph_store::is_open_phase_row(row, phase))
            else {
                continue;
            };
            let field = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
            if sessions.contains(&field("session_id").trim().to_ascii_lowercase()) {
                plan.push((
                    id.to_string(),
                    field("harness").to_string(),
                    field("session_id").to_string(),
                    phase,
                ));
            }
        }
    }
    plan
}

fn merge_commit_times(cwd: &str) -> Option<HashMap<u64, String>> {
    let out = crate::loopcheck::bounded_read(
        "git".as_ref(),
        &["log", "origin/main", "--first-parent", "--format=%cI%x09%s"],
        Path::new(cwd),
        "gc-sweep",
        Duration::from_secs(30),
    )
    .ok()?;
    out.status
        .success()
        .then(|| parse_merge_commits(&String::from_utf8_lossy(&out.stdout)))
}

/// PR number to UTC merge instant, from `%cI<TAB>%s` lines: a `Merge pull
/// request #N from` subject, or a squash subject ending `(#N)`. The log runs
/// newest first, and the newest line wins a repeat.
fn parse_merge_commits(log: &str) -> HashMap<u64, String> {
    let mut out = HashMap::new();
    for line in log.lines() {
        let Some((at, subject)) = line.split_once('\t') else {
            continue;
        };
        let number = subject
            .strip_prefix("Merge pull request #")
            .and_then(|rest| rest.split_once(' '))
            .map(|(n, _)| n)
            .or_else(|| {
                subject
                    .strip_suffix(')')
                    .and_then(|s| s.rsplit_once("(#"))
                    .map(|(_, n)| n)
            });
        let (Some(number), Some(at)) = (number.and_then(|n| n.parse::<u64>().ok()), utc(at)) else {
            continue;
        };
        out.entry(number).or_insert(at);
    }
    out
}

fn gh_closed_at(pr: u64, cwd: &str) -> Option<String> {
    let path = format!("repos/{{owner}}/{{repo}}/pulls/{pr}");
    let out = crate::loopcheck::bounded_read(
        "gh".as_ref(),
        &["api", &path],
        Path::new(cwd),
        "gc-sweep",
        Duration::from_secs(30),
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let pr: Value = serde_json::from_slice(&out.stdout).ok()?;
    if pr.get("merged_at").and_then(Value::as_str).is_some() {
        return None;
    }
    utc(pr.get("closed_at").and_then(Value::as_str)?)
}

pub(crate) fn utc(at: &str) -> Option<String> {
    let parsed = chrono::DateTime::parse_from_rfc3339(at).ok()?;
    Some(
        parsed
            .with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
    )
}

#[cfg(test)]
#[path = "phase_close_tests.rs"]
mod tests;
