//! One tick row per control-plane arm run, and the readout built from them.
//!
//! Every scheduled arm of the control plane (lead wake, watchdog, pr-watch
//! merge dispatch, active backlog, auto-continue, the stop-hook shim) appends
//! one `control_plane_tick` row to the journal it already uses, saying what it
//! did or why it did nothing. The reader folds every journal into one row per
//! arm: last tick, last action, last skip reason, and a stale verdict when the
//! last tick is older than twice the arm's interval. The fold reads each
//! journal's committed store rows plus its live bytes
//! (`event_store::journal_text`): writers commit to the store only, so a fold
//! over the raw file stops at the store cutover. An arm whose journals
//! hold no tick row at all reads UNOBSERVED, never STALE: the absence of a
//! producer receipt cannot say whether a producer exists, and only an
//! observed receipt is a measurement.
//!
//! The row shape is owned here and declared in `src/runtime/event_store/schema.yaml`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::loop_runtime::Journal;
use crate::paths::AgentsHome;
use crate::runtime::arm_pass::served::{PASS_HUNG, PASS_LATE};

/// The journal event type every arm writes once per run.
pub const EVENT_TYPE: &str = "control_plane_tick";

/// The launchd scheduler label the pr-watch-hosted arms write in their tick
/// rows; the same string `pr_watch/tick.rs` emits.
pub const SCHED_LAUNCHD: &str = "launchd:sh.fno.pr-watcher";
/// The daemon scheduler label the in-daemon arms write.
pub const SCHED_DAEMON: &str = "daemon";

/// One known arm and the default interval its staleness is judged against.
/// The row's own `interval_s` field overrides the default, so an operator who
/// tunes an arm's config keeps the verdict honest without touching this table.
/// `0` marks an event-driven arm (the stop-hook shim): it ticks only when a
/// session stops, so staleness does not apply and it never reads red from
/// quiet.
pub struct ArmSpec {
    pub arm: &'static str,
    pub default_interval_s: u64,
    /// Who schedules this arm, so a never-ticked row names its scheduler and
    /// `explain` can blame the tier that owns the silence.
    pub scheduler: &'static str,
    /// The arm whose work this arm consumes. When the upstream arm is red,
    /// this arm's silence is the upstream's fault, and the row names it.
    pub upstream: Option<&'static str>,
    /// The config key that arms this loop. `None` means always armed.
    pub arm_key: Option<&'static str>,
    /// The command that reads this loop's own detail, printed beside the row.
    pub reader: Option<&'static str>,
}

/// The resolved value of one arm key, as the row prints it. An unknown key
/// answers `unreadable`, never a silent blank - the same rule
/// `cause: Some("unexplained")` follows.
fn arm_key_value(cwd: &Path, key: &str) -> String {
    let answered = match key {
        "auto_heal.enabled" => crate::agents_config::auto_heal_enabled(cwd),
        "active_backlog.enabled" => crate::agents_config::active_backlog_enabled(cwd),
        "slot_cutover.enabled" => crate::agents_config::slot_cutover_enabled(cwd),
        "telemetry.otlp.enabled" => crate::agents_config::otlp_export_enabled(cwd),
        "telemetry.eval_events.enabled" => crate::eval_events::enabled(cwd),
        "telemetry.usage_events.enabled" => crate::usage_events::enabled(cwd),
        "telemetry.usage_report.enabled" => crate::usage_report::config_enabled(cwd),
        "questions.judge.enabled" => crate::question_judge::enabled(cwd),
        _ => return "unreadable".to_string(),
    };
    if answered { "true" } else { "false" }.to_string()
}

/// Whether a row's arm key resolves false: the loop is off by config, its
/// silence is expected, and it never reads as attention-worthy.
pub fn row_is_unarmed(row: &ArmStatus) -> bool {
    row.arm_key.is_some() && row.arm_value.as_deref() == Some("false")
}

/// The upstream arm named in [`KNOWN_ARMS`], if any.
pub fn upstream_of(arm: &str) -> Option<&'static str> {
    KNOWN_ARMS
        .iter()
        .find(|s| s.arm == arm)
        .and_then(|s| s.upstream)
}

/// The fleet-tail arms run one real run every [`FLEET_TAIL_CADENCE`]
/// interval buckets (cli.py `_run_phase(..., cadence=3, slot=k)`): a healthy
/// rotation spans three intervals, with an `off_cadence` rest row in the
/// buckets between. The stale bound rides the rotation, not one bucket, so
/// a healthy rest tick never reads STALE.
const FLEET_TAIL_CADENCE: u64 = 3;

/// The interval multiplier a row's staleness is judged against: 3 for the
/// fleet-tail arms (`stranded`, `recovery`, `watchdog`), 1 for every other
/// arm. One table, every reader: `arm_watch::overdue_arms`, the lead
/// check-in and the status readout all fold rows through [`arm_status`].
fn cadence_of(arm: &str) -> u64 {
    match arm {
        "stranded" | "recovery" | "watchdog" => FLEET_TAIL_CADENCE,
        _ => 1,
    }
}

/// Whether an arm belongs to the fleet tail: the arms that run one tick in
/// three and touch no PR.
pub fn is_fleet_tail(arm: &str) -> bool {
    cadence_of(arm) > 1
}

/// Every arm the readout shows, whether or not it has ever ticked.
pub const KNOWN_ARMS: &[ArmSpec] = &[
    ArmSpec {
        arm: "worker_wake",
        default_interval_s: 60,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "lead_wake",
        default_interval_s: 300,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "notice_route",
        default_interval_s: 300,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "watchdog",
        default_interval_s: 600,
        scheduler: SCHED_LAUNCHD,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "pr_watch_merge",
        default_interval_s: 600,
        scheduler: SCHED_LAUNCHD,
        upstream: None,
        arm_key: None,
        reader: Some("fno do pr watch status"),
    },
    ArmSpec {
        arm: "pr_watch_sweep",
        default_interval_s: 600,
        scheduler: SCHED_LAUNCHD,
        upstream: None,
        arm_key: None,
        reader: Some("fno do pr watch status"),
    },
    ArmSpec {
        arm: "active_backlog",
        default_interval_s: 300,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: Some("active_backlog.enabled"),
        reader: Some("fno backlog active"),
    },
    ArmSpec {
        arm: "auto_continue",
        default_interval_s: 1800,
        scheduler: "session",
        upstream: Some("pr_watch_merge"),
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "notify_watch",
        default_interval_s: 300,
        scheduler: SCHED_LAUNCHD,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "stop_hook",
        default_interval_s: 0,
        scheduler: "hook:target-stop-hook",
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "reap",
        default_interval_s: 60,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "orphan_reap",
        default_interval_s: 300,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "retire",
        default_interval_s: 300,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "roster",
        default_interval_s: 300,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "machine_watch",
        default_interval_s: 300,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "claude_restart_watch",
        default_interval_s: 120,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "codex_restart_watch",
        default_interval_s: 30,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "arm_watch",
        default_interval_s: 300,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: Some("fno agent loop control table"),
    },
    ArmSpec {
        arm: "lead_settle",
        default_interval_s: 300,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: Some("fno agent hq --nodes"),
    },
    ArmSpec {
        arm: "provider_cap",
        default_interval_s: crate::provider_cap::PROVIDER_CAP_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "slot_cutover",
        default_interval_s: crate::slot_cutover::SLOT_CUTOVER_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: Some("slot_cutover.enabled"),
        reader: None,
    },
    ArmSpec {
        arm: "slot_login_health",
        default_interval_s: crate::slot_cutover::SLOT_CUTOVER_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: Some("slot_cutover"),
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "merged_not_live",
        default_interval_s: crate::runtime::merged_not_live::MERGED_NOT_LIVE_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "merge_close",
        default_interval_s: crate::merge_close::MERGE_CLOSE_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "board_render",
        default_interval_s: crate::board_render_arm::BOARD_RENDER_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "remote_control_watch",
        default_interval_s: crate::remote_control_watch::REMOTE_CONTROL_WATCH_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "team_ledger",
        default_interval_s: crate::rundown::TEAM_LEDGER_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "lead_eval",
        default_interval_s: crate::lead_eval::LEAD_EVAL_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "question_judge",
        default_interval_s: crate::question_judge::JUDGE_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: Some("questions.judge.enabled"),
        reader: Some("fno inbox outstanding judge --report"),
    },
    ArmSpec {
        arm: "attention",
        default_interval_s: crate::attention_arm::ATTENTION_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "heal",
        default_interval_s: 600,
        scheduler: SCHED_LAUNCHD,
        upstream: None,
        arm_key: Some("auto_heal.enabled"),
        reader: Some("fno do pr watch status"),
    },
    ArmSpec {
        arm: "otlp_export",
        default_interval_s: crate::otlp_export::OTLP_INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: Some("telemetry.otlp.enabled"),
        reader: Some("fno agent fleet feed --otlp"),
    },
    ArmSpec {
        arm: "eval_events",
        default_interval_s: crate::eval_events::INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: Some("telemetry.eval_events.enabled"),
        reader: Some("fno agent internal evals evals events"),
    },
    ArmSpec {
        arm: "usage_events",
        default_interval_s: crate::usage_events::INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: Some("telemetry.usage_events.enabled"),
        reader: Some("fno agent internal evals evals events --usage"),
    },
    ArmSpec {
        arm: "usage_report",
        default_interval_s: crate::usage_report::INTERVAL_S,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: Some("telemetry.usage_report.enabled"),
        reader: Some("fno doctor telemetry status"),
    },
    ArmSpec {
        arm: "evals",
        default_interval_s: crate::daemon::sweeps::EVALS_ARM_INTERVAL_SECS as u64,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
    ArmSpec {
        arm: "pane_loop",
        default_interval_s: 30,
        scheduler: SCHED_DAEMON,
        upstream: None,
        arm_key: None,
        reader: None,
    },
];

/// Build the `data` object of one tick row. `skip_reason` is a single token
/// (`no_teamed_target`, `watchdog_off`, `env_broken`, ...); `detail` is a
/// short human string.
pub fn tick_data(
    arm: &str,
    scheduler: &str,
    acted: u64,
    skip_reason: Option<&str>,
    detail: Option<&str>,
    interval_s: u64,
) -> Value {
    let mut data = json!({
        "arm": arm,
        "scheduler": scheduler,
        "acted": acted,
        "interval_s": interval_s,
    });
    let obj = data.as_object_mut().expect("literal is an object");
    if let Some(launches) = crate::runtime::arm_pass::launches_for(arm) {
        obj.insert("launches".into(), Value::from(launches));
    }
    match skip_reason {
        Some(reason) => obj.insert("skip_reason".into(), Value::String(reason.to_string())),
        None => obj.insert("skip_reason".into(), Value::Null),
    };
    match detail {
        Some(text) => obj.insert("detail".into(), Value::String(text.to_string())),
        None => obj.insert("detail".into(), Value::Null),
    };
    data
}

/// Append one tick row through the loop journal the daemon arms already use.
/// A daemon arm's journal pairs the agents journal with its global twin, and
/// the readout folds both, so the row lands once (`append_readout_row`).
pub fn emit_tick(
    journal: &Journal,
    arm: &str,
    scheduler: &str,
    acted: u64,
    skip_reason: Option<&str>,
    detail: Option<&str>,
    interval_s: u64,
) {
    let _ = journal.append_readout_row(
        EVENT_TYPE,
        tick_data(arm, scheduler, acted, skip_reason, detail, interval_s),
    );
}

/// Whether the scanned journals hold any producer receipt for an arm.
/// `Unobserved` is evidence of nothing: no tick row was found, which cannot
/// say whether a producer exists, started, or stopped before its first tick.
/// It never upgrades to a staleness or failure verdict, and it never feeds
/// cross-arm scheduler inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProducerEvidence {
    Unobserved,
    Observed,
}

