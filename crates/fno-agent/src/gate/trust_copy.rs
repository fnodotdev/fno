//! `fno-agent state trust-copy`: the one copy of rows that predate the trust
//! store. Every worker could write `db/`, so a row is copied only when a
//! second record agrees with it, and a lead reads the printed list before any
//! gate reads the store. A copy also carries a forgery that both records hold.
//! It runs once: a copy on every update would trust whatever `db/` gained
//! since. `--again` repeats it for a lead who reads the list again.

use crate::backlog::backlog_ready::node_is_open;
use crate::trust_store::{is_user, Grant, TrustError, TrustStore};
use serde_json::Value;
use std::collections::HashMap;

#[derive(serde::Deserialize)]
struct NodeRow {
    id: String,
    #[serde(default)]
    pr_url: Option<String>,
    #[serde(default)]
    merge_status: Option<String>,
    #[serde(default)]
    sessions: Vec<SessionRow>,
}

#[derive(serde::Deserialize)]
struct SessionRow {
    #[serde(default)]
    harness: String,
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    merge_grant: Option<Grant>,
}

#[derive(serde::Deserialize)]
struct RulingRow {
    ts: String,
    data: RulingData,
}

#[derive(serde::Deserialize, PartialEq)]
struct RulingData {
    decision_id: String,
    subject: String,
    decision: String,
    authority_source: Option<String>,
    #[serde(default)]
    decided_by: Option<String>,
}

#[derive(Default)]
struct Picked {
    links: Vec<(String, String)>,
    grants: Vec<(String, SessionRow)>,
    left_out: Vec<String>,
}

/// The links and grants of every node whose PR has not merged. `launched_for`
/// answers the node a session was launched for, from the agents home.
fn pick(entries: &[Value], launched_for: &dyn Fn(&str) -> Option<String>) -> Picked {
    let mut picked = Picked::default();
    for entry in entries.iter().filter(|entry| node_is_open(entry)) {
        let node: NodeRow = match serde_json::from_value(entry.clone()) {
            Ok(node) => node,
            Err(error) => {
                picked.left_out.push(format!("a node row: {error}"));
                continue;
            }
        };
        let Some(url) = node.pr_url.filter(|url| !url.is_empty()) else {
            continue;
        };
        if node.merge_status.as_deref() == Some("merged") {
            continue;
        }
        for session in node.sessions {
            let Some(grant) = &session.merge_grant else {
                continue;
            };
            if launched_for(&session.session_id).as_deref() == Some(node.id.as_str()) {
                picked.grants.push((node.id.clone(), session));
            } else {
                picked.left_out.push(format!(
                    "grant {} approved={} by {} at {}: no launch record for session {}",
                    node.id,
                    grant.approved,
                    grant.recorded_by,
                    grant.recorded_at,
                    session.session_id
                ));
            }
        }
        picked.links.push((node.id, url));
    }
    picked
}

/// Whether a merge gate reads rulings at this subject.
fn opens_a_gate(subject: &str) -> bool {
    crate::decision_index::is_pr_door_subject(subject)
        || subject.starts_with(crate::law_match::WAIVER_SUBJECT_PREFIX)
}

/// The user's PR rulings that the journal and graph.db hold with the same
/// words, plus a line for each one left out.
fn pick_rulings(journal: &str, stored: &[Value]) -> (Vec<Value>, Vec<String>) {
    let stored: HashMap<String, RulingData> = stored
        .iter()
        .filter_map(|row| serde_json::from_value::<RulingData>(row.clone()).ok())
        .map(|row| (row.decision_id.clone(), row))
        .collect();
    let (mut kept, mut left_out) = (Vec::new(), Vec::new());
    for line in journal.lines() {
        let Ok(envelope) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Ok(row) = serde_json::from_value::<RulingRow>(envelope.clone()) else {
            continue;
        };
        if !is_user(row.data.authority_source.as_deref()) || !opens_a_gate(&row.data.subject) {
            continue;
        }
        if stored.get(&row.data.decision_id) == Some(&row.data) {
            kept.push(envelope);
        } else {
            left_out.push(format!(
                "ruling {} on {} at {}: graph.db does not hold the same words",
                row.data.decision_id, row.data.subject, row.ts
            ));
        }
    }
    (kept, left_out)
}

fn copy(again: bool) -> Result<(), TrustError> {
    let store = TrustStore::open()?;
    if let Some(at) = store.copied_at()? {
        if !again {
            println!("trust-copy: already ran at {at}; --again repeats it");
            return Ok(());
        }
    }
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let graph = crate::graph_get::default_graph_path();
    if !crate::backlog::database_path(&graph).exists() {
        println!("trust-copy: no backlog here, so nothing to copy");
        return store.mark_copied(&now);
    }
    let entries = crate::graph_store::read_rows_strict(&graph)
        .map_err(|e| TrustError::Store(e.to_string()))?;
    let home = crate::paths::AgentsHome::from_env();
    let picked = pick(&entries, &|session| {
        crate::launch_record::claimed_edge(home.root(), session)?
            .launch
            .node
    });
    let stored =
        crate::backlog::api::decisions(&crate::backlog::api::Store::new(&graph), None, None)
            .map_err(|e| TrustError::Store(e.0))?;
    let journal = crate::event_store::journal_text_checked(
        &crate::decision_index::default_state_path("decisions.jsonl"),
        &crate::event_store::EventQuery::of_types(&["operator_decision"]),
    )
    .map_err(|e| TrustError::Store(e.to_string()))?;
    let (rulings, rulings_left_out) = pick_rulings(&journal, &stored);
    for (node, session) in &picked.grants {
        let Some(grant) = &session.merge_grant else {
            continue;
        };
        store.grant(node, &session.harness, &session.session_id, grant)?;
        println!(
            "grant {node} approved={} by {} at {}",
            grant.approved, grant.recorded_by, grant.recorded_at
        );
    }
    for (node, url) in &picked.links {
        store.pr_link(node, url, &now, None, None)?;
        println!("link {node} {url}: no second record, check it by hand");
    }
    for envelope in &rulings {
        store.ruling(envelope)?;
        if let Ok(row) = serde_json::from_value::<RulingRow>(envelope.clone()) {
            println!(
                "ruling {} on {} by {} at {}: {}",
                row.data.decision_id,
                row.data.subject,
                row.data.decided_by.unwrap_or_default(),
                row.ts,
                row.data.decision
            );
        }
    }
    let left_out: Vec<_> = picked
        .left_out
        .into_iter()
        .chain(rulings_left_out)
        .collect();
    for line in &left_out {
        println!("left out: {line}");
    }
    println!(
        "copied {} grants, {} links and {} rulings; left out {}",
        picked.grants.len(),
        picked.links.len(),
        rulings.len(),
        left_out.len()
    );
    store.mark_copied(&now)
}

pub fn run(args: &[String]) -> i32 {
    let again = match args {
        [] => false,
        [flag] if flag == "--again" => true,
        _ => {
            eprintln!("usage: fno-agent state trust-copy [--again]");
            return 2;
        }
    };
    match copy(again) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("trust-copy: {error}");
            1
        }
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)] // asserts read JSON rows by key
#[path = "trust_copy_tests.rs"]
mod tests;
