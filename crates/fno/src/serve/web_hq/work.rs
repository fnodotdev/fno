//! Which nodes wait and which are in flight: the board's work rows. One row
//! type carries both lists, so a list row and its detail never disagree.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use super::plan_link_json;
use crate::backlog_model::Inputs;
use crate::client::org_seats::Fleet;
use crate::digest_overlay::ObsidianCfg;
use crate::node_row::{NodeRow, Status};

/// One open node as the board lists it. A field with no fact serializes as
/// null, except the plan links, which the page tests for by presence.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WorkRow {
    pub id: Option<String>,
    pub title: Option<String>,
    /// The short display number, such as `x-15`.
    pub number: Option<String>,
    pub status: Option<String>,
    /// The seat that works the node when the fleet shows one, else the
    /// claim holder's id.
    pub holder: Option<String>,
    /// The full session id of that seat.
    pub session_id: Option<String>,
    /// How many waves the plan declares.
    pub waves: Option<u64>,
    pub current_wave: Option<u64>,
    pub priority: Option<String>,
    pub project: Option<String>,
    pub details: Option<String>,
    /// The parent's title, else its id.
    pub epic: Option<String>,
    pub pr: Option<u64>,
    pub pr_url: Option<String>,
    pub pr_state: Option<String>,
    /// The blockers that are not done.
    pub blocked_by: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_file: Option<String>,
}

impl WorkRow {
    /// The plan's open target: the vault link, else the file link.
    pub fn plan_link(&self) -> Option<&str> {
        self.plan_uri.as_deref().or(self.plan_file.as_deref())
    }
}

fn filled(v: &Option<String>) -> Option<String> {
    v.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The two work lists of one backlog read.
pub(crate) struct Lists {
    /// The ready, unclaimed rows: what the board could dispatch next.
    pub(crate) next: Vec<WorkRow>,
    /// The rows whose node binds a plan and is still open. A ready row stays
    /// here, because the web page draws it nowhere else.
    pub(crate) plans: Vec<WorkRow>,
}

/// Both lists in the keeper's selection order.
pub(crate) fn lists(backlog: &Inputs, fleet: Option<&Fleet>, obsidian: &ObsidianCfg) -> Lists {
    let by_id: HashMap<&str, &NodeRow> = backlog
        .rows
        .iter()
        .filter_map(|row| Some((row.id()?, row)))
        .collect();
    let build = |keep: &dyn Fn(&NodeRow) -> bool| -> Vec<WorkRow> {
        keeper_ordered(backlog, keep)
            .into_iter()
            .map(|row| work_row(row, backlog, &by_id, fleet, obsidian))
            .collect()
    };
    Lists {
        next: build(&|row| {
            row.status.as_ref() == Some(&Status::Ready)
                && row.id().is_some_and(|id| !backlog.underway.contains(id))
        }),
        plans: build(&|row| {
            filled(&row.plan_path).is_some()
                && !matches!(
                    row.status,
                    Some(Status::Done | Status::Superseded | Status::Deferred)
                )
        }),
    }
}

/// The plan rows that are not in `next`, so a node shows once. A claimed
/// ready node is not in Next and stays here.
pub(crate) fn planning<'a>(plans: &'a [WorkRow], next: &[WorkRow]) -> Vec<&'a WorkRow> {
    let next: HashSet<&str> = next.iter().filter_map(|r| r.id.as_deref()).collect();
    plans
        .iter()
        .filter(|r| r.id.as_deref().is_none_or(|id| !next.contains(id)))
        .collect()
}

/// The rows `keep` admits, in the keeper's selection order. A stable sort
/// keeps the gather order for ids the keeper did not name.
fn keeper_ordered<'a>(backlog: &'a Inputs, keep: &dyn Fn(&NodeRow) -> bool) -> Vec<&'a NodeRow> {
    let rank: HashMap<&str, usize> = backlog
        .order
        .iter()
        .enumerate()
        .map(|(at, id)| (id.as_str(), at))
        .collect();
    let mut rows: Vec<&NodeRow> = backlog.rows.iter().filter(|row| keep(row)).collect();
    rows.sort_by_key(|row| {
        row.id()
            .and_then(|id| rank.get(id).copied())
            .unwrap_or(usize::MAX)
    });
    rows
}