/// One timed-out select read the heal lane may still retry: the project the
/// row's detail named (`-` when none) and the attempt's ts.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UnmeasuredRetry {
    pub project: String,
    pub ts: String,
}

/// One rendered arm row for the readout.
#[derive(Debug, Clone, Serialize)]
pub struct ArmStatus {
    pub arm: String,
    pub scheduler: Option<String>,
    /// RFC3339 ts of the newest tick, or None when the arm never ticked.
    pub last_ts: Option<String>,
    pub age_s: Option<u64>,
    pub acted: Option<u64>,
    pub skip_reason: Option<String>,
    pub detail: Option<String>,
    pub interval_s: u64,
    /// The producer receipt this row was built from: `unobserved` when no
    /// tick row exists, `observed` when one does. The honest runtime claim -
    /// source inspection can find call sites, but an empty journal cannot
    /// prove an emitter's absence.
    pub producer_evidence: ProducerEvidence,
    /// True when the newest tick is older than twice the arm's interval.
    /// Event-driven arms (interval 0) never read stale, and neither does an
    /// unobserved row: absence of a receipt is not a staleness measurement.
    pub stale: bool,
    /// Its newest run failed: the skip reason is itself a failure token
    /// ([`FAILURE_SKIPS`]). Independent of `stale` - the arm broken longest
    /// is the one that most needs its diagnosis. Renders FAIL when fresh;
    /// a stale row keeps the STALE verdict.
    pub failing: bool,
    /// Seconds since the newest run that did NOT fail, set only while
    /// [`ArmStatus::failing`]. `None` while failing means the read window
    /// (`ARM_WINDOW_FLOOR_S`) holds
    /// no non-failure run for the arm.
    pub failing_for_s: Option<u64>,
    /// Why a stale row is red, set by [`explain`]. `Some("unexplained")`
    /// means the rules ran and found nothing - a written token, never an
    /// absent field, so the reader can tell the rules ran.
    pub cause: Option<String>,
    /// The rendered readout line, filled by [`explain`] for every row, red or
    /// not, so no consumer re-formats it.
    pub line: String,
    /// The one command that repairs a red row, set by `arm_repair::annotate`.
    pub repair: Option<String>,
    /// Who runs the repair: `auto` (the arm_watch heal lane) or `operator`.
    pub heal: Option<String>,
    /// The red arm this row waits on, when its cause is `upstream_down`.
    pub upstream: Option<String>,
    /// The config key that arms this loop, from the spec. `None` for unknown
    /// arms and always-armed ones.
    pub arm_key: Option<String>,
    /// The key's resolved value (`true`/`false`/`unreadable`), read at fold
    /// time. `None` when the arm carries no key.
    pub arm_value: Option<String>,
    /// The command that reads this loop's own detail, from the spec.
    pub reader: Option<String>,
    /// Every observed tick inside `notify.arm_starved_after_s` carried
    /// `acted=0` while the newest stayed fresh: the arm ran and produced
    /// nothing. Set by [`mark_starved`].
    pub starved: bool,
    /// Per-project select-unmeasured attempts still inside twice their
    /// interval, folded from the journal. Only the `auto_continue` row
    /// carries them: the heal lane retries each once, keyed per project.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub retries: Vec<UnmeasuredRetry>,
}

/// The journal list every arms read folds: the agents home journal plus the
/// global mirror derived from the agents root (its parent dir), never a
/// hand-built path. One list for the client readout and the arm_watch daemon
/// arm, so two hand-built lists cannot drift.
pub fn journals(home: &AgentsHome) -> Vec<PathBuf> {
    let global = home
        .root()
        .parent()
        .map(|p| p.join("events.jsonl"))
        .unwrap_or_else(|| home.events_jsonl());
    vec![home.events_jsonl(), global]
}

/// The healer's receipt type, folded into `heal`-arm rows by the reads.
const HEAL_TICK_TYPE: &str = "pr_heal_tick";
/// The row types the arms folds read: arm ticks and the healer's receipts.
const ARM_ROW_TYPES: &[&str] = &[EVENT_TYPE, HEAL_TICK_TYPE];
/// The row types the pr-watch tick trace reads.
const TICK_TRACE_TYPES: &[&str] = &["pr_watch_tick_attempt", "pr_watch_tick_end"];

/// The recent window every fold reads, in seconds. Staleness is a state
/// with no upper age bound: an arm whose newest tick sits inside the
/// window reads STALE, one outside it reads UNOBSERVED, so the window is
/// the depth the verdicts stay truthful to. It matches the default
/// starvation lookback (`notify.arm_starved_after_s`, 7 days), the depth
/// the readout vocabulary already commits to. It is also the telemetry
/// retention, so the config reader caps a larger threshold at it.
const ARM_WINDOW_FLOOR_S: u64 = 7 * 24 * 3600;

