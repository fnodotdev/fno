//! The frontier-review gate: a PR built on a lane below the configured band is
//! owed one review stamped with a frontier model before it merges. One
//! predicate answers "is this model frontier" from `[[routing.models]].band`
//! and `review.frontier.min_band`; the verdict joins the PR's build lane, the
//! attestation chain and the seat's liveness. A dead seat or a spent wait
//! lapses the verdict, so the hold is always bounded.

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::authorized_merge::ProbeOutcome;
use crate::route_slot::band_rank;

const DEFAULT_MIN_BAND: &str = "high";
const DEFAULT_SEAT: &str = "review-seat";
const DEFAULT_MAX_WAIT_MINUTES: u64 = 120;
const SEAT_STALE_SECS: u64 = 30 * 60;
const DEFAULT_CARRY_LINES: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    Advisory,
    Hold,
}

fn setting(cwd: &Path, key: &str) -> Option<toml::Value> {
    crate::agents_config::config_value_deep(cwd, &["review", "frontier", key])
}

/// `review.frontier.mode`: `off`, `advisory` (the default) or `hold`.
pub(crate) fn mode(cwd: &Path) -> Mode {
    match setting(cwd, "mode").as_ref().and_then(toml::Value::as_str) {
        Some("off") => Mode::Off,
        Some("hold") => Mode::Hold,
        _ => Mode::Advisory,
    }
}

/// `review.frontier.min_band`; a value outside the band vocabulary reads as
/// the default.
pub(crate) fn min_band(cwd: &Path) -> String {
    setting(cwd, "min_band")
        .as_ref()
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|band| band_rank(band) >= 0)
        .unwrap_or(DEFAULT_MIN_BAND)
        .to_string()
}

pub(crate) fn band_is_frontier(cwd: &Path, band: &str) -> bool {
    band_rank(band) >= 0 && band_rank(band) >= band_rank(&min_band(cwd))
}