fn work_row(
    row: &NodeRow,
    backlog: &Inputs,
    by_id: &HashMap<&str, &NodeRow>,
    fleet: Option<&Fleet>,
    obsidian: &ObsidianCfg,
) -> WorkRow {
    let id = row.id().unwrap_or_default();
    let seat = fleet.and_then(|f| {
        f.seats()
            .find(|s| s.work.as_ref().is_some_and(|w| w.id == id))
    });
    let holder = seat.map(|s| s.name.clone()).or_else(|| {
        let claim = backlog.live_claims.get(id)?;
        Some(claim.rsplit(':').next().unwrap_or(claim).to_string())
    });
    let mut out = WorkRow {
        id: filled(&row.id),
        title: filled(&row.title),
        number: filled(&row.number_label),
        status: row.status.as_ref().map(|s| s.as_str().to_string()),
        holder,
        session_id: seat.and_then(|s| s.session_id.clone()),
        waves: row.waves_declared,
        current_wave: row.current_wave,
        priority: backlog
            .effective_priority
            .get(id)
            .cloned()
            .filter(|p| !p.is_empty())
            .or_else(|| filled(&row.priority)),
        project: row.project().map(str::to_string),
        details: filled(&row.details),
        epic: row.parent().map(|parent| {
            by_id
                .get(parent)
                .and_then(|p| filled(&p.title))
                .unwrap_or_else(|| parent.to_string())
        }),
        pr: row.pr_number,
        pr_url: filled(&row.pr_url),
        pr_state: filled(&row.merge_status),
        blocked_by: row
            .blocked_by()
            .filter(|b| {
                by_id
                    .get(b)
                    .is_none_or(|n| n.status.as_ref() != Some(&Status::Done))
            })
            .map(str::to_string)
            .collect(),
        ..WorkRow::default()
    };
    match plan_link_json(row.plan_path.as_deref(), obsidian) {
        Some(("plan_uri", link)) => out.plan_uri = Some(link),
        Some((_, link)) => out.plan_file = Some(link),
        None => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plans_fold_bound_live_rows_with_holder_waves_link_and_detail() {
        let rows = vec![
            json!({"id": "x-2", "_number": "x-12", "status": "ready", "title": "second",
                "plan_path": "/v/p2.md"}),
            json!({"id": "x-1", "status": "in_progress", "title": "first", "parent": "x-9",
                "plan_path": "/v/p1.md", "waves_declared": 3, "current_wave": 2,
                "blocked_by": ["x-3", "x-2"], "details": " why it matters ",
                "pr_number": 7, "merge_status": "open"}),
            json!({"id": "x-3", "status": "done", "plan_path": "/v/p3.md"}),
            json!({"id": "x-4", "status": "superseded", "plan_path": "/v/p4.md"}),
            json!({"id": "x-5", "status": "ready", "title": "no plan"}),
            json!({"id": "x-6", "status": "deferred", "plan_path": "/v/p6.md"}),
            json!({"id": "x-9", "status": "in_progress", "title": "Checkout"}),
        ];
        let backlog = Inputs {
            rows: crate::node_row::rows_from_values(rows),
            order: vec!["x-1".into(), "x-2".into()],
            live_claims: [("x-1".to_string(), "target-session:abcd".to_string())]
                .into_iter()
                .collect(),
            ..Inputs::default()
        };
        let plans = json!(lists(&backlog, None, &ObsidianCfg::default()).plans);
        // Every key the web page reads keeps its name, and a missing fact
        // stays a null.
        assert_eq!(
            plans,
            json!([
                {"id": "x-1", "number": null, "title": "first", "status": "in_progress",
                    "holder": "abcd", "session_id": null, "waves": 3, "current_wave": 2,
                    "priority": null, "project": null, "details": "why it matters",
                    "epic": "Checkout", "pr": 7, "pr_url": null, "pr_state": "open",
                    "blocked_by": ["x-2"], "plan_file": "file:///v/p1.md"},
                {"id": "x-2", "number": "x-12", "title": "second", "status": "ready",
                    "holder": null, "session_id": null, "waves": null, "current_wave": null,
                    "priority": null, "project": null, "details": null,
                    "epic": null, "pr": null, "pr_url": null, "pr_state": null,
                    "blocked_by": [], "plan_file": "file:///v/p2.md"},
            ])
        );
    }
}
