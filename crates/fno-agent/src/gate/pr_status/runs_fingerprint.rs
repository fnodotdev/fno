//! The runs fingerprint the settled-plateau serve re-checks: the newest
//! Actions run id at a head and the latest run start, recorded beside a
//! settled green verdict so a same-head re-fire or re-run busts the row.
//! The cache key sees the head sha, the PR state and the hold word, none
//! of which a body-edit re-trigger or a re-run changes, so the row must
//! carry its own run identity and the serve
//! compares it against the live listing (the PR 799 specimen: three
//! `--until settled` waits exited 0 from cache with 0 gh calls while the
//! re-fired guards ran pending).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The Actions runs at a head: the newest run id, plus the latest started
/// clock across the runs when the source carried one. A body edit or a
/// re-trigger mints a newer run id; a re-run of any run keeps its id and
/// restarts its clock. Either breaks a match.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RunsFingerprint {
    pub(crate) run_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) run_started_at: Option<String>,
}

impl RunsFingerprint {
    /// Parse the fingerprint a cache row records. None leaves the row
    /// unvalidated: a legacy row, or a PR whose read carried no run
    /// identity at all, serves as before and self-heals on the next live
    /// read.
    pub(crate) fn from_json(v: &Value) -> Option<Self> {
        serde_json::from_value(v.clone()).ok()
    }

    /// Whether the recorded fingerprint is still the head's newest run. The
    /// clock comparison only fires when both sides carry the started time:
    /// a rollup-derived record has none and the ids decide.
    pub(crate) fn matches(&self, live: &Self) -> bool {
        if self.run_id != live.run_id {
            return false;
        }
        match (&self.run_started_at, &live.run_started_at) {
            (Some(recorded), Some(actual)) => recorded == actual,
            _ => true,
        }
    }
}

/// The fingerprint a PR read records for its head: the newest run in the
/// Actions listing the read already holds (the bare row array the
/// projection stores under `workflowRuns`), else the run ids its check
/// rows link to (`detailsUrl` on a CheckRun; a status context links
/// nowhere). Both sources miss on a PR with no Actions runs, and the row
/// then serves unvalidated like any legacy row.
pub(crate) fn from_projection(listing: &Value, rollup: Option<&Value>) -> Option<RunsFingerprint> {
    from_runs(listing).or_else(|| rollup.and_then(from_rollup))
}

/// The fingerprint of a runs listing: the response body
/// (`{workflow_runs: [...]}`, what the listing read answers) or the bare
/// row array the projection stores. Ids are monotonic, so the max id is
/// the newest run. The clock is the latest start across every run, not
/// the max-id run's own: a re-run of an older run keeps its lower id and
/// restarts only its clock, and that re-run must bust a settled row too.
pub(crate) fn from_runs(v: &Value) -> Option<RunsFingerprint> {
    #[derive(Deserialize)]
    struct Row {
        id: i64,
        #[serde(default)]
        run_started_at: Option<String>,
    }
    #[derive(Deserialize)]
    struct Body {
        #[serde(default)]
        workflow_runs: Vec<Row>,
    }
    let rows: Vec<Row> = match v {
        Value::Array(_) => serde_json::from_value(v.clone()).ok()?,
        _ => {
            serde_json::from_value::<Body>(v.clone())
                .ok()?
                .workflow_runs
        }
    };
    let run_id = rows.iter().map(|row| row.id).max()?;
    // GitHub stamps `run_started_at` as ISO-8601 UTC with a `Z` suffix, so
    // the string order is the time order.
    let run_started_at = rows.into_iter().filter_map(|row| row.run_started_at).max();
    Some(RunsFingerprint {
        run_id,
        run_started_at,
    })
}

/// The fingerprint off the rollup alone: the Actions run ids the check
/// rows link to. The GraphQL route's fallback, because its projection
/// carries no runs listing; the record has no started clock, so the serve
/// compares ids only.
fn from_rollup(rollup: &Value) -> Option<RunsFingerprint> {
    #[derive(Deserialize)]
    struct Row {
        #[serde(rename = "detailsUrl", default)]
        details_url: Option<String>,
    }
    let rows: Vec<Row> = serde_json::from_value(rollup.clone()).ok()?;
    rows.into_iter()
        .filter_map(|row| row.details_url)
        .filter_map(|url| crate::gate::pr_push::run_id(&url))
        .max()
        .map(|run_id| RunsFingerprint {
            run_id: run_id as i64,
            run_started_at: None,
        })
}