/// Every parsed row of `types` the journals hold at or after `since_unix`:
/// the store's committed rows in the window, then the live file's bytes.
/// The window rides the `(type, ts_ms)` index, so a fold reads its lookback
/// instead of every tick ever written. Writers commit to the store only, so
/// a fold over the raw file alone stops at the store cutover; a journal
/// with no store reads whole (raw journals are the pre-store tail).
fn journal_rows(journals: &[PathBuf], types: &[&str], since_unix: u64) -> Vec<Value> {
    let since_ms = i64::try_from(since_unix)
        .unwrap_or(i64::MAX)
        .saturating_mul(1000);
    // Exact types, not `of_types`: these folds skip typeless rows, so the
    // empty type entry `of_types` adds would only keep every typeless line
    // of a cursor-less journal riding through the read.
    let mut query = crate::event_store::EventQuery {
        types: types.iter().map(|t| t.to_string()).collect(),
        include_rejected: true,
        ..Default::default()
    };
    query.since_ms = Some(since_ms);
    // The raw-tail fallback (no store, or a 0-byte store stub with no tables)
    // hands back every line the journal holds. A line cannot carry one of
    // `types` unless its bytes contain the quoted slug, so only candidates
    // reach the parser: `fno agent session status` paid a full 532 KB parse of the
    // live global journal twice per read when its store stub has no tables,
    // and the parse-drop churn cost half a second under memory pressure.
    let needles: Vec<String> = types.iter().map(|t| format!("\"{t}\"")).collect();
    journals
        .iter()
        .flat_map(|j| {
            crate::event_store::journal_text_checked(j, &query)
                .unwrap_or_else(|_| {
                    std::fs::read_to_string(crate::event_store::live_journal(j)).unwrap_or_default()
                })
                .lines()
                .filter(|l| needles.iter().any(|n| l.contains(n.as_str())))
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Fold every journal into one row per known arm, reading each journal's
/// committed store rows in the recent window plus its live bytes. Unknown
/// arms seen in the journals are appended after the known ones, so a new
/// emitter deploys before its reader does. The window is
/// [`ARM_WINDOW_FLOOR_S`], the depth the verdicts stay truthful to, so a
/// bounded read answers in place of the whole-history fold.
pub fn read_arms(journals: &[PathBuf], now_unix: u64) -> Vec<ArmStatus> {
    let since = now_unix.saturating_sub(ARM_WINDOW_FLOOR_S);
    if let Some(red) = reduced_arm_read(journals, since, since) {
        return arms_from_rows(&red.rows, now_unix);
    }
    arms_from_rows(&journal_rows(journals, ARM_ROW_TYPES, since), now_unix)
}

/// The reduced fold's raw facts: the union fold rows in the text path's
/// order plus the per-arm walk maxima. The starvation mark slices the
/// active maxima to its own threshold, so one reduction serves every
/// caller's window.
struct ReducedArms {
    rows: Vec<Value>,
    max_ts: Vec<(String, i64)>,
    max_active_ts: Vec<(String, i64)>,
}

/// Arms with a newest active row at or after `active_since_ms`, from the
/// sorted maxima. Order stays sorted, so this is a drop-in for the old
/// DISTINCT set.
fn active_arms_within(max_active_ts: &[(String, i64)], active_since_ms: i64) -> Vec<String> {
    max_active_ts
        .iter()
        .filter(|(_, ts)| *ts >= active_since_ms)
        .map(|(arm, _)| arm.clone())
        .collect()
}

/// The arms window every fold reads, reduced in the stores when every
/// journal answers from one: the fold rows (each arm's newest and newest-ok
/// tie sets, the healer's receipts, the retry candidates, the un-ingested
/// tails) plus the per-arm maxima the starvation mark slices. `None` when
/// any journal still holds raw rows the stores never ingested, so the
/// caller folds the text and stays exact.
fn reduced_arm_read(
    journals: &[PathBuf],
    since_unix: u64,
    active_since_unix: u64,
) -> Option<ReducedArms> {
    let since_ms = i64::try_from(since_unix).ok()?.saturating_mul(1000);
    let active_ms = i64::try_from(active_since_unix).ok()?.saturating_mul(1000);
    let needles: Vec<String> = ARM_ROW_TYPES.iter().map(|t| format!("\"{t}\"")).collect();
    let mut values = Vec::new();
    let mut max_ts: HashMap<String, i64> = HashMap::new();
    let mut max_active: HashMap<String, i64> = HashMap::new();
    for j in journals {
        match crate::event_store::reduce_arm_ticks(
            j,
            EVENT_TYPE,
            HEAL_TICK_TYPE,
            since_ms,
            active_ms,
            FAILURE_SKIPS,
            SELECT_UNMEASURED_GLOB,
        ) {
            Some(red) => {
                for (_, line) in red.rows {
                    if let Ok(v) = serde_json::from_str::<Value>(&line) {
                        values.push(v);
                    }
                }
                for (arm, ts) in red.max_ts {
                    let seen = max_ts.entry(arm).or_insert(ts);
                    if ts > *seen {
                        *seen = ts;
                    }
                }
                for (arm, ts) in red.max_active_ts {
                    let seen = max_active.entry(arm).or_insert(ts);
                    if ts > *seen {
                        *seen = ts;
                    }
                }
            }
            None => {
                // No store here. A raw journal with rows the folds read means
                // the exact fold is the text path; an empty answer (the
                // absent global journal, say) contributes nothing.
                let query = crate::event_store::EventQuery {
                    types: ARM_ROW_TYPES.iter().map(|t| t.to_string()).collect(),
                    include_rejected: true,
                    since_ms: Some(since_ms),
                    ..Default::default()
                };
                let text =
                    crate::event_store::journal_text_checked(j, &query).unwrap_or_else(|_| {
                        std::fs::read_to_string(crate::event_store::live_journal(j))
                            .unwrap_or_default()
                    });
                if text
                    .lines()
                    .any(|l| needles.iter().any(|n| l.contains(n.as_str())))
                {
                    return None;
                }
            }
        }
    }
    let mut max_pairs: Vec<(String, i64)> = max_ts.into_iter().collect();
    max_pairs.sort();
    let mut max_active_pairs: Vec<(String, i64)> = max_active.into_iter().collect();
    max_active_pairs.sort();
    Some(ReducedArms {
        rows: values,
        max_ts: max_pairs,
        max_active_ts: max_active_pairs,
    })
}

/// The arms fold over rows already collected, so [`read_arms_starved`]
/// parses each journal once and shares the rows with the starvation mark.
fn arms_from_rows(values: &[Value], now_unix: u64) -> Vec<ArmStatus> {
    let (newest, newest_ok, retries) = fold_rows_to_maps(values);
    rows_from_maps(&newest, &newest_ok, &retries, now_unix)
}

/// The per-arm maxima maps every arm row is built from: one fold over the
/// rows, shared by the local readout and the daemon's served fold.
pub(crate) type ArmFoldMaps = (
    HashMap<String, NewestTick>,
    HashMap<String, NewestTick>,
    HashMap<String, NewestTick>,
);

/// Fold rows into the per-arm maxima maps. The daemon's seed and its tail
/// refresh both land here, so the incremental fold and the local fold share
/// one set of tie rules.
pub(crate) fn fold_rows_to_maps(values: &[Value]) -> ArmFoldMaps {
    let mut newest: HashMap<String, NewestTick> = HashMap::new();
    let mut newest_ok: HashMap<String, NewestTick> = HashMap::new();
    let mut retries: HashMap<String, NewestTick> = HashMap::new();
    for value in values {
        fold_arm_row(value, &mut newest, &mut newest_ok, &mut retries);
    }
    (newest, newest_ok, retries)
}

/// Build the arm rows from the maxima maps: the static spec facts ride the
/// fold; the runtime arm value is filled by [`fill_arm_values`] at the
/// readout layer, so this fold stays machine-independent (and unit-testable
/// without a config).
pub(crate) fn rows_from_maps(
    newest: &HashMap<String, NewestTick>,
    newest_ok: &HashMap<String, NewestTick>,
    retries: &HashMap<String, NewestTick>,
    now_unix: u64,
) -> Vec<ArmStatus> {
    let mut rows: Vec<ArmStatus> = KNOWN_ARMS
        .iter()
        .map(|spec| {
            let mut row = arm_status(
                spec.arm,
                Some(spec.scheduler),
                spec.default_interval_s,
                newest.get(spec.arm),
                newest_ok.get(spec.arm),
                now_unix,
            );
            row.arm_key = spec.arm_key.map(str::to_string);
            row.reader = spec.reader.map(str::to_string);
            row
        })
        .collect();
    let mut extra: Vec<ArmStatus> = newest
        .keys()
        .filter(|arm| !KNOWN_ARMS.iter().any(|spec| spec.arm == *arm))
        .map(|arm| arm_status(arm, None, 0, newest.get(arm), newest_ok.get(arm), now_unix))
        .collect();
    extra.sort_by(|a, b| a.arm.cmp(&b.arm));
    rows.extend(extra);

    // Only the auto_continue row carries the retry candidates. Each attempt
    // stays retryable for twice its interval, then ages out: a cleared
    // signal store must not re-fire every old journal row.
    if let Some(ac) = rows.iter_mut().find(|r| r.arm == "auto_continue") {
        let interval = if ac.interval_s > 0 {
            ac.interval_s
        } else {
            1800
        };
        let mut in_window: Vec<(u64, &String, &NewestTick)> = retries
            .iter()
            .filter(|(_, e)| e.ts_unix + 2 * interval >= now_unix)
            .map(|(project, e)| (e.ts_unix, project, e))
            .collect();
        in_window.sort_by_key(|(ts, project, _)| (*ts, project.as_str()));
        ac.retries = in_window
            .into_iter()
            .map(|(_, project, e)| UnmeasuredRetry {
                project: project.clone(),
                ts: e.ts.clone(),
            })
            .collect();
    }
    rows
}

/// The newest tick row seen for an arm: its parsed ts, the raw ts string, and
/// its data object. Serialization is the served fold's wire shape: the
/// daemon ships these maps and the reader rebuilds the readout from them.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewestTick {
    pub ts_unix: u64,
    pub ts: String,
    pub data: Value,
}

fn fold_arm_row(
    value: &Value,
    newest: &mut HashMap<String, NewestTick>,
    newest_ok: &mut HashMap<String, NewestTick>,
    retries: &mut HashMap<String, NewestTick>,
) {
    // The healer's receipt type folds into the `heal` arm semantics, so
    // both journal folds agree on what a heal receipt looks like.
    let healed;
    let value = if value.get("type").and_then(Value::as_str) == Some(HEAL_TICK_TYPE) {
        healed = heal_tick_as_arm_row(value);
        &healed
    } else {
        value
    };
    if value.get("type").and_then(Value::as_str) != Some(EVENT_TYPE) {
        return;
    }
    let Some(data) = value.get("data").and_then(Value::as_object) else {
        return;
    };
    let Some(arm) = data.get("arm").and_then(Value::as_str) else {
        return;
    };
    // A row stored under retired role vocabulary has no producer in this
    // binary: its successor arm carries the work, so it is not a second,
    // dead arm reading STALE.
    if crate::role_migration::contains_legacy_vocabulary(arm) {
        return;
    }
    let Some(ts_unix) = value
        .get("ts")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_unix)
    else {
        return;
    };
    let row = NewestTick {
        ts_unix,
        ts: value
            .get("ts")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        data: Value::Object(data.clone()),
    };
    if fresher_than(newest, arm, ts_unix) {
        newest.insert(arm.to_string(), row.clone());
    }
    // A timed-out select read is a per-project retry candidate: keep the
    // newest attempt per project, so a later project's healthy tick never
    // masks an earlier project's timeout (read_arms windows the survivors).
    let skip_reason = data.get("skip_reason").and_then(Value::as_str);
    if arm == "auto_continue" && skip_reason == Some(SELECT_UNMEASURED) {
        let project = data
            .get("detail")
            .and_then(Value::as_str)
            .and_then(crate::select_read::project_from_detail)
            .unwrap_or("-");
        if fresher_than(retries, project, ts_unix) {
            retries.insert(project.to_string(), row.clone());
        }
    }
    // The newest run that did NOT fail anchors `failing_for_s`: how long
    // the arm has been failing, not merely how long since it last spoke.
    let ok = !skip_reason.is_some_and(|r| FAILURE_SKIPS.contains(&r));
    if ok && fresher_than(newest_ok, arm, ts_unix) {
        newest_ok.insert(arm.to_string(), row);
    }
}

fn fresher_than(map: &HashMap<String, NewestTick>, arm: &str, ts_unix: u64) -> bool {
    match map.get(arm) {
        Some(seen) => ts_unix >= seen.ts_unix,
        None => true,
    }
}

/// One `pr_heal_tick` row folded into `control_plane_tick` shape for the
/// `heal` arm, so the readout sees a loop the arm rows alone never named:
/// the drive loop journals to the project it healed, while the arms fold
/// reads the agents home. acted=1 when the tick changed anything (rebased,
/// reran, escalated), 0 when it only looked; the counts ride `detail`.
fn heal_tick_as_arm_row(value: &Value) -> Value {
    let mut data = value.get("data").cloned().unwrap_or(Value::Null);
    if let Some(obj) = data.as_object_mut() {
        let count = |obj: &serde_json::Map<String, Value>, k: &str| {
            obj.get(k).and_then(Value::as_u64).unwrap_or(0)
        };
        let acted =
            (count(obj, "rebased") + count(obj, "reran") + count(obj, "escalated") > 0) as u64;
        let detail = format!(
            "seen={} rebased={} reran={} escalated={} still_red={}",
            count(obj, "seen"),
            count(obj, "rebased"),
            count(obj, "reran"),
            count(obj, "escalated"),
            count(obj, "still_red")
        );
        obj.insert("arm".into(), json!("heal"));
        obj.insert("acted".into(), json!(acted));
        obj.insert("scheduler".into(), json!(SCHED_LAUNCHD));
        obj.insert("detail".into(), json!(detail));
    }
    json!({
        "type": EVENT_TYPE,
        "ts": value.get("ts").cloned().unwrap_or(Value::Null),
        "data": data,
    })
}

/// Mark rows whose arm is armed, ticking, and producing nothing: every
/// observed tick inside `threshold_s` carried `acted=0` with no explaining
/// skip reason while the newest stayed fresh. A skip token that explains the
/// idleness (`calm`, `off_cadence`, a configured-off switch) is the arm
/// stating its own state, not starvation; a `starved` skip is the producer
/// naming a budget cut and counts toward starvation; and a stale or failing
/// row keeps its louder verdict. A heuristic with a ceiling - it reads a run
/// of silent zeroes over time, not the arm's input, so it tunes via the
/// threshold knob, never via an input probe. The history is the read
/// window, widened to the threshold: any tick the mark cannot see is older
/// than the lookback it judges.
pub fn mark_starved(journals: &[PathBuf], rows: &mut [ArmStatus], now_unix: u64, threshold_s: u64) {
    let since = now_unix.saturating_sub(ARM_WINDOW_FLOOR_S.max(threshold_s));
    let active_since = now_unix.saturating_sub(threshold_s);
    if let Some(red) = reduced_arm_read(journals, since, active_since) {
        let active_ms = i64::try_from(active_since)
            .unwrap_or(i64::MAX)
            .saturating_mul(1000);
        let active = active_arms_within(&red.max_active_ts, active_ms);
        mark_starved_reduced(rows, &red.max_ts, &active, active_ms);
        return;
    }
    let values = journal_rows(journals, ARM_ROW_TYPES, since);
    mark_starved_rows(&values, rows, now_unix, threshold_s);
}

/// The starvation mark from the reduction's reads: an armed, observed,
/// non-stale, non-failing row whose newest tick sits inside the threshold
/// window, with no acted or explaining row inside it. The newest-tick test
/// reads the walk maxima, so neither verdict needs a per-row scan. The
/// text-path mark reads the same verdict off the full history, so the two
/// stay one predicate.
fn mark_starved_reduced(
    rows: &mut [ArmStatus],
    max_ts: &[(String, i64)],
    active: &[String],
    active_since_ms: i64,
) {
    for row in rows.iter_mut() {
        if row_is_unarmed(row)
            || row.producer_evidence == ProducerEvidence::Unobserved
            || row.stale
            || row.failing
        {
            continue;
        }
        let ticked = max_ts
            .iter()
            .any(|(arm, ts)| arm == &row.arm && *ts >= active_since_ms);
        let explained = active.iter().any(|a| a == &row.arm);
        if ticked && !explained {
            row.starved = true;
        }
    }
}

/// The starvation mark over rows already collected, so
/// [`read_arms_starved`] shares one windowed read between the arms fold
/// and this mark.
fn mark_starved_rows(values: &[Value], rows: &mut [ArmStatus], now_unix: u64, threshold_s: u64) {
    let mut history: HashMap<String, Vec<(u64, u64, bool)>> = HashMap::new();
    collect_tick_history(values, &mut history);
    for row in rows.iter_mut() {
        if row_is_unarmed(row)
            || row.producer_evidence == ProducerEvidence::Unobserved
            || row.stale
            || row.failing
        {
            continue;
        }
        let Some(ticks) = history.get(&row.arm) else {
            continue;
        };
        let window: Vec<&(u64, u64, bool)> = ticks
            .iter()
            .filter(|(ts, _, _)| *ts > now_unix.saturating_sub(threshold_s))
            .collect();
        if !window.is_empty()
            && window
                .iter()
                .all(|(_, acted, explained)| *acted == 0 && !explained)
        {
            row.starved = true;
        }
    }
}

/// Resolve every keyed row's `arm_value` against this machine's config. The
/// pure fold stays free of config reads; the readout layer owns them, so a
/// row's unarmed verdict reflects the config the reader actually runs.
pub fn fill_arm_values(rows: &mut [ArmStatus], cwd: &Path) {
    let watcher_on = crate::agents_config::pr_watch_enabled(cwd);
    let watcher_interval = crate::agents_config::pr_watch_interval_s(cwd);
    for row in rows.iter_mut() {
        // A row with no receipt carries the spec default, so the configured
        // cadence is the only evidence of how often its receipt should land.
        if row.producer_evidence == ProducerEvidence::Unobserved
            && row.scheduler.as_deref() == Some(SCHED_LAUNCHD)
        {
            row.interval_s = row.interval_s.max(watcher_interval);
        }
        if let Some(key) = row.arm_key.as_deref() {
            row.arm_value = Some(arm_key_value(cwd, key));
        }
        mark_runner_off(row, watcher_on);
    }
}

/// An armed launchd row whose scheduler is switched off by config: the arm
/// key reads true, yet nothing will run it. The cause names the switch that
/// is actually off, so the row never reads as a loop that merely waits.
fn mark_runner_off(row: &mut ArmStatus, watcher_on: bool) {
    if watcher_on || row.scheduler.as_deref() != Some(SCHED_LAUNCHD) || row_is_unarmed(row) {
        return;
    }
    row.cause = Some("runner_off".to_string());
    row.detail = Some("pr_watch.enabled=false".to_string());
}

/// [`read_arms`] plus the arm values and the starved mark: the one read
/// every arms readout makes, so the table and the status arms never
/// disagree about the vocabulary. The threshold comes from
/// `notify.arm_starved_after_s`. One windowed journal read feeds both
/// folds: the arms verdicts and the starvation mark parse each row once,
/// so the readout folds its lookback once instead of twice over every
/// tick ever written.
pub fn read_arms_starved(journals: &[PathBuf], now_unix: u64) -> Vec<ArmStatus> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let threshold = crate::agents_config::notify_arm_starved_after_s(&cwd);
    let since = now_unix.saturating_sub(ARM_WINDOW_FLOOR_S.max(threshold));
    let active_since = now_unix.saturating_sub(threshold);
    if let Some(red) = reduced_arm_read(journals, since, active_since) {
        let mut rows = arms_from_rows(&red.rows, now_unix);
        fill_arm_values(&mut rows, &cwd);
        let active_ms = i64::try_from(active_since)
            .unwrap_or(i64::MAX)
            .saturating_mul(1000);
        let active = active_arms_within(&red.max_active_ts, active_ms);
        mark_starved_reduced(&mut rows, &red.max_ts, &active, active_ms);
        return rows;
    }
    let values = journal_rows(journals, ARM_ROW_TYPES, since);
    let mut rows = arms_from_rows(&values, now_unix);
    fill_arm_values(&mut rows, &cwd);
    mark_starved_rows(&values, &mut rows, now_unix, threshold);
    rows
}

