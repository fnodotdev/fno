//! When each job last finished a pass, and how long an open pass has run. The
//! journal cannot say either: a pass that finds nothing to do writes no row.

use super::{gaps, rows, PassCost};
use crate::tick_ledger::{ArmStatus, ProducerEvidence, SCHED_DAEMON};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The cause of a row whose job finished no pass inside its gap.
pub(crate) const PASS_LATE: &str = "pass_late";
/// The cause of a row whose pass started and does not finish.
pub(crate) const PASS_HUNG: &str = "pass_hung";

/// The shortest time past its gap that makes a job late: the run itself and the
/// daemon's tick come on top of the gap.
const GRACE_S: u64 = 60;
/// A pass open for longer than this hangs, unless its own limit is longer.
const HUNG_AFTER_S: u64 = 600;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct JobPass {
    pub job: String,
    pub interval_s: u64,
    /// How long the job waits now: its interval, or longer when it is slowed.
    pub gap_s: u64,
    /// Seconds since the last pass finished. None before the first one.
    pub finished_s: Option<u64>,
    /// Seconds since the open pass started. None when no pass runs.
    pub running_s: Option<u64>,
}

fn open_passes() -> &'static Mutex<BTreeMap<&'static str, (Duration, Instant)>> {
    static OPEN: OnceLock<Mutex<BTreeMap<&'static str, (Duration, Instant)>>> = OnceLock::new();
    OPEN.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub(super) fn started(pass: &PassCost) {
    open_passes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(pass.name, (pass.interval, Instant::now()));
}

pub(super) fn finished(name: &str) {
    open_passes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(name);
}

/// Every job that started a pass since the daemon came up.
pub(crate) fn passes() -> Vec<JobPass> {
    let open = open_passes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let gaps: BTreeMap<_, _> = gaps()
        .into_iter()
        .map(|(name, _, gap)| (name, gap))
        .collect();
    let mut jobs: BTreeMap<_, (Duration, Option<u64>)> = open
        .iter()
        .map(|(name, (interval, _))| (*name, (*interval, None)))
        .collect();
    for row in rows() {
        let finished = Some(row.last_pass.elapsed().as_secs());
        jobs.insert(row.name, (row.interval, finished));
    }
    // This one runs only while the daemon is idle, so its silence says nothing.
    jobs.remove("idle_probe");
    jobs.into_iter()
        .map(|(name, (interval, finished_s))| JobPass {
            job: name.to_string(),
            interval_s: interval.as_secs(),
            gap_s: gaps.get(name).unwrap_or(&interval).as_secs(),
            finished_s,
            running_s: open.get(name).map(|(_, at)| at.elapsed().as_secs()),
        })
        .collect()
}

impl JobPass {
    /// Why this job reads STALE, or None when it is on time.
    fn fault(&self) -> Option<&'static str> {
        let limit = match self.job.as_str() {
            "merge_close" => crate::merge_close::MERGE_CLOSE_INTERVAL_S,
            _ => HUNG_AFTER_S,
        };
        match (self.running_s, self.finished_s) {
            (Some(running), _) => (running > limit).then_some(PASS_HUNG),
            (None, Some(finished)) => {
                (finished > self.gap_s + self.interval_s.max(GRACE_S)).then_some(PASS_LATE)
            }
            (None, None) => None,
        }
    }

    /// The name the job's rows carry in the journal.
    fn arm(&self) -> &str {
        match self.job.as_str() {
            "retirement_sweep" => "retire",
            "roster_sweep" => "roster",
            "worktree_sweep" => "reap",
            "attention_arm" => "attention",
            "evals_arm" => "evals",
            "provider_cap_commands" => "provider_cap",
            "board_render_arm" => "board_render",
            "rundown" => "team_ledger",
            job => job,
        }
    }
}

/// Give each row the age of its job's last pass. The row keeps the words of its
/// newest journal row, but not a hold: the pass is the newer fact. A job whose
/// rows carry another name keeps one row, under that name. A job with no row gets
/// one only when it is late or hangs.
pub(crate) fn overlay(rows: &mut Vec<ArmStatus>, passes: &[JobPass]) {
    for pass in passes {
        let fault = pass.fault();
        let arm = pass.arm();
        // Only the daemon's own rows are the daemon's to judge.
        let ours = |row: &ArmStatus, name: &str| {
            row.arm == name && matches!(row.scheduler.as_deref(), None | Some(SCHED_DAEMON))
        };
        if arm != pass.job {
            rows.retain(|row| !ours(row, &pass.job));
        }
        if fault.is_some() && !rows.iter().any(|row| ours(row, arm)) {
            rows.push(ArmStatus::unobserved(
                arm,
                Some(SCHED_DAEMON),
                pass.interval_s,
            ));
        }
        let Some(row) = rows.iter_mut().find(|row| ours(row, arm)) else {
            continue;
        };
        row.producer_evidence = ProducerEvidence::Observed;
        row.age_s = pass.finished_s.or(pass.running_s);
        row.stale = fault.is_some();
        row.cause = fault.map(str::to_string);
        if matches!(row.skip_reason.as_deref(), Some("cpu_budget" | "never")) {
            row.skip_reason = None;
        }
        if let (Some(PASS_HUNG), Some(running)) = (fault, pass.running_s) {
            row.detail = Some(format!("running since {running}s"));
        } else if pass.gap_s > pass.interval_s {
            let slowed = format!("slowed {}s->{}s", pass.interval_s, pass.gap_s);
            row.detail = Some(match row.detail.take() {
                Some(detail) => format!("{detail} {slowed}"),
                None => slowed,
            });
        }
    }
}

#[cfg(test)]
#[path = "served_tests.rs"]
mod tests;