/// Is this model at or above the configured band? A model no routing row and
/// no built-in tier names is not frontier.
pub(crate) fn is_frontier(cwd: &Path, model: &str) -> bool {
    let rows = crate::route_gather::declared_rows(cwd);
    let (tiers, reach) = crate::route_gather::load_model_tiers();
    crate::spawn_floor::model_band(&rows, &tiers, &reach, model)
        .is_some_and(|band| band_is_frontier(cwd, &band))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AuthorLane {
    Frontier,
    Cheap(Vec<String>),
    Unknown,
}

#[derive(Deserialize, Default)]
struct NodeSessions {
    #[serde(default)]
    sessions: Vec<Value>,
}

#[derive(Deserialize, Default)]
struct SessionPhase {
    phase: Option<String>,
}

#[derive(Deserialize, Default)]
struct AttestationRow {
    #[serde(default)]
    data: AttestationData,
}

#[derive(Deserialize, Default)]
struct AttestationData {
    model: Option<String>,
    verdict: Option<String>,
    head_sha: Option<String>,
}

#[derive(Deserialize, Default)]
struct SeatActivity {
    last_activity_age_s: Option<f64>,
}

/// The build lane of a PR, read from its node rows' `execute` sessions. No
/// observed build session is `Unknown`, which is owed (fail closed).
pub(crate) fn author_lane(rows: &[Value], frontier: &dyn Fn(&str) -> bool) -> AuthorLane {
    let mut models: Vec<String> = rows
        .iter()
        .flat_map(|row| {
            serde_json::from_value::<NodeSessions>(row.clone())
                .unwrap_or_default()
                .sessions
        })
        .filter(|session| {
            serde_json::from_value::<SessionPhase>(session.clone())
                .unwrap_or_default()
                .phase
                .as_deref()
                == Some("execute")
        })
        .filter_map(|session| {
            crate::backlog::scorecard::observed_model(&session).map(str::to_string)
        })
        .collect();
    models.sort();
    models.dedup();
    if models.is_empty() {
        return AuthorLane::Unknown;
    }
    let cheap: Vec<String> = models.into_iter().filter(|m| !frontier(m)).collect();
    if cheap.is_empty() {
        AuthorLane::Frontier
    } else {
        AuthorLane::Cheap(cheap)
    }
}

impl AuthorLane {
    pub(crate) fn label(&self) -> String {
        match self {
            AuthorLane::Frontier => "frontier".to_string(),
            AuthorLane::Cheap(models) => models.join(", "),
            AuthorLane::Unknown => "unrecorded lane".to_string(),
        }
    }
}

/// Does the in-scope attestation chain carry a review stamped with a
/// frontier model whose head still counts (fresh, or carried inside the
/// interdiff budget)? Every verdict counts, pass or fail; a row with no
/// `model` never does.
pub(crate) fn frontier_attested(
    chain: &[Value],
    frontier: &dyn Fn(&str) -> bool,
    counts: &dyn Fn(&str) -> bool,
) -> bool {
    chain.iter().any(|row| {
        let data = serde_json::from_value::<AttestationRow>(row.clone())
            .unwrap_or_default()
            .data;
        data.model
            .as_deref()
            .is_some_and(|m| !m.is_empty() && frontier(m))
            && matches!(data.verdict.as_deref(), Some("pass" | "fail"))
            && data.head_sha.as_deref().is_some_and(counts)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrontierVerdict {
    pub owed: bool,
    pub lane: AuthorLane,
    pub reason: String,
    pub lapsed: Option<String>,
}

impl FrontierVerdict {
    fn clear(lane: AuthorLane) -> Self {
        Self {
            owed: false,
            lane,
            reason: String::new(),
            lapsed: None,
        }
    }
}

impl FrontierVerdict {
    /// The probe answer the merge door folds: owed and live is `Refused`,
    /// owed and lapsed is `Inconclusive`, not owed is `Clear`.
    pub(crate) fn outcome(&self, pr: u64) -> ProbeOutcome {
        if !self.owed {
            return ProbeOutcome::Clear;
        }
        let lane = self.lane.label();
        match &self.lapsed {
            None => ProbeOutcome::Refused(format!(
                "PR {pr} built on {lane} owes a frontier review: {}",
                self.reason
            )),
            Some(why) => ProbeOutcome::Inconclusive(format!(
                "PR {pr} built on {lane} owes a frontier review and it lapsed ({why}): {}",
                self.reason
            )),
        }
    }
}

/// The facts the lapse reads. `seat_idle_s` is `None` when the seat row
/// carries no activity age, which reads as live-by-row.
pub(crate) struct LapseFacts {
    pub seat_live: bool,
    pub seat_idle_s: Option<u64>,
    pub head_age_minutes: Option<u64>,
    pub max_wait_minutes: u64,
}

pub(crate) fn lapse(facts: &LapseFacts, seat: &str) -> Option<String> {
    if !facts.seat_live {
        return Some("review seat down".to_string());
    }
    if facts.seat_idle_s.is_some_and(|idle| idle > SEAT_STALE_SECS) {
        return Some(format!(
            "review seat {seat} idle over {} minutes",
            SEAT_STALE_SECS / 60
        ));
    }
    match facts.head_age_minutes {
        Some(age) if age > facts.max_wait_minutes => Some(format!(
            "frontier review not attested within the {}-minute bound",
            facts.max_wait_minutes
        )),
        _ => None,
    }
}

/// The pure verdict over already-read facts.
pub(crate) fn decide(
    lane: AuthorLane,
    attested: bool,
    lapse_facts: &LapseFacts,
    seat: &str,
    min_band: &str,
) -> FrontierVerdict {
    if lane == AuthorLane::Frontier || attested {
        return FrontierVerdict::clear(lane);
    }
    FrontierVerdict {
        owed: true,
        reason: format!("no review stamped with a {min_band}-band model at this head"),
        lapsed: lapse(lapse_facts, seat),
        lane,
    }
}

pub(crate) fn seat_name(cwd: &Path) -> String {
    setting(cwd, "seat")
        .as_ref()
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(DEFAULT_SEAT)
        .to_string()
}

/// The registry row named `seat`, unfinished, and its served idle seconds.
fn seat_row(seat: &str) -> (bool, Option<u64>) {
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return (false, None);
    };
    let Ok(rows) = crate::client_commands::load_registry_entries(&home.registry_json()) else {
        return (false, None);
    };
    let row = rows.iter().find(|row| {
        crate::announce::row_str(row, "name") == Some(seat)
            && !crate::row_verdict::finished_json(row)
    });
    let idle = row
        .and_then(|row| serde_json::from_value::<SeatActivity>(row.clone()).ok())
        .and_then(|row| row.last_activity_age_s)
        .map(|age| age.max(0.0) as u64);
    (row.is_some(), idle)
}

/// Minutes since the head commit, from the local object store, else GitHub.
fn head_age_minutes(
    cwd: &Path,
    head: &str,
    now_unix: u64,
    gh: &dyn Fn(&[String]) -> Option<String>,
) -> Option<u64> {
    let local = std::process::Command::new("git")
        .args(["show", "-s", "--format=%ct", head])
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|text| text.trim().parse::<u64>().ok());
    let committed = local.or_else(|| {
        let args = [
            "api".to_string(),
            format!("repos/{{owner}}/{{repo}}/commits/{head}"),
            "--jq".to_string(),
            ".commit.committer.date|fromdateiso8601".to_string(),
        ];
        gh(&args).and_then(|out| out.trim().parse::<u64>().ok())
    })?;
    Some(now_unix.saturating_sub(committed) / 60)
}

/// The merge-door read: graph rows, attestation chain, freshness and seat.
pub(crate) fn verdict(
    cwd: &Path,
    pr: u64,
    head_ref: &str,
    head_sha: &str,
    base_ref: &str,
    gh: &dyn Fn(&[String]) -> Option<String>,
) -> FrontierVerdict {
    let frontier = |model: &str| is_frontier(cwd, model);
    let graph = crate::org_board::scope::graph_json_path(cwd);
    let rows = crate::graph_store::read_pr_rows(&graph, i64::try_from(pr).ok()).unwrap_or_default();
    let lane = author_lane(&rows, &frontier);
    if lane == AuthorLane::Frontier {
        return FrontierVerdict::clear(lane);
    }
    let events =
        crate::loopcheck::event_lines_of(&crate::paths::events_path(cwd), &["review_attestation"])
            .map(|lines| lines.join("\n"))
            .unwrap_or_default();
    let chain = crate::loopcheck::in_scope_chain(&events, head_ref, head_sha);
    let resolver = crate::loopcheck::FreshnessResolver::new(
        "git",
        cwd,
        base_ref,
        head_sha,
        usize::try_from(crate::review_hold::configured_carry_interdiff(cwd))
            .unwrap_or(DEFAULT_CARRY_LINES),
    );
    let counts = |reviewed: &str| resolver.freshness(reviewed).counts();
    let attested = frontier_attested(&chain, &frontier, &counts);
    let seat = seat_name(cwd);
    let (seat_live, seat_idle_s) = seat_row(&seat);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let max_wait_minutes = setting(cwd, "max_wait_minutes")
        .as_ref()
        .and_then(toml::Value::as_integer)
        .and_then(|v| u64::try_from(v).ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_MAX_WAIT_MINUTES);
    let lapse_facts = LapseFacts {
        seat_live,
        seat_idle_s,
        head_age_minutes: head_age_minutes(cwd, head_sha, now, gh),
        max_wait_minutes,
    };
    decide(lane, attested, &lapse_facts, &seat, &min_band(cwd))
}

#[cfg(test)]
#[path = "frontier_review_tests.rs"]
mod tests;