/// The trace facts that cross a served fold: the journal-derived half of
/// [`TickTrace`]. The pause and plist probes stay with the reader, so they
/// describe the reading machine, never the serving one.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServedTraceFacts {
    pub attempt_ts_unix: Option<u64>,
    pub end_ts_unix: Option<u64>,
    pub end_phase: Option<String>,
    pub end_outcome: Option<String>,
    pub end_cut: Option<Vec<String>>,
}

/// The arms fold a daemon serves over `agent.status`: the per-arm maxima
/// maps (newest tick, newest ok tick, newest retry per project) plus the
/// walk maxima, so the reader rebuilds the exact readout the local fold
/// produces with no store read of its own. The maps carry no window: the
/// reader slices every verdict to its own clock and config, so one fold
/// serves any reader. `journals` names the fold's source list; a reader
/// whose own journal list differs refuses the fold and reads locally, so a
/// daemon on another home can never answer for this machine's arms.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArmFoldServed {
    pub schema_version: u32,
    pub journals: Vec<String>,
    #[serde(default)]
    pub arms: BTreeMap<String, ServedArmTicks>,
    #[serde(default)]
    pub retries: BTreeMap<String, NewestTick>,
    pub max_ts: Vec<(String, i64)>,
    pub max_active_ts: Vec<(String, i64)>,
    pub trace: ServedTraceFacts,
}

/// One arm's fold maxima as served.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServedArmTicks {
    pub newest: Option<NewestTick>,
    pub newest_ok: Option<NewestTick>,
}

/// The served-fold schema the reader accepts. A daemon speaking a later
/// schema is refused: the reader falls back to its local fold.
pub const ARM_FOLD_SCHEMA_VERSION: u32 = 1;

/// The daemon's incremental fold state: the per-arm maxima maps the served
/// payload serializes, kept window-free (the reader slices every verdict to
/// its own clock), plus the per-store seq boundaries the tail refresh reads
/// past. Retention deletes only rows older than the reader's window, so a
/// map entry pointing at a deleted row is filtered by the reader's window
/// slice anyway; a daily reseed on the caller's side bounds map drift.
#[derive(Debug, Serialize)]
pub struct ArmFoldState {
    pub newest: HashMap<String, NewestTick>,
    pub newest_ok: HashMap<String, NewestTick>,
    pub retries: HashMap<String, NewestTick>,
    /// Each tick arm's newest ts in ms (the starvation mark's ticked side).
    pub max_ts: HashMap<String, i64>,
    /// Each tick arm's newest active-row ts in ms (the mark's explained
    /// side: acted nonzero, or the skip explains).
    pub max_active_ts: HashMap<String, i64>,
    pub trace_attempt: Option<NewestTick>,
    pub trace_end: Option<NewestTick>,
    /// Each store's telemetry-prune stamp at seed time, keyed by store path.
    /// `#[serde(skip)]`: in-memory bookkeeping, the served payload is
    /// unchanged. A prune that runs between the seed and a refresh deletes
    /// rows the state folded; the refresh compares the live stamp and
    /// rebuilds the fold when it moved.
    #[serde(skip)]
    pub prune_marks: Vec<(String, i64)>,
}

/// Seed the fold from the full windowed read: the maps, the per-arm maxima,
/// and the trace ticks. `None` when any journal holds raw rows the stores
/// never ingested: that home must run the exact text fold, so the daemon
/// serves no fold and every reader folds locally.
///
/// The boundaries and the prune stamps are taken before the rows: a row that
/// lands mid-seed is folded twice, and the newest-wins merge absorbs that.
/// Taken after, the boundary would step over a row the seed never saw.
pub fn seed_arm_fold(
    journal_list: &[PathBuf],
    now_unix: u64,
) -> Option<(ArmFoldState, Vec<(PathBuf, i64)>)> {
    let since = now_unix.saturating_sub(ARM_WINDOW_FLOOR_S);
    let prune_marks = collect_prune_marks(journal_list);
    let last_seqs = journal_list
        .iter()
        .map(|j| {
            let store = crate::event_store::store_path(j);
            (
                j.clone(),
                crate::event_store::store_max_seq(&store).unwrap_or(0),
            )
        })
        .collect();
    let red = reduced_arm_read(journal_list, since, since)?;
    let (newest, newest_ok, retries) = fold_rows_to_maps(&red.rows);
    let mut state = ArmFoldState {
        newest,
        newest_ok,
        retries,
        max_ts: red.max_ts.into_iter().collect(),
        max_active_ts: red.max_active_ts.into_iter().collect(),
        trace_attempt: None,
        trace_end: None,
        prune_marks,
    };
    for value in journal_rows(journal_list, TICK_TRACE_TYPES, since) {
        fold_trace_row(&mut state, &value);
    }
    Some((state, last_seqs))
}

/// Each journal's prune stamp: `(store path, telemetry_pruned_ms)`.
fn collect_prune_marks(journal_list: &[PathBuf]) -> Vec<(String, i64)> {
    journal_list
        .iter()
        .map(|j| {
            let store = crate::event_store::store_path(j);
            (
                store.to_string_lossy().into_owned(),
                crate::event_store::store_telemetry_prune_mark(&store),
            )
        })
        .collect()
}

/// Fold new rows into the state: import the journals' stray bytes, then walk
/// each store's tail of fold rows past the last folded seq. A map's
/// newest-wins tie rules are [`fold_arm_row`]'s, the same ones the local fold
/// runs.
///
/// A telemetry prune that ran under the fold (its stamp moved since the
/// seed) seeds again instead: retention deletes rows the state folded, the
/// store's max seq can drop below the boundary, and SQLite reuses rowids, so
/// a plain tail read would miss rows landing at or below it. A store with a
/// backlog prunes every five minutes, so that rebuild reads the window the
/// seed reads and never the whole table. The stamps compare after the
/// imports: the prune that breaks this refresh runs inside its own import_all
/// (a fresh store's first due pass stamps and deletes).
///
/// False when the stores could not answer the new seed. The state and its
/// stamps stay as they were, so the next refresh seeds again.
#[must_use]
pub fn refresh_arm_fold(
    state: &mut ArmFoldState,
    journal_list: &[PathBuf],
    last_seqs: &mut Vec<(PathBuf, i64)>,
    now_unix: u64,
) -> bool {
    for j in journal_list {
        let live = crate::event_store::live_journal(j);
        let _ = crate::event_store::import_all(&live);
    }
    if state.prune_marks != collect_prune_marks(journal_list) {
        let Some((seeded, boundaries)) = seed_arm_fold(journal_list, now_unix) else {
            return false;
        };
        *state = seeded;
        *last_seqs = boundaries;
        return true;
    }
    let types: Vec<&str> = [ARM_ROW_TYPES, TICK_TRACE_TYPES].concat();
    for (j, last) in last_seqs.iter_mut() {
        let store = crate::event_store::store_path(j);
        // Read before the rows, so the rows of other types below it are
        // never walked again and a row landing after it still is. A store
        // that cannot answer keeps its boundary, and the next refresh reads
        // the same tail.
        let Ok(top) = crate::event_store::store_max_seq(&store) else {
            continue;
        };
        let Ok(rows) = crate::event_store::store_tail_rows(&store, *last, &types) else {
            continue;
        };
        *last = top.max(*last);
        for (seq, line) in rows {
            *last = seq.max(*last);
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                fold_refresh_row(state, &v);
            }
        }
    }
    true
}

/// Dispatch one tail row into the fold: arm ticks and heal receipts go
/// through [`fold_arm_row`] (and raise the maxima), trace records merge
/// newest-wins.
fn fold_refresh_row(state: &mut ArmFoldState, value: &Value) {
    match value.get("type").and_then(Value::as_str) {
        Some(t) if t == EVENT_TYPE || t == HEAL_TICK_TYPE => {
            fold_arm_row(
                value,
                &mut state.newest,
                &mut state.newest_ok,
                &mut state.retries,
            );
            // The maxima ride tick rows only, matching the seed's SQL pass:
            // heal receipts fold into arm rows but never raise a max.
            if value.get("type").and_then(Value::as_str) != Some(EVENT_TYPE) {
                return;
            }
            let Some(arm) = value
                .get("data")
                .and_then(|d| d.get("arm"))
                .and_then(Value::as_str)
            else {
                return;
            };
            let Some(ts_ms) = value
                .get("ts")
                .and_then(Value::as_str)
                .and_then(crate::event_store::parse_rfc3339_ms)
            else {
                return;
            };
            bump_max(&mut state.max_ts, arm, ts_ms);
            let data = value.get("data").and_then(Value::as_object);
            let acted = data
                .and_then(|d| d.get("acted"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let skip = data
                .and_then(|d| d.get("skip_reason"))
                .and_then(Value::as_str);
            let active = acted != 0 || matches!(skip, Some(s) if s != "starved");
            if active {
                bump_max(&mut state.max_active_ts, arm, ts_ms);
            }
        }
        Some("pr_watch_tick_attempt") | Some("pr_watch_tick_end") => fold_trace_row(state, value),
        _ => {}
    }
}

/// Merge one trace record into the state, newest-wins on equal ts.
fn fold_trace_row(state: &mut ArmFoldState, value: &Value) {
    let typ = value.get("type").and_then(Value::as_str).unwrap_or("");
    let Some(ts_unix) = value
        .get("ts")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_unix)
    else {
        return;
    };
    let ts = value
        .get("ts")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let data = value.get("data").cloned().unwrap_or(Value::Null);
    let tick = NewestTick { ts_unix, ts, data };
    let slot = if typ == "pr_watch_tick_attempt" {
        &mut state.trace_attempt
    } else {
        &mut state.trace_end
    };
    if slot
        .as_ref()
        .is_none_or(|prev| tick.ts_unix >= prev.ts_unix)
    {
        *slot = Some(tick);
    }
}

fn bump_max(map: &mut HashMap<String, i64>, arm: &str, ts_ms: i64) {
    let seen = map.entry(arm.to_string()).or_insert(ts_ms);
    if ts_ms > *seen {
        *seen = ts_ms;
    }
}

/// Serialize the fold the daemon serves from its state.
pub fn served_from_state(state: &ArmFoldState, journals: Vec<String>) -> ArmFoldServed {
    let mut arm_keys: Vec<&String> = state.newest.keys().chain(state.newest_ok.keys()).collect();
    arm_keys.sort();
    arm_keys.dedup();
    let arms: BTreeMap<String, ServedArmTicks> = arm_keys
        .into_iter()
        .map(|arm| {
            (
                arm.clone(),
                ServedArmTicks {
                    newest: state.newest.get(arm).cloned(),
                    newest_ok: state.newest_ok.get(arm).cloned(),
                },
            )
        })
        .collect();
    let retries: BTreeMap<String, NewestTick> = state
        .retries
        .iter()
        .map(|(p, t)| (p.clone(), t.clone()))
        .collect();
    let mut max_ts: Vec<(String, i64)> =
        state.max_ts.iter().map(|(a, t)| (a.clone(), *t)).collect();
    max_ts.sort();
    let mut max_active_ts: Vec<(String, i64)> = state
        .max_active_ts
        .iter()
        .map(|(a, t)| (a.clone(), *t))
        .collect();
    max_active_ts.sort();
    ArmFoldServed {
        schema_version: ARM_FOLD_SCHEMA_VERSION,
        journals,
        arms,
        retries,
        max_ts,
        max_active_ts,
        trace: ServedTraceFacts {
            attempt_ts_unix: state.trace_attempt.as_ref().map(|t| t.ts_unix),
            end_ts_unix: state.trace_end.as_ref().map(|t| t.ts_unix),
            end_phase: state
                .trace_end
                .as_ref()
                .and_then(|t| str_field(&t.data, "phase")),
            end_outcome: state
                .trace_end
                .as_ref()
                .and_then(|t| str_field(&t.data, "outcome")),
            end_cut: state.trace_end.as_ref().and_then(|t| {
                t.data.get("cut").and_then(Value::as_array).map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
            }),
        },
    }
}

/// Assemble the readout from a served fold: the exact in-memory fold the
/// local path runs, fed from the payload instead of the store. `None` when
/// the fold carries an unsupported schema or does not describe this reader's
/// journals, so the caller falls back to its local read.
pub fn arms_from_served(
    served: &ArmFoldServed,
    home: &AgentsHome,
    now_unix: u64,
) -> Option<(Vec<ArmStatus>, TickTrace)> {
    if served.schema_version != ARM_FOLD_SCHEMA_VERSION {
        return None;
    }
    let expected: Vec<String> = journals(home)
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if served.journals != expected {
        return None;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let threshold = crate::agents_config::notify_arm_starved_after_s(&cwd);
    let since = now_unix.saturating_sub(ARM_WINDOW_FLOOR_S.max(threshold));
    let mut newest: HashMap<String, NewestTick> = HashMap::new();
    let mut newest_ok: HashMap<String, NewestTick> = HashMap::new();
    for (arm, ticks) in &served.arms {
        if let Some(n) = &ticks.newest {
            if n.ts_unix >= since {
                newest.insert(arm.clone(), n.clone());
            }
        }
        if let Some(o) = &ticks.newest_ok {
            if o.ts_unix >= since {
                newest_ok.insert(arm.clone(), o.clone());
            }
        }
    }
    let retries: HashMap<String, NewestTick> = served
        .retries
        .iter()
        .map(|(project, tick)| (project.clone(), tick.clone()))
        .collect();
    let mut rows = rows_from_maps(&newest, &newest_ok, &retries, now_unix);
    fill_arm_values(&mut rows, &cwd);
    let active_since = now_unix.saturating_sub(threshold);
    let active_ms = i64::try_from(active_since)
        .unwrap_or(i64::MAX)
        .saturating_mul(1000);
    let active = active_arms_within(&served.max_active_ts, active_ms);
    mark_starved_reduced(&mut rows, &served.max_ts, &active, active_ms);
    let trace = TickTrace {
        attempt_ts_unix: served.trace.attempt_ts_unix,
        attempt_age_s: served
            .trace
            .attempt_ts_unix
            .map(|t| now_unix.saturating_sub(t)),
        end_ts_unix: served.trace.end_ts_unix,
        end_age_s: served.trace.end_ts_unix.map(|t| now_unix.saturating_sub(t)),
        end_phase: served.trace.end_phase.clone(),
        end_outcome: served.trace.end_outcome.clone(),
        end_cut: served.trace.end_cut.clone(),
        foreign_plist: None,
        pause: None,
    };
    let trace = trace_with_live_facts(trace, &rows);
    Some((rows, trace))
}

/// One fold collecting every `(ts, acted, skip_explains)` triple an arm's
/// rows hold.
fn collect_tick_history(rows: &[Value], history: &mut HashMap<String, Vec<(u64, u64, bool)>>) {
    for value in rows {
        let healed;
        let value = if value.get("type").and_then(Value::as_str) == Some(HEAL_TICK_TYPE) {
            healed = heal_tick_as_arm_row(value);
            &healed
        } else {
            value
        };
        if value.get("type").and_then(Value::as_str) != Some(EVENT_TYPE) {
            continue;
        }
        let Some(data) = value.get("data") else {
            continue;
        };
        let Some(arm) = data.get("arm").and_then(Value::as_str) else {
            continue;
        };
        let Some(ts_unix) = value
            .get("ts")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_unix)
        else {
            continue;
        };
        // A "starved" skip is the producer saying its budget cut the pass:
        // it explains nothing about the arm's input, so it counts toward
        // starvation like a silent no-op would (a cut every tick must read
        // starved, never ok-quiet).
        let skip = data.get("skip_reason").and_then(Value::as_str);
        let skip_explains = match skip {
            None | Some("starved") => false,
            Some(_) => true,
        };
        history.entry(arm.to_string()).or_default().push((
            ts_unix,
            data.get("acted").and_then(Value::as_u64).unwrap_or(0),
            skip_explains,
        ));
    }
}

impl ArmStatus {
    /// The row of an arm no producer receipt was found for.
    pub(crate) fn unobserved(arm: &str, scheduler: Option<&str>, interval_s: u64) -> Self {
        Self {
            arm: arm.to_string(),
            scheduler: scheduler.map(str::to_string),
            last_ts: None,
            age_s: None,
            acted: None,
            skip_reason: Some("never".to_string()),
            detail: None,
            interval_s,
            producer_evidence: ProducerEvidence::Unobserved,
            stale: false,
            failing: false,
            failing_for_s: None,
            cause: None,
            line: String::new(),
            repair: None,
            heal: None,
            upstream: None,
            arm_key: None,
            arm_value: None,
            reader: None,
            starved: false,
            retries: Vec::new(),
        }
    }
}

fn arm_status(
    spec: &str,
    spec_scheduler: Option<&str>,
    default_interval_s: u64,
    newest: Option<&NewestTick>,
    newest_ok: Option<&NewestTick>,
    now_unix: u64,
) -> ArmStatus {
    let Some(tick) = newest else {
        return ArmStatus::unobserved(spec, spec_scheduler, default_interval_s);
    };
    let interval_s = tick
        .data
        .get("interval_s")
        .and_then(Value::as_u64)
        .unwrap_or(default_interval_s);
    let age_s = now_unix.saturating_sub(tick.ts_unix);
    // The grace doubles the arm's own cadence, not the bare interval: a
    // fleet-tail arm legitimately spans three buckets between real runs.
    let stale = interval_s > 0 && age_s > interval_s * cadence_of(spec) * 2;
    let skip_reason = str_field(&tick.data, "skip_reason");
    let failing = skip_reason
        .as_deref()
        .is_some_and(|r| FAILURE_SKIPS.contains(&r));
    let failing_for_s = if failing {
        newest_ok.map(|ok| now_unix.saturating_sub(ok.ts_unix))
    } else {
        None
    };
    ArmStatus {
        arm: spec.to_string(),
        scheduler: str_field(&tick.data, "scheduler"),
        last_ts: Some(tick.ts.clone()),
        age_s: Some(age_s),
        acted: tick.data.get("acted").and_then(Value::as_u64),
        skip_reason,
        detail: str_field(&tick.data, "detail"),
        interval_s,
        producer_evidence: ProducerEvidence::Observed,
        stale,
        failing,
        failing_for_s,
        cause: None,
        line: String::new(),
        repair: None,
        heal: None,
        upstream: None,
        arm_key: None,
        arm_value: None,
        reader: None,
        starved: false,
        retries: Vec::new(),
    }
}

fn str_field(data: &Value, field: &str) -> Option<String> {
    data.get(field)
        .and_then(Value::as_str)
        .map(|s| s.to_string())
}

/// The one Rust-owned verdict on whether a row asks the operator for
/// attention: no producer receipt was ever observed, or the newest observed
/// receipt is stale or failed. The status payload publishes its selection as
/// `arms_attention`; consumers print the rows and never re-derive the
/// verdict from the legacy booleans.
pub fn needs_attention(row: &ArmStatus) -> bool {
    if row_is_unarmed(row) {
        // An off loop is a configuration, not a fault: paging on it every
        // tick is the noise this table exists to remove.
        return false;
    }
    unobserved_is_evidence(row) || row.stale || row.failing || row_is_unread(row)
}

/// The causes of a daemon row this reader cannot judge.
const UNREAD_CAUSES: &[&str] = &["daemon_down", "daemon_unread", "pass_unread"];

/// Only the running daemon knows when a job last finished a pass, so without
/// its word a row is neither ok nor stale.
pub fn row_is_unread(row: &ArmStatus) -> bool {
    row.cause
        .as_deref()
        .is_some_and(|cause| UNREAD_CAUSES.contains(&cause))
}

fn unread_cause(row: &ArmStatus, daemon: &DaemonFacts) -> Option<&'static str> {
    let off = row_is_unarmed(row)
        || row
            .skip_reason
            .as_deref()
            .is_some_and(|reason| CONFIGURED_OFF_SKIPS.contains(&reason));
    if off
        || row.interval_s == 0
        || row.producer_evidence == ProducerEvidence::Unobserved
        || row.scheduler.as_deref() != Some(SCHED_DAEMON)
    {
        return None;
    }
    match daemon {
        DaemonFacts::Down => Some("daemon_down"),
        DaemonFacts::Unknown => Some("daemon_unread"),
        // An old hold: the job may have run many times since.
        DaemonFacts::Up { .. } => {
            (row.stale && row.skip_reason.as_deref() == Some("cpu_budget")).then_some("pass_unread")
        }
    }
}

/// An UNOBSERVED row with an interval longer than the arms window is silent
/// because its receipt aged out of the telemetry store, not because the
/// emitter died: the store holds nothing older to judge it against.
pub fn unobserved_is_evidence(row: &ArmStatus) -> bool {
    row.producer_evidence == ProducerEvidence::Unobserved
        && row.interval_s.saturating_mul(cadence_of(&row.arm)) <= ARM_WINDOW_FLOOR_S
}

/// Skip reasons that mean the arm ran and its run failed - not that it chose
/// to skip. Sources: the pr-watch tick's outcome tokens (disabled, lock_held,
/// quota_skip pass through; timeout/error fail), the lead-wake and notify
/// emitters' failure tokens, merge_close's `failures` (a partial reconcile
/// that left nodes unresolved), and auto_continue's `next-error` (a non-zero
/// or malformed `backlog next`) and `select-unmeasured` (a bounded read that
/// did not answer or a transient store refusal), `spawn-failed` (the dispatch it
/// fired exited non-zero), and active_backlog's `env_broken` (the resolver
/// shelled out and failed: no usable `fno`, non-zero exit, unreadable
/// receipt -): an arm that could not compute its input, or whose
/// action failed, has not skipped - it has failed. `budget_spent` fails
/// because the arm stopped before it covered every unit it enumerated (the
/// lead wake's `budget spent after k of N teams`, the watchdog's skipped
/// leg, a merge queue whose grant budget spent with nothing merged); its
/// detail carries the count. `select-unmeasured` is a
/// bounded selection that the arm_watch heal lane retries. `degraded` is
/// deliberately absent: it is emitted by an arm that ran and acted while one
/// read came back thin, and one transient gh read failure must not turn a
/// fresh row red.
const FAILURE_SKIPS: &[&str] = &[
    "timeout",
    "grant_queue_timeout",
    "team_read_incomplete",
    "error",
    "failures",
    "next-error",
    "select-unmeasured",
    "spawn-failed",
    "env_broken",
    "budget_spent",
    "wake_failed",
    "sweep_failed",
    "notify_failed",
    "registry_unreadable",
    "install_hold_unreadable",
];

/// The bounded selection a timed-out read reports; the arm_watch heal lane
/// retries it, so the fold keeps the newest attempt per project.
const SELECT_UNMEASURED: &str = "select-unmeasured";
/// The line GLOB that finds retry-candidate rows byte-cheaply: every
/// `select-unmeasured` row carries exactly this substring.
const SELECT_UNMEASURED_GLOB: &str = "*\"skip_reason\":\"select-unmeasured\"*";

/// Skip reasons that mean the arm is OFF by configuration. Its silence is the
/// config speaking, not a scheduler that died - no restart helps an arm whose
/// switch is off (the second half of the fleet-faq "one label for two
/// causes" entry this ships alongside `drain_disabled`).
const CONFIGURED_OFF_SKIPS: &[&str] = &[
    "disabled",
    "gate:disabled",
    "drain_disabled",
    "unarmed",
    "watchdog_off",
    "wake_disabled",
];

/// What the reader holds about the daemon when it explains the rows. Computed
/// once in the client's `run_status` from the status payload it already has.
pub enum DaemonFacts {
    Up { uptime_s: u64, drifted: bool },
    Down,
    Unknown,
}

/// The newest pr_watch tick attempt and end records, folded from the same
/// journals the arm rows come from. A tick attempt newer than the last
/// recorded merge row is a tick that STARTED and left the arm stale - the
/// evidence that separates a completion fault from a scheduler that never
/// fired. Ages are against the same `now_unix` the arm read used.
#[derive(Debug, Serialize, Default)]
pub struct TickTrace {
    pub attempt_ts_unix: Option<u64>,
    pub attempt_age_s: Option<u64>,
    pub end_ts_unix: Option<u64>,
    pub end_age_s: Option<u64>,
    pub end_phase: Option<String>,
    pub end_outcome: Option<String>,
    /// The phases the tick actually cut, from the end record's `cut` array.
    /// `None` means the record carried no `cut` key (a killed/errored tick,
    /// or a legacy record) - callers keep the pre-cut-list rule for those.
    pub end_cut: Option<Vec<String>>,
    /// Set when a stale launchd tier's registered plist lives outside the
    /// installer's LaunchAgents path - the 2026-09-08 shape where a pytest
    /// tempdir registration displaced the real pr-watcher.
    pub foreign_plist: Option<String>,
    /// The dispatch pause in force when the trace was read, `None` when
    /// clear. Set by the live read only: a folded journal trace cannot
    /// know whether a breaker is armed now. `DispatchPause` does not
    /// serialize, and the trace never needs to.
    #[serde(skip)]
    pub pause: Option<crate::loops_pause::DispatchPause>,
}

/// Fold the newest `pr_watch_tick_attempt` / `pr_watch_tick_end` records out
/// of each journal's committed store rows in the recent window plus its
/// live bytes. Absent records leave defaults: the trace never invents a
/// tick. The window is [`ARM_WINDOW_FLOOR_S`], the same depth the arms
/// fold reads, so a trace and the arm rows it explains answer from the
/// same recent past.
pub fn read_tick_trace(journals: &[PathBuf], now_unix: u64) -> TickTrace {
    let mut trace = TickTrace::default();
    let since = now_unix.saturating_sub(ARM_WINDOW_FLOOR_S);
    for value in journal_rows(journals, TICK_TRACE_TYPES, since) {
        let typ = value.get("type").and_then(Value::as_str).unwrap_or("");
        if typ != "pr_watch_tick_attempt" && typ != "pr_watch_tick_end" {
            continue;
        }
        let Some(ts_unix) = value
            .get("ts")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_unix)
        else {
            continue;
        };
        let data = value.get("data").cloned().unwrap_or(Value::Null);
        if typ == "pr_watch_tick_attempt" {
            if trace.attempt_ts_unix.is_none_or(|prev| ts_unix >= prev) {
                trace.attempt_ts_unix = Some(ts_unix);
                trace.attempt_age_s = Some(now_unix.saturating_sub(ts_unix));
            }
        } else if trace.end_ts_unix.is_none_or(|prev| ts_unix >= prev) {
            trace.end_ts_unix = Some(ts_unix);
            trace.end_age_s = Some(now_unix.saturating_sub(ts_unix));
            trace.end_phase = str_field(&data, "phase");
            trace.end_outcome = str_field(&data, "outcome");
            trace.end_cut = data.get("cut").and_then(Value::as_array).map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            });
        }
    }
    trace
}

/// This HOME's pr-watcher launchd label: the HOME-derived one, not
/// the journal scheduler identity [`SCHED_LAUNCHD`]'s tail. The journal
/// identity stays fixed for attribution; only live launchctl probes use
/// this.
fn launchd_label() -> String {
    crate::launchd_labels::pr_watcher_label()
}

/// The registered plist path from `launchctl print` output, when it is not the
/// one the installer writes. The first `path = ` line is the job's plist; the
/// `stdout path =` / `stderr path =` lines name the job's own log files and do
/// not match the prefix. A textually different path that resolves to the same
/// file (symlinked HOME, alternate volume spelling) is still the installer's
/// own registration. `None` means healthy or unreadable - both leave the
/// existing cause rules in charge.
pub fn foreign_plist_path(print_stdout: &str, home: &Path) -> Option<String> {
    let expected = home
        .join("Library")
        .join("LaunchAgents")
        .join(crate::launchd_labels::PR_WATCHER_PLIST_FILENAME);
    print_stdout.lines().find_map(|line| {
        let line = line.trim();
        line.strip_prefix("path = ")
            .map(|p| p.trim().to_string())
            .filter(|p| {
                let cand = Path::new(p);
                if cand == expected {
                    return false;
                }
                match (
                    std::fs::canonicalize(cand),
                    std::fs::canonicalize(&expected),
                ) {
                    (Ok(cand), Ok(expected)) => cand != expected,
                    // A nonexistent candidate cannot be the installer's file.
                    _ => true,
                }
            })
    })
}

/// The launchd labels the loops table lists, one row each with loaded yes/no
/// and the last exit `launchctl list` reports. The pr-watcher and groom rows
/// carry this HOME's derived labels; the three legacy names have no
/// installer left and stay fixed so their rows survive on machines that ran
/// an older fno.
pub fn launchd_fold_labels() -> Vec<String> {
    vec![
        crate::launchd_labels::pr_watcher_label(),
        crate::launchd_labels::groom_label(),
        "sh.fno.autocontinue".to_string(),
        "sh.fno.sync-backlog".to_string(),
        "sh.fno.board-server".to_string(),
    ]
}

/// One label's facts from the fold. Serialized with the `exit` key doctor's
/// report reads; `None` means launchctl measured no exit.
#[derive(Debug, Clone, Serialize)]
pub struct LaunchdLabelFacts {
    pub label: String,
    pub loaded: bool,
    #[serde(rename = "exit")]
    pub last_exit: Option<i64>,
}

/// The launchd fold: every label the table lists with its loaded/last-exit
/// facts, plus the dead list any ``sh.fno.*`` label with a
/// nonzero last exit - the same shape doctor's deleted Python reader built,
/// widened to the labels its `sh.fno.` prefix filter missed. Not-applicable
/// off macOS or when launchctl cannot run: it fabricates no alarm.
#[derive(Debug, Clone, Serialize)]
pub struct LaunchdFold {
    pub applicable: bool,
    pub labels: Vec<LaunchdLabelFacts>,
    pub dead: Vec<LaunchdLabelFacts>,
}

/// Run the fold live. `None` off macOS or when `launchctl list` fails or
/// outlives its 5s bound - a wedged launchctl must not wedge the readout.
pub fn launchd_fold_live() -> Option<LaunchdFold> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let cmd = vec!["launchctl".to_string(), "list".to_string()];
    let stdout = crate::org_board::budget::run_with_timeout(
        &cmd,
        Path::new("."),
        std::time::Duration::from_secs(5),
    )
    .ok()?;
    Some(parse_launchctl_list(&String::from_utf8_lossy(&stdout)))
}

/// Pure fold so tests run without launchctl. Loaded = the label appeared in
/// `launchctl list`; last exit is column 2; a `-` is no measured exit. The
/// header row is skipped by name, not by position, so a header-less listing
/// never loses its first label.
pub(crate) fn parse_launchctl_list(text: &str) -> LaunchdFold {
    let mut labels: Vec<LaunchdLabelFacts> = launchd_fold_labels()
        .iter()
        .map(|l| LaunchdLabelFacts {
            label: l.clone(),
            loaded: false,
            last_exit: None,
        })
        .collect();
    for line in text.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 3 || cols[0].trim() == "PID" {
            continue;
        }
        let label = cols[2].trim();
        if let Some(slot) = labels.iter_mut().find(|f| f.label == label) {
            slot.loaded = true;
            slot.last_exit = cols[1].trim().parse::<i64>().ok();
        }
    }
    let dead: Vec<LaunchdLabelFacts> = text
        .lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 3 || cols[0].trim() == "PID" {
                return None;
            }
            let label = cols[2].trim();
            if !label.starts_with("sh.fno.") {
                return None;
            }
            let exit: i64 = cols[1].trim().parse().ok()?;
            (exit != 0).then(|| LaunchdLabelFacts {
                label: label.to_string(),
                loaded: true,
                last_exit: Some(exit),
            })
        })
        .collect();
    LaunchdFold {
        applicable: true,
        labels,
        dead,
    }
}

/// [`read_tick_trace`] plus one live launchd probe: when any launchd-scheduled
/// arm is stale, read the registered plist path so the cause can name a
/// foreign registration instead of a bare tick_overdue. macOS only; bounded to
/// 2s; every failure mode (nonzero exit, kill, absent HOME) leaves the trace
/// untouched. A healthy tier runs no exec at all.
pub fn read_tick_trace_live(journals: &[PathBuf], rows: &[ArmStatus], now_unix: u64) -> TickTrace {
    let trace = read_tick_trace(journals, now_unix);
    trace_with_live_facts(trace, rows)
}

/// [`read_tick_trace`]'s output plus the one live pause read and the
/// stale-launchd plist probe. The journal fold and the served fold both end
/// here, so a served trace carries the same live facts a local one does.
pub fn trace_with_live_facts(mut trace: TickTrace, rows: &[ArmStatus]) -> TickTrace {
    // The one live pause read, taken before the tier check so a healthy
    // tier carries the fact too (the lead summary reads it there). A
    // journal-folded trace stays pause-free.
    trace.pause = Some(crate::loops_pause::dispatch_pause())
        .filter(crate::loops_pause::DispatchPause::is_paused);
    let stale_launchd = rows
        .iter()
        .any(|r| r.stale && r.scheduler.as_deref() == Some(SCHED_LAUNCHD));
    if !stale_launchd || !cfg!(target_os = "macos") {
        return trace;
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return trace;
    };
    let label = launchd_label();
    // SAFETY: getuid reads a per-process kernel value; it cannot fail or race.
    let uid = unsafe { libc::getuid() };
    let cmd = vec![
        "launchctl".to_string(),
        "print".to_string(),
        format!("gui/{uid}/{label}"),
    ];
    if let Ok(stdout) = crate::org_board::budget::run_with_timeout(
        &cmd,
        Path::new("."),
        std::time::Duration::from_secs(2),
    ) {
        let text = String::from_utf8_lossy(&stdout);
        trace.foreign_plist = foreign_plist_path(&text, &home);
    }
    trace
}

/// The cause token + hint for a stale launchd arm while pr_watch_merge is
/// itself stale. `tick_overdue` is a state, never a cause: the
/// reader measured only that no completed tick stamp landed. The tick records
/// say more when they can: a tick attempt newer than the last
/// recorded merge row is a tick that started and did not complete, and the
/// newest end record names the phase. Genuine silence states itself as "no
/// tick stamp".
fn tick_overdue_cause(pm_last_ts: Option<&str>, trace: Option<&TickTrace>) -> (String, String) {
    // The foreign registration is the most specific fact on the table: a
    // launchd tier can be stale because the job's plist was displaced by a
    // registration from somewhere the installer would never write,
    // and no journal-side rule can see that. Name it before the tick-state
    // rules so the readout points at the actual cause.
    if let Some(p) = trace.and_then(|t| t.foreign_plist.as_deref()) {
        return (
            "launchd_foreign_plist".to_string(),
            format!(
                "{} is registered from {p}, not the installer's \
                 LaunchAgents path; run fno do pr watch refresh",
                crate::launchd_labels::pr_watcher_label()
            ),
        );
    }
    let pm_ts = pm_last_ts.and_then(parse_rfc3339_unix);
    let tick_ts = trace.and_then(|t| {
        [t.attempt_ts_unix, t.end_ts_unix]
            .into_iter()
            .flatten()
            .max()
    });
    let started_after_pm = match (tick_ts, pm_ts) {
        (Some(tick), Some(pm_ts)) => tick > pm_ts,
        (Some(_), None) => true,
        _ => false,
    };
    if started_after_pm {
        if let Some(t) = trace {
            if let (Some(phase), Some(outcome)) = (t.end_phase.as_deref(), t.end_outcome.as_deref())
            {
                return (
                    "tick_overdue".to_string(),
                    format!(
                        "the tick started and did not complete (phase {phase}, outcome {outcome}); \
                         run fno do pr watch status"
                    ),
                );
            }
            let age = match t.attempt_age_s {
                Some(s) => format!("{s}s ago"),
                None => "recently".to_string(),
            };
            return (
                "tick_overdue".to_string(),
                format!(
                    "a tick started {age} and left no completion record; \
                         run fno do pr watch status"
                ),
            );
        }
    }
    (
        "tick_overdue".to_string(),
        "no tick stamp inside 2x interval; run fno do pr watch status".to_string(),
    )
}

/// Fill `cause` and `line` on every row. A stale row takes the first cause
/// that holds; an observed-stale daemon arm on a young daemon reads
/// `pending` instead of red. An unobserved row is left alone: no measured
/// cause applies to a receipt that does not exist. `unexplained` is written
/// when no rule fires, so a red row names its reason instead of daring the
/// operator to guess whether the arm or its scheduler broke.
pub fn explain(rows: &mut [ArmStatus], daemon: &DaemonFacts) {
    explain_inner(rows, daemon, None)
}

/// [`explain`] with the pr_watch tick trace folded in, so a stale launchd
/// tier can say "the tick started and did not complete" instead of blaming
/// the scheduler.
pub fn explain_with_trace(rows: &mut [ArmStatus], daemon: &DaemonFacts, trace: &TickTrace) {
    explain_inner(rows, daemon, Some(trace))
}

fn explain_inner(rows: &mut [ArmStatus], daemon: &DaemonFacts, trace: Option<&TickTrace>) {
    // Correct a masked merge row BEFORE pm_fresh_failure is read: the
    // tick_timeout rule for the other launchd arms is only as honest as the
    // merge row underneath it.
    let pm_idx = rows.iter().position(|r| r.arm == "pr_watch_merge");
    let mut pm_tick_hint: Option<String> = None;
    if let (Some(i), Some(t)) = (pm_idx, trace) {
        if merge_row_masked_by_tick_end(&rows[i], t) {
            let outcome = t.end_outcome.as_deref().unwrap_or_default();
            let pm = &mut rows[i];
            pm.failing = true;
            // The synthesized failure is not an absence: the row itself was
            // the newest healthy run, so it anchors the duration too.
            pm.failing_for_s = pm.age_s;
            pm.cause = Some("tick_timeout".to_string());
            pm_tick_hint = Some(if t.end_cut.is_some() {
                format!("ended {outcome} with phase merge cut; run fno do pr watch status")
            } else {
                let phase = t.end_phase.as_deref().unwrap_or("unknown");
                format!(
                    "the tick containing this phase ended {outcome} in phase {phase}; \
                     run fno do pr watch status"
                )
            });
        }
    }
    // The cross-arm flip runs before anything reads `row.stale`, so
    // `pm_stale` below sees the tier's true state instead of a pr_watch_merge
    // row still reading fresh inside its own doubled grace.
    let down = down_schedulers(rows);
    let mut cross_arm = vec![false; rows.len()];
    for (i, row) in rows.iter_mut().enumerate() {
        if !row.stale
            && row.producer_evidence == ProducerEvidence::Observed
            && row.interval_s > 0
            && row.scheduler.as_deref().is_some_and(|s| down.contains(s))
        {
            row.stale = true;
            cross_arm[i] = true;
        }
    }
    let pm = rows.iter().find(|r| r.arm == "pr_watch_merge");
    let pm_fresh_failure = pm.is_some_and(|r| !r.stale && r.failing);
    let pm_stale = pm.is_some_and(|r| r.stale);
    let pm_last_ts = pm.and_then(|r| r.last_ts.clone());
    for (i, row) in rows.iter_mut().enumerate() {
        if let Some(cause) = unread_cause(row, daemon) {
            row.cause = Some(cause.to_string());
            let hint = cause_hint(cause, daemon);
            row.line = format!("{} cause={cause} ({hint})", render_row(row));
        } else if row.stale && row.cause.as_deref() != Some("runner_off") {
            let (mut cause, mut hint) =
                if pm_stale && row.scheduler.as_deref() == Some(SCHED_LAUNCHD) {
                    tick_overdue_cause(pm_last_ts.as_deref(), trace)
                } else {
                    let cause =
                        stale_cause(row, daemon, pm_fresh_failure, trace).unwrap_or_else(|| {
                            if cross_arm[i] {
                                "scheduler_down"
                            } else {
                                "unexplained"
                            }
                            .to_string()
                        });
                    let hint = cause_hint(&cause, daemon);
                    (cause, hint)
                };
            // An armed breaker or a hand-pause explains a whole silent
            // tier by itself: the cause tokens that blame tick recency or
            // a dead scheduler are wrong under it, and the pause outranks
            // them. Real faults (foreign plist, dead daemon, timeouts)
            // keep their cause, and an unreadable breaker stays a fault.
            let pause = trace.and_then(|t| t.pause.as_ref());
            if let Some(p) = pause {
                if matches!(
                    cause.as_str(),
                    "tick_overdue" | "scheduler_down" | "unexplained" | PASS_LATE
                ) {
                    cause = p.skip_reason().to_string();
                    hint = match p {
                        crate::loops_pause::DispatchPause::FleetIncident { .. }
                        | crate::loops_pause::DispatchPause::Manual { .. } => {
                            format!(
                                "{}; held on purpose; wait for the breaker to clear",
                                p.detail()
                            )
                        }
                        crate::loops_pause::DispatchPause::FleetIncidentUnavailable { .. } => {
                            p.detail()
                        }
                        crate::loops_pause::DispatchPause::Clear => {
                            unreachable!("a Clear pause never enters the trace")
                        }
                    };
                    if !matches!(
                        p,
                        crate::loops_pause::DispatchPause::FleetIncidentUnavailable { .. }
                    ) {
                        row.stale = false;
                    }
                }
            }
            if cause == "daemon_young" {
                row.stale = false;
            }
            row.cause = Some(cause.clone());
            let mut line = render_row(row);
            line.push_str(&format!(" cause={cause} ({hint})"));
            row.line = line;
        } else {
            let mut line = render_row(row);
            if let Some(hint) = pm_tick_hint.as_deref() {
                if row.cause.as_deref() == Some("tick_timeout") {
                    line.push_str(&format!(" cause=tick_timeout ({hint})"));
                }
            }
            row.line = line;
        }
    }
}

/// Schedulers whose every interval-bearing arm has gone silent together. One
/// arm silent is an arm problem. All of them silent is a job problem, and the
/// row already names the job. A scheduler hosting one interval-bearing arm is
/// skipped: the verdict there would be the per-arm rule under a second name.
/// Unobserved rows keep their seat in the silence vote (their interval still
/// sets the floor) but cannot by themselves establish the verdict: a tier
/// with no observed receipt is evidence of nothing, never a dead scheduler
/// (AC6).
fn down_schedulers(rows: &[ArmStatus]) -> HashSet<String> {
    let mut by_sched: HashMap<&str, Vec<&ArmStatus>> = HashMap::new();
    for row in rows.iter().filter(|r| r.interval_s > 0) {
        if let Some(sched) = row.scheduler.as_deref() {
            by_sched.entry(sched).or_default().push(row);
        }
    }
    by_sched
        .into_iter()
        .filter(|(_, arms)| arms.len() >= 2)
        .filter(|(_, arms)| {
            arms.iter()
                .any(|a| a.producer_evidence == ProducerEvidence::Observed)
        })
        .filter(|(_, arms)| {
            let floor = arms.iter().map(|a| a.interval_s).min().unwrap_or(0) * 2;
            arms.iter().all(|a| match a.age_s {
                None => true,
                Some(age) => age > a.interval_s && age > floor,
            })
        })
        .map(|(sched, _)| sched.to_string())
        .collect()
}

/// The merge phase stamps pr_watch_merge at its own end, so the
/// row's ok describes the merge phase, not the tick or the sweep. When the containing
/// tick's end record landed newer and carries a failure token, the reader
/// corrects the row instead of trusting it.
fn merge_row_masked_by_tick_end(row: &ArmStatus, trace: &TickTrace) -> bool {
    if row.stale || row.failing {
        return false;
    }
    let Some(outcome) = trace.end_outcome.as_deref() else {
        return false;
    };
    if !FAILURE_SKIPS.contains(&outcome) {
        return false;
    }
    let Some(end_ts) = trace.end_ts_unix else {
        return false;
    };
    let Some(row_ts) = row.last_ts.as_deref().and_then(parse_rfc3339_unix) else {
        return false;
    };
    if end_ts <= row_ts {
        return false;
    }
    match trace.end_cut.as_deref() {
        Some(cut) => cut.iter().any(|p| p == "merge"),
        None => true,
    }
}

/// The first cause that holds for a stale row, in table order; `None` leaves
/// the row to `unexplained`. A stale launchd tier with a stale
/// pr_watch_merge is handled by the caller: it reads the tick trace and
/// answers `tick_overdue` with evidence, not this table.
fn stale_cause(
    row: &ArmStatus,
    daemon: &DaemonFacts,
    pm_fresh_failure: bool,
    trace: Option<&TickTrace>,
) -> Option<String> {
    // Configured-off outranks every scheduler cause: a restart cannot help an
    // arm whose switch is off, even when the daemon is also down.
    if row
        .skip_reason
        .as_deref()
        .is_some_and(|r| CONFIGURED_OFF_SKIPS.contains(&r))
    {
        return Some("configured_off".to_string());
    }
    // The daemon's own word on its passes, already on the row.
    if let Some(cause @ (PASS_LATE | PASS_HUNG)) = row.cause.as_deref() {
        return Some(cause.to_string());
    }
    let sched = row.scheduler.as_deref();
    if sched == Some(SCHED_DAEMON) {
        if let DaemonFacts::Up { uptime_s, drifted } = *daemon {
            if uptime_s <= row.interval_s * 2 {
                return Some("daemon_young".to_string());
            }
            if drifted {
                return Some("stale_daemon".to_string());
            }
        }
        if matches!(daemon, DaemonFacts::Down) {
            return Some("daemon_down".to_string());
        }
        return None;
    }
    if sched == Some(SCHED_LAUNCHD) && row.arm != "pr_watch_merge" {
        return match trace.and_then(|t| t.end_cut.as_deref()) {
            Some(cut) => cut
                .iter()
                .any(|p| p == &row.arm)
                .then(|| "tick_timeout".to_string()),
            None => pm_fresh_failure.then(|| "tick_timeout".to_string()),
        };
    }
    None
}

/// The human hint appended after each cause token. The text lives in the one
/// cause table, `arm_repair`; only the young-daemon hint carries a live number.
fn cause_hint(cause: &str, daemon: &DaemonFacts) -> String {
    match (cause, daemon) {
        ("daemon_young", DaemonFacts::Up { uptime_s, .. }) => {
            format!("daemon up {uptime_s}s, first window not elapsed")
        }
        _ => crate::arm_repair::hint(cause).to_string(),
    }
}

/// The per-row readout format, owned here so every consumer prints the same
/// line. Verdict: unarmed when the arm key resolves false, before every
/// other verdict: the loop is off by config, so absence of receipts is
/// expected and absence of receipts is not staleness, failure, or ok.
/// UNOBSERVED follows it. STALE when stale, FAIL when failing, pending when
/// the cause is daemon_young, else ok. UPSTREAM outranks STALE and FAIL:
/// the arm is waiting on a red arm, not broken. starved claims only
/// otherwise-ok rows: an arm running on a fresh receipt that produced
/// nothing inside the threshold window, and whose ticks never named a skip
/// reason. The `cause=...` suffix is appended by `explain`.
pub fn render_row(row: &ArmStatus) -> String {
    let verdict = if row_is_unarmed(row) {
        "unarmed"
    } else if row.producer_evidence == ProducerEvidence::Unobserved {
        "UNOBSERVED"
    } else if row.cause.as_deref() == Some("upstream_down") {
        "UPSTREAM"
    } else if row_is_unread(row) {
        "UNKNOWN"
    } else if row.stale {
        "STALE"
    } else if row.failing {
        "FAIL"
    } else if row.cause.as_deref() == Some("daemon_young") {
        "pending"
    } else if matches!(
        row.cause.as_deref(),
        Some("fleet_stop") | Some("loops_paused")
    ) {
        "PAUSED"
    } else if row.starved {
        "starved"
    } else {
        "ok"
    };
    let age = match row.age_s {
        Some(s) => format!("{s}s ago"),
        None => "never".to_string(),
    };
    let skip = row
        .skip_reason
        .as_deref()
        .map(|r| format!(" skip={r}"))
        .unwrap_or_default();
    let acted = row.acted.map(|n| format!(" acted={n}")).unwrap_or_default();
    let scheduler = row
        .scheduler
        .as_deref()
        .map(|s| {
            // The static spec table names a launchd scheduler for several
            // arms (SCHED_LAUNCHD) even on a machine that has never run
            // one: there is no Linux fallback scheduler for them to name
            // instead (unlike `groom`'s cron line), so off macOS this
            // names the platform, never a scheduler that cannot run here.
            if s == SCHED_LAUNCHD && !cfg!(target_os = "macos") {
                " via=macOS only".to_string()
            } else {
                format!(" via={s}")
            }
        })
        .unwrap_or_default();
    let detail = row
        .detail
        .as_deref()
        .map(|d| format!(" {d}"))
        .unwrap_or_default();
    let failing_for = if row.failing {
        match row.failing_for_s {
            Some(s) => format!(" failing_for={s}s"),
            None => " no_ok_in_journal".to_string(),
        }
    } else {
        String::new()
    };
    let key = match (&row.arm_key, &row.arm_value) {
        (Some(k), Some(v)) => format!(" key={k}={v}"),
        _ => String::new(),
    };
    format!(
        "{arm:<16} {verdict:<5} {age:>10}{acted}{skip}{scheduler}{key}{detail}{failing_for}",
        arm = row.arm,
        verdict = verdict,
        age = age,
    )
}

/// Parse the two `ts` shapes the journals carry: second precision
/// (`2026-09-04T12:34:56Z`) and millisecond precision
/// (`2026-09-04T12:34:56.789Z`). Returns unix seconds.
pub(crate) fn parse_rfc3339_unix(ts: &str) -> Option<u64> {
    let bytes = ts.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let year = digits(&bytes[0..4])?;
    let month = digits(&bytes[5..7])?;
    let day = digits(&bytes[8..10])?;
    let hour = digits(&bytes[11..13])?;
    let minute = digits(&bytes[14..16])?;
    let second = digits(&bytes[17..19])?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year as i64, month as u32, day as u32);
    let secs = days * 86_400 + hour as i64 * 3_600 + minute as i64 * 60 + second as i64;
    Some(secs.max(0) as u64)
}

fn digits(bytes: &[u8]) -> Option<u64> {
    let mut value: u64 = 0;
    for b in bytes {
        let digit = (*b as char).to_digit(10)? as u64;
        value = value * 10 + digit;
    }
    Some(value)
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm), matching
/// `events::civil_from_unix` in reverse.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
#[path = "tick_ledger_tests.rs"]
mod tests;
