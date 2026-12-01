//! The evals gate: the daemon's check on skill, agent, hook, command and bank
//! changes. CI cannot run it: a bank run needs worker lanes.
//!
//! Each daemon `evals-arm` schedule tick runs one pass over two independent legs.
//!
//! **Main leg.** Once a day, and at once when the route config hash changes,
//! it runs one cohort per seat at `origin/main`. The worker seat runs the
//! golden tier on `evals.gate.lane` as cohort `gate-main-<date>-<hash>`. The
//! lead seat runs the `lead` goldens on the first lane of
//! `agents.profiles.role.lanes` as `gate-main-<date>-<hash>-lead`. One seat
//! runs at a time, and the worker goes first. The golden set is read at the
//! fetched sha through a detached worktree, never from this repo's working tree: the
//! checkout the daemon runs from can sit behind the ref, and a tag read
//! there misses a golden main added. Each finished cohort that graded every
//! gate task of its seat becomes the baseline of that seat, and it is compared to
//! that seat's one before. A cohort that graded only part of the set is no
//! baseline: it retries the same day, then falls back. A regression files a
//! node, so a route change that breaks a golden reaches the backlog; a call
//! the older baseline's own unstable window cannot prove reads withheld in
//! the note instead of a node.
//!
//! **Head leg.** An open same-repo PR whose head touches a gated path gets a
//! pending `evals/gate` status, then one run of the `gate` goldens at that
//! head, one PR at a time. A head whose gated hits are all bank files grades
//! only the goldens it changed, so a goldens-only PR fits the 20-minute wall.
//! A newer head kills the older run. The head runs on
//! the worker seat and pays one side only. When the worker baseline covers
//! the selection it compares against that baseline; when it does not - no
//! baseline yet, or one that predates a golden at the head - the head grades
//! on its own pass rate instead, so no PR waits forever on the day's main
//! run. A regression call reads the baseline as stable: a golden that failed
//! any of its newest same-day main grades reads unstable and the call is
//! withheld, so a main-side flake cannot mark a clean head regressed. A queued
//! head reposts pending, so a re-run never keeps an older red.
//!
//! The runs are detached, and the daemon arm never waits on one. A later arm tick reads
//! the history rows, so a daemon restart loses no run. Plumbing never reads as
//! a pass: no result by the limit, or a spent budget, is red and names the
//! cause and the clearing command. A baseline the compare cannot answer reads
//! pending, never red. A run whose rows are all status unavailable is the
//! lane's gap, not the head's: it reads pending and re-runs.
//!
//! **The settle.** Grading a finished run also runs on the daemon's one-minute
//! `evals_settle` sweep: the pr-watch budget can saturate, and a green run once
//! waited over an hour for a tick with room. Both graders take the state-dir settle lock, so one finished
//! run grades exactly once; an idle gate costs the sweep one state read.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::pid::Pid;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::evals_trend::{is_scored, read_rows, Row};
use crate::gate_probes::RunProbe;
use crate::pr_status_facts::GhProbe;

const CONTEXT: &str = "evals/gate";
const GATED_PATHS: [&str; 5] = ["skills/", "agents/", "hooks/", "commands/", "evals/bank/"];
/// The gated prefixes minus the bank: these paths have no per-golden
/// `covers:` granularity, so a diff that hits one selects the whole tier.
const TIER_PATHS: [&str; 4] = ["skills/", "agents/", "hooks/", "commands/"];
/// The bank prefix. A diff whose gated hits are all bank files changed the
/// measurement, not the system under test, so it grades only the goldens it
/// touched instead of the whole tier.
const BANK_PATH: &str = "evals/bank/";
const GATE_TAG: &str = "gate";
const GOLDEN_TAG: &str = "golden";
const LEAD_TAG: &str = "lead";
pub(crate) const REPEATS: usize = 3;
/// The main-stability window behind a regression call: the newest
/// `2 * REPEATS` same-day main grades. The compare folds only the newest
/// run's grades, so a golden that failed its earlier run today still reads
/// always-pass on main; the wider window is what proves it was already
/// flaking there. A golden under this bar cannot prove a head regressed.
const MAIN_STABILITY_GRADES: usize = 2 * REPEATS;
const HEAD_WORKERS: u32 = 4;
const MAIN_WORKERS: u32 = 2;
const HEAD_LIMIT_S: i64 = 1200;
const MAIN_LIMIT_S: i64 = 8 * 3600;
/// A task slower than this cannot sit in a 20-minute gate at 3 repeats.
const MAX_TASK_WALL_S: f64 = 180.0;
const NEW_HEADS_PER_TICK: usize = 10;
const DEFAULT_DAILY_USD: f64 = 15.0;
const DEFAULT_LANE: &str = "zai-flash";
/// True when a routing row serves `vendor` by account or route prefix.
fn row_is_vendor(r: &Value, vendor: &str) -> bool {
    r["account"].as_str() == Some(vendor)
        || r["route"]
            .as_str()
            .is_some_and(|v| v.starts_with(&format!("{vendor}/")))
}

/// True when `lane` rides zai, read from the routing inventory. A lane the
/// inventory does not list is no zai lane.
fn lane_is_zai(repo: &Path, lane: &str) -> bool {
    crate::route_gather::inventory(repo)
        .get("rows")
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().find(|r| r["name"].as_str() == Some(lane)))
        .is_some_and(|r| row_is_vendor(r, "zai"))
}

/// True when every zai record's 5h window reads under `threshold`. Rows sit
/// in records order (`usage::collect` maps them so). A zai record with no
/// readable 5h window answers false: a probe that cannot see the window is
/// exactly the case that moves the run off zai. No zai record is the same
/// answer - the lane cannot be proven runnable.
fn zai_window_room(
    records: &[crate::accounts::records::Record],
    rows: &[crate::accounts::usage::Row],
    threshold: f64,
) -> bool {
    let mut saw_zai = false;
    for (record, row) in records.iter().zip(rows.iter()) {
        let provider = record
            .route
            .as_deref()
            .and_then(crate::spawn_route::parse_target)
            .map(|(p, _)| p);
        let key = provider.as_deref().unwrap_or(&record.harness);
        if key != "zai" {
            continue;
        }
        saw_zai = true;
        let room = row
            .entry
            .get("windows")
            .and_then(Value::as_array)
            .and_then(|ws| ws.iter().find(|w| w["label"].as_str() == Some("5h")))
            .and_then(|w| w["used_pct"].as_f64())
            .is_some_and(|pct| pct < threshold);
        if !room {
            return false;
        }
    }
    saw_zai
}

/// The live room read the lane rule rides: the same probe
/// `fno config accounts usage` runs, refreshed, folded into
/// `zai_window_room`. None when the probe cannot answer at all.
pub(crate) fn real_room(repo: &Path, now: DateTime<Utc>) -> Option<bool> {
    crate::accounts::usage::report(repo, true, now.timestamp() as f64)
        .ok()
        .map(|(records, rows, threshold)| zai_window_room(&records, &rows, threshold))
}

/// The lane this run rides. A zai lane runs while its 5h window has room
/// under the quota defer threshold, read through the same probe
/// `fno config accounts usage` runs; a window at the cap, an unreadable
/// reading, or a failed probe moves the run to the fixed sonnet fallback
/// lane (the user's ruling: z.ai usage matters, not the clock). The fallback
/// is fixed, never the first claude inventory row: that row can be opus, and
/// opus never runs target work.
pub(crate) fn lane_with_room(
    repo: &Path,
    lane: &str,
    now: DateTime<Utc>,
    room: &dyn Fn(&Path, DateTime<Utc>) -> Option<bool>,
) -> String {
    if !lane_is_zai(repo, lane) {
        return lane.to_string();
    }
    if room(repo, now) == Some(true) {
        return lane.to_string();
    }
    FALLBACK_LANE.to_string()
}

/// The lane a launch rides: the seat pick after the zai-room move, resolved
/// against the routing inventory when the seat reroutes (the worker). An
/// undeclared worker pick moves to the fallback seat, the seat a no-room zai
/// window already rides, unless the pick already is the fallback; a pick no
/// row declares refuses the launch with the runner's own cause, instead of
/// after a doomed launch starts a run on it. The fallback pick itself is
/// pinned to the shipped roster by the roster test, so the refusal stays a
/// defensive terminal, not a fixture-reachable one. A seat that does not
/// reroute (the lead) prices its own pick, so its budget hold stays honest.
fn launch_lane(
    repo: &Path,
    lane: &str,
    on_fallback: bool,
    reroute: bool,
    now: DateTime<Utc>,
    room: &dyn Fn(&Path, DateTime<Utc>) -> Option<bool>,
) -> Result<String, String> {
    let inventory = crate::route_gather::inventory(repo);
    let resolve = |name: &str| crate::evals::runner::lane_from_inventory(&inventory, name);
    let mut lane = lane_with_room(repo, lane, now, room);
    if reroute && !on_fallback && resolve(&lane).is_err() {
        lane = FALLBACK_LANE.to_string();
    }
    // Every seat refuses an undeclared pick before the launch, so a doomed
    // run never starts and the red names the declared lanes. Only the worker
    // reroutes. The lead and the head keep their pick: the lead's budget hold
    // prices it, and the head grades the PR, so neither may swap lanes.
    resolve(&lane).map(|_| lane)
}

/// The lane a run moves to when it cannot ride its own: the main lane's
/// no-grade fallback, and a zai window with no room. A fixed sonnet lane,
/// never the first claude inventory row, which can be opus, and opus never
/// runs target work. The name is a shipped roster model id, and
/// model_tiers.toml carries the builtin row of the same name, so a virgin
/// install resolves it too; a rename sweep moves the id, the roster and the
/// row together (the roster test pins the pairing).
const FALLBACK_LANE: &str = "claude-sonnet-5-5";
const FALLBACK_SUFFIX: &str = "-fallback";

/// Who does the work a cohort grades. Spend prices each history row at its
/// recorded lane's `[evals.gate.lane_usd]` price. A seat picks a golden set
/// and a lane. It prices nothing.
struct Seat {
    name: &'static str,
    tag: &'static str,
    suffix: &'static str,
}

const WORKER: Seat = Seat {
    name: "worker",
    tag: GOLDEN_TAG,
    suffix: "",
};
const LEAD: Seat = Seat {
    name: "lead",
    tag: LEAD_TAG,
    suffix: "-lead",
};
const SEATS: [&Seat; 2] = [&WORKER, &LEAD];
/// GitHub refuses a status description above this length.
const DESCRIPTION_MAX: usize = 140;

const SKIP: &str = "skip";
const QUEUED: &str = "queued";
const DONE: &str = "done";
const BUDGET_PREFIX: &str = "budget:";
/// A main run that writes no grade may try again, so one bad launch does not
/// spend the day. The cap keeps a broken run from looping.
const MAIN_MAX_TRIES: u32 = 3;
const MAIN_RETRY_S: i64 = 3600;
const ADMISSION_RETRY_S: i64 = 600;
const MAIN_LOG: &str = "main.log";
const HEAD_LOG: &str = "head.log";
const CAUSE_MAX: usize = 300;

#[derive(Serialize, Deserialize, Clone)]
struct HeadRun {
    pr: u64,
    sha: String,
    cohort: String,
    pid: u32,
    started: i64,
    tasks: Vec<String>,
    /// Bank task files the head-leg read could not parse (a check kind
    /// newer than this binary), named in the pending post and the verdict.
    #[serde(default)]
    skipped: Vec<String>,
    /// The run built the head first, so a slow build can read as the cause.
    #[serde(default)]
    built: bool,
}

#[derive(Serialize, Deserialize, Clone)]
struct MainRun {
    cohort: String,
    pid: u32,
    started: i64,
    /// Empty on a run an older binary launched: that run was the worker's.
    #[serde(default)]
    seat: String,
}

/// Why the cohort has no grade yet. `last_note` is rewritten every tick, so the
/// cause lives here.
#[derive(Serialize, Deserialize, Clone)]
struct MainFailure {
    cohort: String,
    tries: u32,
    next_try: i64,
    cause: String,
}

#[derive(Serialize, Deserialize, Default)]
struct SeatState {
    baseline: Option<String>,
    /// The cohort last launched. With no `main_failure` for it, the day is done.
    main_tried: Option<String>,
    #[serde(default)]
    main_failure: Option<MainFailure>,
    /// The cohort whose fallback run was launched. One fallback per cohort.
    #[serde(default)]
    fallback_tried: Option<String>,
    /// The epoch second a run that admission stopped may relaunch. It
    /// spends no try, so the cap stays for real failures.
    #[serde(default)]
    admission_retry: Option<i64>,
}

#[derive(Serialize, Deserialize, Default)]
struct State {
    /// Head sha to its disposition. Only open PR heads stay.
    heads: BTreeMap<String, String>,
    head_run: Option<HeadRun>,
    main_run: Option<MainRun>,
    /// Flattened, so a `state.json` written before seats loads as the worker's.
    #[serde(flatten)]
    worker: SeatState,
    #[serde(default)]
    lead: SeatState,
    last_note: String,
    /// When a gate run was first seen in flight with no grade landed since.
    /// A grade at or after it clears it.
    #[serde(default)]
    ungraded_since: Option<i64>,
    /// Head sha to the epoch second it queued. The launch loop serves due
    /// heads oldest first, so a PR that pushes fresh heads cannot starve an
    /// older queued head.
    #[serde(default)]
    queued_at: BTreeMap<String, i64>,
}

impl State {
    fn seat(&mut self, seat: &Seat) -> &mut SeatState {
        if seat.name == LEAD.name {
            &mut self.lead
        } else {
            &mut self.worker
        }
    }
}

struct Pr {
    number: u64,
    sha: String,
    /// GitHub's own word that the PR sits in the auto-merge queue (`auto_merge`
    /// non-null on the REST pull row). The disarm sweep reads only armed rows.
    armed: bool,
}

struct Deps<'a> {
    run: RunProbe<'a>,
    /// The slot plumbing's own probe: the same argv seam with the 10-minute
    /// slot bound, so a slow worktree add outlives the 30-second probe kill.
    slot_run: RunProbe<'a>,
    spawn: &'a dyn Fn(&[String], &Path, &Path) -> Result<u32, String>,
    alive: &'a dyn Fn(u32) -> bool,
    kill: &'a dyn Fn(u32),
    /// The zai 5h window read behind `lane_with_room`; `real_room` in
    /// production, an injected answer in tests.
    room: &'a dyn Fn(&Path, DateTime<Utc>) -> Option<bool>,
    now: DateTime<Utc>,
}

struct Paths<'a> {
    history: &'a Path,
    fno_bin: &'a str,
    repo: &'a Path,
    state_dir: PathBuf,
    graph: Option<&'a Path>,
}

fn state_dir(history: &Path) -> PathBuf {
    history
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("evals-gate")
}

fn load_state(dir: &Path) -> State {
    std::fs::read_to_string(dir.join("state.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Temp plus rename: `gate-retry` can read this between two ticks.
fn save_state(dir: &Path, state: &State) {
    let Ok(text) = serde_json::to_string_pretty(state) else {
        return;
    };
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join(format!("state.json.{}", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join("state.json"));
    }
}

/// The settle lock: the tick's gate pass and the daemon's minute settle both
/// grade finished runs from one `state.json`, and the lock admits one grader
/// per finished run - without it, a tick landing the same second the daemon
/// settles posts the verdict twice and files the regression nodes twice. It
/// lives beside the state it guards, so both drivers resolve it from the one
/// history path. A holder that died mid-grade loses it: a dead pid at once,
/// any holder past the two-minute wall. Either way - acquired or held - the
/// caller's state is re-read: another grader may have settled the run while
/// this pass loaded stale state, and a grader that graded its stale clone
/// would post the verdict twice. `None` says "nothing here for you".
struct SettleLock {
    path: PathBuf,
    holder: String,
}

/// A grader whose lock outlived its usefulness: dead pid, or two minutes.
const SETTLE_LOCK_WALL_S: u64 = 120;

impl SettleLock {
    fn acquire_or_sync(dir: &Path, state: &mut State) -> Option<Self> {
        // A gate whose first run never saved state has no dir yet.
        let _ = std::fs::create_dir_all(dir);
        let path = dir.join("settle.lock");
        let holder = std::process::id().to_string();
        for _ in 0..2 {
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)
            {
                use std::io::Write as _;
                let _ = writeln!(file, "{holder}");
                *state = load_state(dir);
                return Some(Self { path, holder });
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let held = text.trim().to_string();
            let dead = held
                .parse::<u32>()
                .map(|pid| !crate::evals_arm::pid_alive(pid))
                .unwrap_or(true);
            let aged = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age.as_secs() > SETTLE_LOCK_WALL_S);
            if dead || aged {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            *state = load_state(dir);
            return None;
        }
        *state = load_state(dir);
        None
    }
}

impl Drop for SettleLock {
    fn drop(&mut self) {
        if std::fs::read_to_string(&self.path)
            .map(|t| t.trim() == self.holder)
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn touches_gated_path(files: &[&str]) -> bool {
    files
        .iter()
        .any(|f| GATED_PATHS.iter().any(|p| f.get(..p.len()) == Some(*p)))
}

fn touches_tier_path(files: &[&str]) -> bool {
    files
        .iter()
        .any(|f| TIER_PATHS.iter().any(|p| f.get(..p.len()) == Some(*p)))
}

/// FNV-1a over the route config. One hash decides a change, and a new binary
/// must read the same value, which the std hasher does not promise.
fn route_hash(repo: &Path) -> String {
    let read = |keys: &[&str]| {
        crate::agents_config::config_value_deep(repo, keys)
            .map(|v| v.to_string())
            .unwrap_or_default()
    };
    let text = read(&["routing", "models"]) + &read(&["agents", "profiles"]);
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{:08x}", hash >> 32)
}

pub(crate) fn history_rows(history: &Path) -> Vec<Value> {
    std::fs::read_to_string(history)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn row_cohort(row: &Value) -> &str {
    row.get("experiment_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// Estimated dollars the gate spent on this UTC day. Each row prices at its
/// recorded lane's price, read through `lane_price`. A row with no readable
/// lane prices at zero.
pub(crate) fn spent_today(
    rows: &[Value],
    now: DateTime<Utc>,
    lane_price: &dyn Fn(&str) -> f64,
) -> f64 {
    let day = now.format("%Y-%m-%d").to_string();
    rows.iter()
        .filter(|r| row_cohort(r).get(..5) == Some("gate-"))
        // A grade-only attempt and a refused spawn start no worker and cost
        // nothing. A row that does not say, an old one, still counts.
        .filter(|r| r.pointer("/obs/worker_required") != Some(&Value::Bool(false)))
        .filter(|r| r.pointer("/obs/worker_started") != Some(&Value::Bool(false)))
        .filter(|r| {
            r.get("ts")
                .and_then(Value::as_str)
                .and_then(|ts| ts.get(..10))
                == Some(day.as_str())
        })
        .map(|r| {
            r.get("lane")
                .and_then(|lane| lane.get("name"))
                .and_then(Value::as_str)
                .map(lane_price)
                .unwrap_or(0.0)
        })
        .sum()
}

/// Tasks whose median attempt in the baseline ran over the wall limit. A task
/// with no rows stays in: the first baseline has nothing to measure it by.
fn slow_tasks(rows: &[Value], baseline: &str) -> BTreeSet<String> {
    let mut walls: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for row in rows.iter().filter(|r| row_cohort(r) == baseline) {
        if let (Some(task), Some(wall)) = (
            row.get("task_id").and_then(Value::as_str),
            row.get("duration_s").and_then(Value::as_f64),
        ) {
            walls.entry(task.to_string()).or_default().push(wall);
        }
    }
    walls
        .into_iter()
        .filter(|(_, w)| {
            let mut w = w.clone();
            w.sort_by(f64::total_cmp);
            w[w.len() / 2] > MAX_TASK_WALL_S
        })
        .map(|(task, _)| task)
        .collect()
}

/// A task file's repo-relative path: `evals/bank/<id>.yaml`, or
/// `skills/<name>/evals/<id>.yaml` for a task a skill carries.
fn repo_relative_task(source: &std::path::Path) -> String {
    let tail = |n: usize| {
        let parts: Vec<_> = source.iter().rev().take(n).collect();
        parts
            .iter()
            .rev()
            .map(|c| c.to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    };
    let skill_local = source
        .parent()
        .and_then(|d| d.file_name())
        .is_some_and(|n| n == "evals");
    tail(if skill_local { 4 } else { 3 })
}

/// The goldens a head grades. A skill, agent, hook or command change selects
/// the whole `gate` tier; a crate-only diff selects the tasks whose `covers:`
/// it touches; a bank edit changes the measurement, not the system under
/// test, so it grades only the goldens the head touched. A golden added to
/// main after the head branched has no fixture there, and would read as a
/// regression.
fn gate_tasks(
    tasks: &[crate::evals::bank::TaskSpec],
    files: &[String],
    sha: &str,
    slow: &BTreeSet<String>,
    d: &Deps,
    p: &Paths,
) -> Vec<crate::evals::bank::TaskSpec> {
    let gated = touches_gated_path(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let tier = touches_tier_path(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let changed: BTreeSet<String> = files
        .iter()
        .filter(|f| f.starts_with(BANK_PATH))
        .cloned()
        .collect();
    tasks
        .iter()
        .filter(|t| !t.is_demoted())
        .filter(|t| {
            (gated && tier && t.tags.iter().any(|tag| tag == GATE_TAG))
                || files.iter().any(|f| is_covered(f, &t.covers))
                || changed.contains(&repo_relative_task(&t.source_path))
        })
        .filter(|t| !slow.contains(&t.id))
        .filter(|t| {
            let spec = format!("{sha}:{}", repo_relative_task(&t.source_path));
            (d.run)(&["git", "cat-file", "-e", &spec], p.repo).is_some_and(|r| r.ok)
        })
        .cloned()
        .collect()
}

/// (passes, grades) over one task's newest main-stability window. The
/// filter matches the compare's fold: scored rows of the baseline cohort.
fn main_stability(rows: &[Row], baseline: &str, task: &str) -> (usize, usize) {
    let grades: Vec<&Row> = rows
        .iter()
        .filter(|r| {
            r.experiment_id.as_deref() == Some(baseline) && r.task_id == task && is_scored(r)
        })
        .collect();
    let skip = grades.len().saturating_sub(MAIN_STABILITY_GRADES);
    let passes = grades.iter().skip(skip).filter(|r| r.pass).count();
    (passes, grades.len() - skip)
}

/// The task names one compare-view list carries, kept by `keep`.
fn compare_names(view: &Value, key: &str, keep: &dyn Fn(&Value) -> bool) -> Vec<String> {
    view[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| keep(r))
        .filter_map(|r| r["task"].as_str().map(str::to_string))
        .collect()
}

/// The status for one finished compare. Only always pass to always fail, or a
/// missing result, is red. Everything else lists and passes. A regression
/// whose golden failed any grade in its main-stability window was already
/// flaking on main, so the call is withheld and the task reads unstable
/// instead: the gate refuses a regression its baseline sample cannot prove.
fn verdict(view: &Value, rows: &[Row], baseline: &str, sha: &str) -> (&'static str, String) {
    let names = |key: &str, keep: &dyn Fn(&Value) -> bool| compare_names(view, key, keep);
    let (regressed, unstable): (Vec<String>, Vec<String>) = names("regressions", &|_| true)
        .into_iter()
        .partition(|task| {
            let (passes, grades) = main_stability(rows, baseline, task);
            grades > 0 && passes == grades
        });
    if !regressed.is_empty() {
        let mut text = format!(
            "regressed over {REPEATS} runs: {}. Fix it or push a new head.",
            regressed.join(", ")
        );
        if !unstable.is_empty() {
            text += &format!("; withheld as unstable on main: {}", unstable.join(", "));
        }
        return ("failure", text);
    }
    let missing = names("errors", &|r| {
        r["b"] == "error" && r["a_grades"].as_u64().unwrap_or(0) > 0
    });
    if !missing.is_empty() {
        return ("failure", no_result(sha, &missing.join(", ")));
    }
    let flaky = names("now_flaky", &|_| true);
    let unmeasured = names("errors", &|_| true);
    let mut text = format!("0 regressed, {} now flaky", flaky.len());
    if !flaky.is_empty() {
        text += &format!(": {}", flaky.join(", "));
    }
    for task in &unstable {
        let (passes, grades) = main_stability(rows, baseline, task);
        text += &format!(
            "; {task} unstable on main ({passes}/{grades} under the {grades}/{grades} stability bar)"
        );
    }
    if !unmeasured.is_empty() {
        text += &format!("; {} with no baseline", unmeasured.len());
    }
    ("success", text)
}

/// The remedy leads and the machine label rides inside it: the record lives
/// on the machine whose daemon composed this text, and every other machine
/// reads it through the merge check. The host is capped at 12 characters so
/// the 140-character status cut still leaves the cohort prefix visible; that
/// prefix is the contract a_head_run_with_no_rows_and_a_seated_baseline_
/// reads_red_not_pending pins, and "no result" was prose the state field
/// already carried.
fn no_result(sha: &str, cause: &str) -> String {
    let host: String = crate::name_ledger::host_label().chars().take(12).collect();
    format!(
        "Clear on {host}: fno-agent evals gate-retry {}: {cause}",
        short(sha)
    )
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// The clause a status line gains when the head's bank carried files this
/// binary could not read, so a green verdict names what it did not grade.
fn skip_suffix(skipped: &[String]) -> String {
    if skipped.is_empty() {
        return String::new();
    }
    format!("; unread bank task(s) skipped: {}", skipped.join(", "))
}

fn post_status(p: &Paths, d: &Deps, slug: &str, sha: &str, state: &str, text: &str) -> bool {
    let endpoint = format!("repos/{slug}/statuses/{sha}");
    let cut: String = text.chars().take(DESCRIPTION_MAX).collect();
    let (state_arg, context, description) = (
        format!("state={state}"),
        format!("context={CONTEXT}"),
        format!("description={cut}"),
    );
    (d.run)(
        &[
            "gh",
            "api",
            "--method",
            "POST",
            &endpoint,
            "-f",
            &state_arg,
            "-f",
            &context,
            "-f",
            &description,
        ],
        p.repo,
    )
    .is_some_and(|r| r.ok)
}

fn open_prs(p: &Paths, d: &Deps, slug: &str) -> Option<Vec<Pr>> {
    let endpoint = format!("repos/{slug}/pulls?state=open&per_page=100");
    // The listing repeats every tick, so it rides the ETag door through the
    // same DepsProbe lift the files walk takes; `route` answers None for
    // any argv the door does not serve, and the seam spawns plain.
    let (ok, stdout, _) = DepsProbe { run: d.run }
        .run_gh(p.repo, &["api".to_string(), endpoint.clone()])
        .ok()?;
    if !ok {
        return None;
    }
    let rows: Vec<Value> = serde_json::from_str(&stdout).ok()?;
    let mut prs: Vec<Pr> = rows
        .iter()
        // A fork's head would run its own hooks and skills on this machine.
        .filter(|r| r.pointer("/head/repo/full_name").and_then(Value::as_str) == Some(slug))
        .filter_map(|r| {
            Some(Pr {
                number: r.get("number")?.as_u64()?,
                sha: r.pointer("/head/sha")?.as_str()?.to_string(),
                armed: r.get("auto_merge").is_some_and(|v| !v.is_null()),
            })
        })
        .collect();
    prs.sort_by_key(|pr| pr.number);
    Some(prs)
}

/// Disarms every queue-armed PR whose head's gate reads red, pending, or
/// missing at a gated head. GitHub enforces only the ruleset's required
/// checks (main requires one, stacked-base-guard), so an armed PR merges
/// past a gate the queue never waits on: a green-checked PR landed 87
/// seconds after its gate went red. The tick posts the status, then this
/// sweep pulls the armed PR out of the queue; the worker's own merge door
/// re-lands it when the gate settles. One line per disarm, into the tick
/// note; a failed disarm retries next tick.
fn disarm_sweep(p: &Paths, d: &Deps, slug: &str, prs: &[Pr]) -> Vec<String> {
    let mut notes = Vec::new();
    for pr in prs.iter().filter(|pr| pr.armed) {
        let Some(word) = gate_word_at(p, d, slug, pr) else {
            continue;
        };
        let argv = [
            "gh",
            "pr",
            "merge",
            &pr.number.to_string(),
            "--disable-auto",
        ];
        let ok = (d.run)(&argv, p.repo).is_some_and(|r| r.ok);
        notes.push(format!(
            "disarmed pr {} at {} ({word}, {})",
            pr.number,
            short(&pr.sha),
            if ok {
                "queue removed"
            } else {
                "gh refused; retries next tick"
            }
        ));
    }
    notes
}

/// The gate's word at an armed PR's head, from the live combined status:
/// FAILURE/ERROR reads red, PENDING reads pending, and an absent context
/// reads missing only on a head that owes a status (the same fail-open
/// probe the merge door holds on). None leaves the arm alone.
fn gate_word_at(p: &Paths, d: &Deps, slug: &str, pr: &Pr) -> Option<&'static str> {
    let endpoint = format!("repos/{slug}/commits/{}/status", pr.sha);
    let (ok, stdout, _) = DepsProbe { run: d.run }
        .run_gh(p.repo, &["api".to_string(), endpoint])
        .ok()?;
    if !ok {
        return None;
    }
    let status: Value = serde_json::from_str(&stdout).ok()?;
    // The REST status states are GitHub's own lowercase words; the door
    // uppercases every state read, and the arms below speak the same
    // uppercase words.
    let state = status
        .get("statuses")?
        .as_array()?
        .iter()
        .find(|s| s.get("context").and_then(Value::as_str) == Some(CONTEXT))
        .and_then(|s| s.get("state"))
        .and_then(Value::as_str)
        .map(str::to_uppercase);
    match state.as_deref() {
        Some("FAILURE") | Some("ERROR") => return Some("red"),
        Some("PENDING") => return Some("pending"),
        // A settled-green gate keeps its arm; only a genuinely absent
        // context falls through to the missing check.
        Some(_) => return None,
        None => {}
    }
    // Absent context: hold only when the head actually owes a status, so an
    // ungated diff (the SKIP disposition) never pulls its PR out of the queue.
    let probe = DepsProbe { run: d.run };
    let files = crate::pr_status::lists::pr_file_paths(&probe, p.repo, slug, pr.number).ok()?;
    head_owes_status(p.repo, p.history, &files).then_some("missing")
}

/// Lifts the evals gate's RunProbe seam onto the shared GhProbe shape
/// pr_file_paths takes: cwd passes through, argv converts, None (a spawn
/// that could not run at all) reads as a failed call.
struct DepsProbe<'a> {
    run: RunProbe<'a>,
}

impl crate::pr_status_facts::GhProbe for DepsProbe<'_> {
    fn run_gh(&self, cwd: &Path, args: &[String]) -> Result<(bool, String, String), String> {
        // The tick repeats these reads, so a door-eligible GET routes
        // through the ETag door before the seam lift spawns plain.
        if let Some(answer) = crate::gh_etag::route(args, cwd, &|spawn_args: &[&str]| {
            let mut refs: Vec<&str> = Vec::with_capacity(spawn_args.len() + 1);
            refs.push("gh");
            refs.extend(spawn_args.iter().map(|s| *s));
            match (self.run)(&refs, cwd) {
                Some(r) => Ok((r.ok, r.stdout.into_bytes(), r.stderr)),
                None => Err("gh spawn failed".to_string()),
            }
        }) {
            return answer;
        }
        // GhProbe args carry no program word (RealGhProbe adds gh); the
        // RunProbe seam sees the full argv, so restore the head it drops.
        let mut refs: Vec<&str> = Vec::with_capacity(args.len() + 1);
        refs.push("gh");
        refs.extend(args.iter().map(String::as_str));
        match (self.run)(&refs, cwd) {
            Some(r) => Ok((r.ok, r.stdout.clone(), r.stderr.clone())),
            None => Err("gh spawn failed".to_string()),
        }
    }
}

fn is_covered(file: &str, covers: &[String]) -> bool {
    covers.iter().any(|c| file.starts_with(c.as_str()))
}

/// The `covers:` prefixes of main's bank, read once per pass. The map is the
/// bank's contract at main, so a head that edits it also touches `evals/bank/`.
fn main_covers(p: &Paths) -> Vec<String> {
    crate::evals::bank::discover_bank(&ref_bank(p, "main"))
        .unwrap_or_default()
        .into_iter()
        .flat_map(|t| t.covers)
        .collect()
}

/// The merge door's expectation answer: does this head owe an evals/gate
/// status? The same map the tick reads decides it - the five gated prefixes,
/// or a `covers:` prefix of main's bank - and the gate owes one as soon as
/// gate state exists, because a head now grades on its own pass rate even
/// before the first main baseline is seated. A machine with no gate state at
/// all reads as first install, so a merge from a non-daemon machine keeps
/// today's pass. Fail-open by construction: an unread bank answers an empty
/// map, a missing state answers no gate.
pub(crate) fn head_owes_status(repo: &Path, history: &Path, files: &[String]) -> bool {
    let dir = state_dir(history);
    let readable = std::fs::read_to_string(dir.join("state.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<State>(&t).ok())
        .is_some();
    if !readable {
        return false;
    }
    let ref_bank = dir.join("ref-main").join("evals").join("bank");
    let bank = if ref_bank.is_dir() {
        ref_bank
    } else {
        repo.join("evals").join("bank")
    };
    let covers = crate::evals::bank::discover_bank(&bank)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|t| t.covers)
        .collect::<Vec<_>>();
    touches_gated_path(&files.iter().map(String::as_str).collect::<Vec<_>>())
        || files.iter().any(|f| is_covered(f, &covers))
}

/// A head is gated by a skill, agent, hook, command or bank change, or by a
/// change some task's `covers:` names. None when the file read failed.
fn head_is_gated(p: &Paths, d: &Deps, slug: &str, pr: &Pr, covers: &[String]) -> Option<bool> {
    let probe = DepsProbe { run: d.run };
    let files = crate::pr_status::lists::pr_file_paths(&probe, &p.repo, slug, pr.number).ok()?;
    let gated = touches_gated_path(&files.iter().map(String::as_str).collect::<Vec<_>>());
    Some(gated || files.iter().any(|f| is_covered(f, covers)))
}

fn fetch(p: &Paths, d: &Deps, refspec: &str) -> bool {
    (d.slot_run)(&["git", "fetch", "--quiet", "origin", refspec], p.repo).is_some_and(|r| r.ok)
}

const REF_LOG: &str = "ref-checkout.log";

/// Slot plumbing fails silently into `None` at the caller; a line in this log
/// keeps the next wedge diagnosable from the state dir alone.
fn log_ref_failure(p: &Paths, d: &Deps, line: &str) {
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p.state_dir.join(REF_LOG))
    else {
        return;
    };
    let _ = writeln!(f, "[{}] {}", d.now.to_rfc3339(), line);
}

/// True when the repo can resolve `sha` as a commit.
fn commit_present(p: &Paths, d: &Deps, sha: &str) -> bool {
    let spec = format!("{sha}^{{commit}}");
    (d.slot_run)(&["git", "cat-file", "-e", &spec], p.repo).is_some_and(|r| r.ok)
}

/// The checkout of `sha` the gate reads the bank at: a detached worktree
/// under the state dir, one fixed slot per leg, reused when the slot already
/// sits at that sha. The repo the daemon runs from can sit behind the ref,
/// and a tag read from its working tree misses a golden the ref added. A sha
/// the repo has never fetched (a head pushed from another machine) is fetched
/// from `refspec` before the add. None on any plumbing failure; callers then
/// read the checkout's own bank, which is the behavior this replaces.
///
/// One owner: the swap holds an exclusive flock on `ref-<slot>.lock`, so two
/// ticks cannot interleave a remove with an add, and a tick that finds the
/// lock held skips the slot for its pass. An add a killed tick left mid-write
/// locks the slot "initializing", so the remove takes a second force: it
/// overrides that lock instead of failing here on every later tick.
fn ref_checkout(
    p: &Paths,
    d: &Deps,
    slot: &str,
    sha: &str,
    refspec: Option<&str>,
) -> Option<PathBuf> {
    let dir = p.state_dir.join(format!("ref-{slot}"));
    let bank = dir.join("evals").join("bank");
    let dir_str = dir.to_string_lossy().into_owned();
    let _ = std::fs::create_dir_all(&p.state_dir);
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p.state_dir.join(format!("ref-{slot}.lock")))
        .ok()?;
    // NB: no blocking wait. A holder wedged mid-swap would stall the whole
    // pass; skipping hands the slot to the next tick instead.
    let locked = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if locked != 0 {
        return None;
    }
    if bank.is_dir()
        && (d.run)(&["git", "-C", &dir_str, "rev-parse", "HEAD"], p.repo)
            .is_some_and(|r| r.ok && r.stdout.trim() == sha)
    {
        return Some(dir);
    }
    // Double force: git holds an `initializing` lock on the worktree it
    // builds and drops it when the add lands; an add killed midway leaves
    // the lock, and a locked slot refuses a single-force remove, so every
    // later rebuild failed with "no checkout". The gate owns its slots. The
    // slot calls ride the 10-minute bound: the 30-second probe kill was what
    // murdered the adds mid-flight and leaked the lock.
    let _ = (d.slot_run)(
        &["git", "worktree", "remove", "--force", "--force", &dir_str],
        p.repo,
    );
    (d.slot_run)(&["git", "worktree", "prune"], p.repo);
    // Both legs fetch the ref they grade before this point; the guard keeps a
    // sha only GitHub knows from failing the add anyway.
    if !commit_present(p, d, sha) {
        if let Some(refspec) = refspec {
            if !fetch(p, d, refspec) {
                log_ref_failure(p, d, &format!("fetch {refspec} failed for {sha}"));
            }
        }
    }
    let added = (d.slot_run)(
        &["git", "worktree", "add", "--detach", &dir_str, sha],
        p.repo,
    );
    match &added {
        Some(r) if !r.ok => log_ref_failure(
            p,
            d,
            &format!("worktree add {slot} at {}: {}", sha, r.stderr.trim()),
        ),
        None => log_ref_failure(p, d, &format!("worktree add {slot} at {sha}: spawn failed")),
        _ => {}
    }
    added.filter(|r| r.ok).map(|_| dir)
}

fn run_argv(
    p: &Paths,
    selector: (&str, &str),
    workers: u32,
    lane: &str,
    cohort: &str,
    sha: &str,
    bank: Option<&PathBuf>,
) -> Vec<String> {
    let mut argv: Vec<String> = vec![
        p.fno_bin.into(),
        "doctor".into(),
        "evals".into(),
        "run".into(),
    ];
    for (flag, value) in [
        (selector.0, selector.1),
        ("--repeat", &REPEATS.to_string()),
        ("--workers", &workers.to_string()),
        ("--lane", lane),
        ("--cohort", cohort),
        ("--variant", "v1"),
        ("--ref", sha),
    ] {
        argv.push(flag.into());
        argv.push(value.into());
    }
    if let Some(bank) = bank {
        argv.push("--bank".into());
        argv.push(bank.to_string_lossy().into_owned());
    }
    argv.push("-y".into());
    argv
}

/// Builds the ref's `fno-agent` pair into a target dir that outlives the ref
/// slot, so a repeat build is incremental, then runs the rest of argv with the
/// grader pointed at it. `set -e`: a failed build runs nothing and grades nothing.
const BUILD_SCRIPT: &str = r#"set -e
root=$1; shift
cargo build --quiet --manifest-path "$root/crates/fno-agent/Cargo.toml" --bins
FNO_EVALS_HEAD_BIN="$CARGO_TARGET_DIR/debug" exec "$@""#;

/// `argv` behind a build of the checkout `root`. The build runs inside the
/// detached run, so the tick still never waits on it.
/// The cargo doors append a row to the slot's receipt when a signal stops
/// this build at admission.
fn with_build(p: &Paths, slot: &str, root: &Path, argv: Vec<String>) -> Vec<String> {
    let target = p.state_dir.join(format!("target-{slot}"));
    let receipt = receipt_path(p, slot);
    let mut wrapped: Vec<String> = vec![
        "env".into(),
        format!("CARGO_TARGET_DIR={}", target.display()),
        format!(
            "{}={}",
            crate::test_run::ADMISSION_RECEIPT_ENV,
            receipt.display()
        ),
        "sh".into(),
        "-c".into(),
        BUILD_SCRIPT.into(),
        "gate-build".into(),
        root.to_string_lossy().into_owned(),
    ];
    wrapped.extend(argv);
    wrapped
}

fn receipt_path(p: &Paths, slot: &str) -> PathBuf {
    p.state_dir.join(format!("admission-{slot}.jsonl"))
}

/// Why this launch's build measured nothing, when a cargo door's receipt
/// proves a signal stopped it at admission in the slot's own checkout. A
/// compiler error in the log outranks the receipt, and a missing,
/// unreadable or foreign receipt is no stop: a bare SIGTERM proves nothing.
fn build_stopped(p: &Paths, slot: &str, log: &str) -> Option<String> {
    let root = checkout_of(&ref_bank(p, slot)).and_then(|r| std::fs::canonicalize(r).ok())?;
    let text = std::fs::read_to_string(receipt_path(p, slot)).ok()?;
    let row = text
        .lines()
        .filter_map(|l| serde_json::from_str::<AdmissionReceipt>(l).ok())
        .find(|r| Path::new(&r.worktree) == root.as_path())?;
    let log_text = std::fs::read_to_string(p.state_dir.join(log)).unwrap_or_default();
    if log_text.lines().any(|l| l.starts_with("error[E")) {
        return None;
    }
    Some(format!(
        "build stopped at cargo admission ({} wait, signal {})",
        row.wait, row.signal
    ))
}

/// One row the cargo doors append to the admission receipt.
#[derive(Deserialize)]
struct AdmissionReceipt {
    worktree: String,
    wait: String,
    signal: i32,
}

/// Tasks whose worker the machine refused at least once and that hold fewer
/// than [`REPEATS`] grades: their sample is incomplete, not failed.
fn short_tasks(p: &Paths, cohort: &str, tasks: &[String]) -> Vec<String> {
    let rows = read_rows(&p.history.to_string_lossy(), None, None);
    tasks
        .iter()
        .filter(|task| {
            let mine = || {
                rows.iter()
                    .filter(|r| r.experiment_id.as_deref() == Some(cohort) && r.task_id == **task)
            };
            mine().any(|r| r.raw_str("status") == Some("unavailable"))
                && mine().filter(|r| crate::evals_trend::is_scored(r)).count() < REPEATS
        })
        .cloned()
        .collect()
}

fn short_cause(short: &[String]) -> Option<String> {
    (!short.is_empty()).then(|| {
        format!(
            "has unavailable attempts and under {REPEATS} grades for {}",
            short.join(", ")
        )
    })
}

/// The checkout a bank dir sits in: `<root>/evals/bank`.
fn checkout_of(bank: &Path) -> Option<&Path> {
    bank.parent()?.parent()
}

/// TOML writes the budget as a float or an integer; a string read alone missed both.
pub(crate) fn config_daily_usd(repo: &Path) -> f64 {
    match crate::agents_config::config_value_deep(repo, &["evals", "gate", "daily_usd"]) {
        Some(toml::Value::Float(f)) => f,
        Some(toml::Value::Integer(i)) => i as f64,
        Some(toml::Value::String(v)) => v.trim().parse().unwrap_or(DEFAULT_DAILY_USD),
        _ => DEFAULT_DAILY_USD,
    }
}

/// The USD price of one attempt on `lane`, read from the
/// `[evals.gate.lane_usd]` table (a float, an integer, or a numeric string).
/// A lane the table does not name prices at zero. The fleet rides flat
/// coding plans, where an attempt's marginal cost is nothing. The daily cap
/// binds only lanes a price names. A named price that cannot parse reads as
/// always over budget.
pub(crate) fn lane_attempt_usd(repo: &Path, lane: &str) -> f64 {
    let Some(price) = crate::agents_config::config_value_deep(repo, &["evals", "gate", "lane_usd"])
        .and_then(|table| table.get(lane).cloned())
    else {
        return 0.0;
    };
    match price {
        toml::Value::Float(f) => f,
        toml::Value::Integer(i) => i as f64,
        // A named price that cannot parse is a config bug: read it as always
        // over budget, so the hold names the key instead of silently
        // disabling the cap for that lane.
        toml::Value::String(s) => s.trim().parse().unwrap_or(f64::INFINITY),
        _ => f64::INFINITY,
    }
}

pub(crate) fn config_lane(repo: &Path) -> String {
    crate::paths_cli::cfg_str(repo, &["evals", "gate", "lane"])
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_LANE.to_string())
}

/// The worker seat keeps `evals.gate.lane`. The lead seat runs the first lane
/// leads are routed to, so the gate grades the seat the user corrects.
fn seat_lane(repo: &Path, seat: &Seat) -> Result<String, String> {
    if seat.name != LEAD.name {
        return Ok(config_lane(repo));
    }
    crate::agents_config::config_value_deep(repo, &["agents", "profiles", "role", "lanes"])
        .as_ref()
        .and_then(toml::Value::as_array)
        .and_then(|lanes| lanes.first())
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|lane| !lane.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "no lead lane: agents.profiles.role.lanes has no first lane".into())
}

/// Compare a run to the baseline, over `tasks` when named. A head run covers
/// only the gate goldens, and a golden it did not select is no missing result.
fn compare(
    bank: &Path,
    history: &Path,
    a: &str,
    b: &str,
    tasks: Option<&[String]>,
) -> Result<Value, String> {
    let mut rows = read_rows(&history.to_string_lossy(), None, None);
    if let Some(tasks) = tasks {
        rows.retain(|r| tasks.contains(&r.task_id));
        // A stale baseline holds no rows for the kept tasks (its own main run
        // can fail on a wedged slot). fold errors on an empty side, so the
        // unmeasured view verdict() passes is folded here instead. A task
        // whose head rows exist but score nothing stays red: a lane that
        // scores nothing is no result.
        if !rows.iter().any(|r| r.experiment_id.as_deref() == Some(a)) {
            return Ok(serde_json::json!({
                "regressions": [],
                "now_flaky": [],
                "errors": tasks
                    .iter()
                    .map(|t| serde_json::json!({"task": t, "b": "graded", "a_grades": 0}))
                    .collect::<Vec<_>>(),
            }));
        }
    }
    // An unreadable catalog proves nothing unproved, so a regression stays red.
    let unproved = crate::evals::failure_types::unproved_tasks(bank).unwrap_or_default();
    crate::evals_compare::fold(&rows, a, b, REPEATS, &unproved)
}

/// The bank the compares read: the ref slot's copy when one exists, else the checkout's.
fn ref_bank(p: &Paths, slot: &str) -> PathBuf {
    let bank = p
        .state_dir
        .join(format!("ref-{slot}"))
        .join("evals")
        .join("bank");
    if bank.is_dir() {
        bank
    } else {
        p.repo.join("evals").join("bank")
    }
}

/// The exited main run, graded under the settle lock: whichever driver - the
/// tick's gate pass or the daemon's minute settle - takes the lock grades it,
/// and the other re-reads state and finds nothing. `None` reads "still
/// running, or settled by the other grader just now".
fn settle_main_run(p: &Paths, d: &Deps, state: &mut State) -> Option<String> {
    let Some(run) = state.main_run.clone() else {
        return None;
    };
    let alive = (d.alive)(run.pid);
    if alive && d.now.timestamp() - run.started <= MAIN_LIMIT_S {
        return None;
    }
    let _lock = SettleLock::acquire_or_sync(&p.state_dir, state)?;
    let Some(run) = state.main_run.clone() else {
        return None;
    };
    let alive = (d.alive)(run.pid);
    if alive && d.now.timestamp() - run.started <= MAIN_LIMIT_S {
        return None;
    }
    if alive {
        (d.kill)(run.pid);
    }
    state.main_run = None;
    let seat = if run.seat == LEAD.name {
        &LEAD
    } else {
        &WORKER
    };
    let note = finish_main(p, d, state, seat, &run.cohort);
    // Same self-persistence as the head settle: the minute arm has no
    // trailing save, and an unpersisted grade would repeat.
    save_state(&p.state_dir, state);
    Some(note)
}

fn main_leg(p: &Paths, d: &Deps, state: &mut State, can_launch: bool, daily_usd: f64) -> String {
    if let Some(run) = state.main_run.clone() {
        let over = d.now.timestamp() - run.started > MAIN_LIMIT_S;
        let alive = (d.alive)(run.pid);
        if alive && !over {
            return format!("main {} running", run.cohort);
        }
        return settle_main_run(p, d, state)
            .unwrap_or_else(|| format!("main {} running", run.cohort));
    }
    let day = format!(
        "gate-main-{}-{}",
        d.now.format("%Y-%m-%d"),
        route_hash(p.repo)
    );
    let mut notes = Vec::new();
    for seat in SEATS {
        let (note, settled) = main_seat(p, d, state, seat, &day, can_launch, daily_usd);
        notes.push(note);
        // The next seat waits until this one is settled for now.
        if !settled {
            break;
        }
    }
    notes.join(", ")
}

/// One seat's main run. The flag reads true when the seat is settled for now,
/// so the next seat may go.
fn main_seat(
    p: &Paths,
    d: &Deps,
    state: &mut State,
    seat: &Seat,
    day: &str,
    can_launch: bool,
    daily_usd: f64,
) -> (String, bool) {
    let cohort = format!("{day}{}", seat.suffix);
    let s = state.seat(seat);
    let mut fallback = false;
    if s.admission_retry.is_some_and(|at| d.now.timestamp() < at) {
        return (
            format!("main {cohort} waits to retry after an admission stop"),
            false,
        );
    }
    if s.main_tried.as_deref() == Some(cohort.as_str()) {
        match s.main_failure.as_ref().filter(|f| f.cohort == cohort) {
            None => return (format!("main {cohort} tried"), true),
            Some(f) if f.tries >= MAIN_MAX_TRIES => {
                if s.fallback_tried.as_deref() == Some(cohort.as_str()) {
                    let note =
                        format!("main {cohort} gave up after {} tries: {}", f.tries, f.cause);
                    return (note, true);
                }
                // A config cause (no lead lane, bank unread) is no lane outage.
                if !f.cause.starts_with("wrote no grade") {
                    let note =
                        format!("main {cohort} gave up after {} tries: {}", f.tries, f.cause);
                    return (note, true);
                }
                fallback = true;
            }
            Some(f) if d.now.timestamp() < f.next_try => {
                return (format!("main {cohort} waits to retry: {}", f.cause), true);
            }
            Some(_) => {}
        }
    }
    if !can_launch {
        return ("main held by the spawn gate".into(), false);
    }
    let lane = if fallback {
        FALLBACK_LANE.to_string()
    } else {
        match seat_lane(p.repo, seat) {
            Ok(lane) => lane,
            Err(cause) => return (main_failed(d, state, seat, &cohort, cause), false),
        }
    };
    let rows = history_rows(p.history);
    let price = |l: &str| lane_attempt_usd(p.repo, l);
    let spent = spent_today(&rows, d.now, &price);
    if spent > daily_usd {
        let note = format!("main {cohort} held: {spent:.2} USD today is over the daily budget");
        return (note, false);
    }
    // Resolve before the launch: an undeclared worker pick moves to the
    // fallback seat, and a fallback that also refuses fails the seat without
    // a doomed launch. The lead seat prices its own pick and never reroutes.
    let lane = match launch_lane(
        p.repo,
        &lane,
        fallback,
        seat.name != LEAD.name,
        d.now,
        d.room,
    ) {
        Ok(lane) => lane,
        Err(cause) => return (main_failed(d, state, seat, &cohort, cause), false),
    };
    let run_cohort = if fallback {
        format!("{cohort}{FALLBACK_SUFFIX}")
    } else {
        cohort.clone()
    };
    if !fetch(p, d, "main") {
        return ("main fetch failed".into(), false);
    }
    let Some(sha) = (d.run)(&["git", "rev-parse", "FETCH_HEAD"], p.repo)
        .filter(|r| r.ok)
        .map(|r| r.stdout.trim().to_string())
    else {
        return ("main rev unread".into(), false);
    };
    // The golden set is read at the sha the run grades, not at the checkout.
    let arg_bank =
        ref_checkout(p, d, "main", &sha, Some("main")).map(|root| root.join("evals").join("bank"));
    let bank_dir = arg_bank
        .clone()
        .unwrap_or_else(|| p.repo.join("evals").join("bank"));
    let selected = match crate::evals::bank::discover_bank(&bank_dir) {
        Ok(tasks) => tasks
            .into_iter()
            .filter(|t| t.tags.iter().any(|tag| tag == seat.tag) && !t.is_demoted())
            .collect::<Vec<_>>(),
        // No launch on an unread bank: the retry loop carries the cause.
        Err(e) => {
            let cause = format!("bank unread at the ref: {}", e.0);
            return (main_failed(d, state, seat, &cohort, cause), false);
        }
    };
    if selected.is_empty() {
        state.seat(seat).main_tried = Some(cohort.clone());
        return (format!("main {cohort} has no {} task", seat.tag), true);
    }
    // A grade-only task starts no worker and costs nothing.
    let workers = selected.iter().filter(|t| t.prompt.is_some()).count();
    let cost = (workers * REPEATS) as f64 * lane_attempt_usd(p.repo, &lane);
    if spent + cost > daily_usd {
        let note = format!("main {cohort} held: {cost:.2} USD over the daily budget");
        return (note, false);
    }
    let mut argv = run_argv(
        p,
        ("--tag", seat.tag),
        MAIN_WORKERS,
        &lane,
        &run_cohort,
        &sha,
        arg_bank.as_ref(),
    );
    // The baseline of a CLI golden must grade main's own build, never the deployed one.
    if selected.iter().any(|t| !t.covers.is_empty()) {
        let Some(root) = arg_bank.as_deref().and_then(checkout_of) else {
            let cause = "no checkout of the ref to build".to_string();
            return (main_failed(d, state, seat, &cohort, cause), false);
        };
        argv = with_build(p, "main", root, argv);
    }
    if fallback {
        state.seat(seat).fallback_tried = Some(cohort.clone());
    } else {
        state.seat(seat).main_tried = Some(cohort.clone());
    }
    // Emptied at every launch, build or not, so no receipt outlives its run.
    let _ = std::fs::remove_file(receipt_path(p, "main"));
    match (d.spawn)(&argv, p.repo, &p.state_dir.join(MAIN_LOG)) {
        Ok(pid) => {
            state.main_run = Some(MainRun {
                cohort: run_cohort.clone(),
                pid,
                started: d.now.timestamp(),
                seat: seat.name.into(),
            });
            // Saved at once: a tick killed here must not launch a second run.
            save_state(&p.state_dir, state);
            (format!("main {run_cohort} launched on {lane}"), false)
        }
        Err(e) => {
            let cause = format!("launch failed: {e}");
            (main_failed(d, state, seat, &cohort, cause), false)
        }
    }
}

/// Marks the cohort tried too, so the retry wait and the cap also hold for a
/// failure that came before the launch.
fn main_failed(d: &Deps, state: &mut State, seat: &Seat, cohort: &str, cause: String) -> String {
    let s = state.seat(seat);
    let earlier = s
        .main_failure
        .as_ref()
        .filter(|f| f.cohort == cohort)
        .map_or(0, |f| f.tries);
    let note = format!("main {cohort} {cause}");
    s.main_tried = Some(cohort.to_string());
    s.main_failure = Some(MainFailure {
        cohort: cohort.to_string(),
        tries: earlier + 1,
        next_try: d.now.timestamp() + MAIN_RETRY_S,
        cause,
    });
    note
}

/// A main run whose build admission stopped measured nothing about the bank:
/// the cohort stays due and spends no try or fallback. It relaunches after [`ADMISSION_RETRY_S`], and the brake hold at
/// launch keeps it parked while the brake holds.
fn admission_wait(d: &Deps, state: &mut State, seat: &Seat, cohort: &str, cause: String) -> String {
    let s = state.seat(seat);
    if let Some(day) = cohort.strip_suffix(FALLBACK_SUFFIX) {
        if s.fallback_tried.as_deref() == Some(day) {
            s.fallback_tried = None;
        }
    } else if s.main_failure.as_ref().is_none_or(|f| f.cohort != cohort) {
        s.main_tried = None;
    }
    s.admission_retry = Some(d.now.timestamp() + ADMISSION_RETRY_S);
    format!("main {cohort} {cause}; it retries without spending a try")
}

/// The last line a run printed, which names why a run that wrote no grade quit.
fn log_tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let last = text.lines().rev().find(|l| !l.trim().is_empty());
    last.unwrap_or("the run printed nothing")
        .chars()
        .take(CAUSE_MAX)
        .collect()
}

/// True when the evals tree (bank, fixtures, runner) differs between any bank
/// rev the older cohort ran at and any the newer one did. A compare across such
/// a change measures the harder bank, not the pipeline. Only a git diff that
/// exits 1 counts: a rev git cannot read leaves the compare as it was.
fn bank_moved(p: &Paths, d: &Deps, rows: &[Value], older: &str, newer: &str) -> bool {
    let revs = |cohort: &str| -> BTreeSet<String> {
        rows.iter()
            .filter(|r| row_cohort(r) == cohort)
            .filter_map(|r| r["bank_rev"].as_str())
            .map(str::to_string)
            .collect()
    };
    let new_revs = revs(newer);
    revs(older).iter().any(|old| {
        new_revs.iter().any(|new| {
            old != new
                && (d.run)(
                    &[
                        "git",
                        "diff",
                        "--quiet",
                        old,
                        new,
                        "--",
                        "evals",
                        "crates/fno-agent/src/eval/evals",
                    ],
                    p.repo,
                )
                .is_some_and(|r| r.code == Some(1))
        })
    })
}

/// A cohort with no grade is no baseline. A real one is compared to the one
/// before, and that compare is the number the bank exists to print. When the
/// bank changed between the two, the new cohort starts a fresh baseline and no
/// compare runs: every golden the harder bank fails would file a regression.
fn finish_main(p: &Paths, d: &Deps, state: &mut State, seat: &Seat, cohort: &str) -> String {
    let rows = read_rows(&p.history.to_string_lossy(), None, None);
    let graded: Vec<&crate::evals_trend::Row> = rows
        .iter()
        .filter(|r| r.experiment_id.as_deref() == Some(cohort) && crate::evals_trend::is_scored(r))
        .collect();
    if cohort.ends_with(FALLBACK_SUFFIX) {
        // A fallback lane measures a different seat: it is never a baseline.
        if graded.is_empty() {
            if let Some(cause) = build_stopped(p, "main", MAIN_LOG) {
                return admission_wait(d, state, seat, cohort, cause);
            }
        }
        let tail = log_tail(&p.state_dir.join(MAIN_LOG));
        return if !graded.is_empty() {
            format!("main {cohort} graded on the fallback lane; no baseline, no compare")
        } else {
            format!("main {cohort} wrote no grade: {tail}")
        };
    }
    // A main that did not grade every gate task is no baseline: a run that
    // died mid-cohort would otherwise hold the day and starve every head
    // whose tasks it lacks. The "wrote no grade" prefix keeps the same-day
    // retry and the fallback lane.
    let expected = crate::evals::bank::discover_bank_tolerant(&ref_bank(p, "main"))
        .ok()
        .map(|(tasks, _)| {
            tasks
                .iter()
                .filter(|t| t.tags.iter().any(|tag| tag == seat.tag) && !t.is_demoted())
                .map(|t| t.id.clone())
                .collect::<Vec<_>>()
        })
        .filter(|tasks| !tasks.is_empty());
    // A build admission stopped spends no try. A run whose workers were
    // refused is no baseline either, but it spends a try: a spawn failure
    // that never clears must not relaunch the cohort all day.
    if graded.is_empty() {
        if let Some(cause) = build_stopped(p, "main", MAIN_LOG) {
            return admission_wait(d, state, seat, cohort, cause);
        }
    }
    if let Some(cause) = short_cause(&short_tasks(p, cohort, expected.as_deref().unwrap_or(&[]))) {
        return main_failed(d, state, seat, cohort, format!("wrote no grade: {cause}"));
    }
    if let Some(expected) = expected {
        let graded_ids: BTreeSet<&str> = graded.iter().map(|r| r.task_id.as_str()).collect();
        let missing: Vec<&str> = expected
            .iter()
            .map(String::as_str)
            .filter(|t| !graded_ids.contains(t))
            .collect();
        if !missing.is_empty() {
            let tail = log_tail(&p.state_dir.join(MAIN_LOG));
            // The named list rides the note, so a big bank cannot bloat the
            // state: six names, then a count.
            let shown: Vec<&str> = missing.iter().take(6).copied().collect();
            let more = missing.len() - shown.len();
            let names = if more > 0 {
                format!("{} and {more} more", shown.join(", "))
            } else {
                shown.join(", ")
            };
            return main_failed(
                d,
                state,
                seat,
                cohort,
                format!(
                    "wrote no grade: {} of {} gate tasks (missing: {}): {}",
                    expected.len() - missing.len(),
                    expected.len(),
                    names,
                    tail
                ),
            );
        }
    } else if graded.is_empty() {
        // The bank is unread at settle, so completeness cannot be proven;
        // only an empty grade still fails.
        let tail = log_tail(&p.state_dir.join(MAIN_LOG));
        return main_failed(d, state, seat, cohort, format!("wrote no grade: {tail}"));
    }
    let s = state.seat(seat);
    s.main_failure = None;
    let previous = s.baseline.replace(cohort.to_string());
    let Some(previous) = previous else {
        return format!("main {cohort} is the first baseline");
    };
    if bank_moved(p, d, &history_rows(p.history), &previous, cohort) {
        return format!(
            "main {cohort}: the bank changed since {previous}; new baseline, no compare"
        );
    }
    let Ok(view) = compare(&ref_bank(p, "main"), p.history, &previous, cohort, None) else {
        return format!("main {cohort} compare failed");
    };
    let _ = std::fs::create_dir_all(&p.state_dir);
    let _ = std::fs::write(
        p.state_dir.join(format!("compare-{cohort}.json")),
        serde_json::to_string_pretty(&view).unwrap_or_default(),
    );
    let rows = read_rows(&p.history.to_string_lossy(), None, None);
    let (regressed, unstable): (Vec<String>, Vec<String>) =
        compare_names(&view, "regressions", &|_| true)
            .into_iter()
            .partition(|task| {
                let (passes, grades) = main_stability(&rows, &previous, task);
                grades > 0 && passes == grades
            });
    let failures: BTreeMap<String, String> = regressed
        .into_iter()
        .map(|t| (t, format!("always pass to always fail, {cohort}")))
        .collect();
    let failures: BTreeMap<String, crate::evals_arm::GradedFailure> = failures
        .into_iter()
        .map(|(task, reason)| {
            (
                task,
                crate::evals_arm::GradedFailure {
                    reason,
                    anchor: String::new(),
                },
            )
        })
        .collect();
    let count = failures.len();
    crate::evals_arm::file_failure_nodes(
        p.fno_bin,
        Some(p.repo),
        p.graph,
        failures,
        "The gate's main run",
    );
    if unstable.is_empty() {
        return format!("main {cohort}: {count} regressed against {previous}");
    }
    format!(
        "main {cohort}: {count} regressed against {previous}; withheld as unstable in {previous}: {}",
        unstable.join(", ")
    )
}

/// One enqueue: the disposition and the age the launch order reads. Every
/// QUEUED insert goes through here, so a re-queued head (a pending settle, a
/// gate-retry) rejoins at the back instead of keeping its old place.
fn queue_head(state: &mut State, sha: &str, at: i64) {
    state.heads.insert(sha.to_string(), QUEUED.into());
    state.queued_at.insert(sha.to_string(), at);
}

fn head_leg(
    p: &Paths,
    d: &Deps,
    state: &mut State,
    slug: &str,
    prs: &[Pr],
    can_launch: bool,
    daily_usd: f64,
) -> String {
    settle_head_run(p, d, state, slug, prs);
    let open: BTreeSet<&str> = prs.iter().map(|pr| pr.sha.as_str()).collect();
    state.heads.retain(|sha, _| open.contains(sha.as_str()));
    state.queued_at.retain(|sha, _| open.contains(sha.as_str()));
    let baseline = state.worker.baseline.clone();
    let covers = main_covers(p);
    let mut new_heads = 0;
    for pr in prs {
        if state.heads.contains_key(&pr.sha) {
            continue;
        }
        if new_heads == NEW_HEADS_PER_TICK {
            break;
        }
        new_heads += 1;
        match head_is_gated(p, d, slug, pr, &covers) {
            Some(true) => {
                post_status(
                    p,
                    d,
                    slug,
                    &pr.sha,
                    "pending",
                    "queued for the gate goldens",
                );
                queue_head(state, &pr.sha, d.now.timestamp());
            }
            Some(false) => {
                state.heads.insert(pr.sha.clone(), SKIP.into());
            }
            None => {}
        }
    }
    if state.head_run.is_some() {
        return "head run in flight".into();
    }
    if !can_launch {
        return "head held by the spawn gate".into();
    }
    let today = d.now.format("%Y-%m-%d").to_string();
    let due = |disposition: &String| {
        if disposition == QUEUED {
            return true;
        }
        // A budget refusal re-checks every tick: the hold names a price, and
        // no head waits for a new UTC day.
        disposition.starts_with(BUDGET_PREFIX)
    };
    // One launch loop per tick: a head the baseline cannot cover must not
    // hold the lane. Each due head is tried oldest queue first; a launch
    // ends the pass, and a head that skips or posts terminal lets the next
    // one go.
    let mut due_heads: Vec<&Pr> = prs
        .iter()
        .filter(|pr| state.heads.get(&pr.sha).is_some_and(|h| due(h)))
        .collect();
    // A head with no stamp queued under an older binary: it predates every
    // stamp this build could write, so it sorts oldest.
    due_heads.sort_by_key(|pr| state.queued_at.get(&pr.sha).copied().unwrap_or(i64::MIN));
    let mut note = "no head queued".to_string();
    for pr in due_heads {
        note = launch_head(
            p,
            d,
            state,
            slug,
            pr,
            baseline.as_deref(),
            daily_usd,
            &today,
        );
        if state.head_run.is_some() {
            return note;
        }
    }
    note
}

fn wrote_rows(p: &Paths, cohort: &str) -> bool {
    history_rows(p.history)
        .iter()
        .any(|r| row_cohort(r) == cohort)
}

/// True when the baseline cohort has grade rows for every selected task. The
/// compare folds rows to the run's tasks first, so a baseline that predates a
/// golden the head graded errs the compare against the head.
fn baseline_covers(rows: &[Value], baseline: &str, tasks: &[String]) -> bool {
    tasks.iter().all(|task| {
        rows.iter().any(|r| {
            row_cohort(r) == baseline
                && r.get("task_id").and_then(Value::as_str) == Some(task.as_str())
        })
    })
}

/// Grades the head cohort on its own pass rate: no covering baseline exists,
/// so nothing can regress. The settle has already requeued a task short of
/// grades for refused workers. A task every scored run fails is red, a task
/// with no scored row is no result, and everything else passes.
fn own_grade(p: &Paths, cohort: &str, tasks: &[String], sha: &str) -> (&'static str, String) {
    let rows = read_rows(&p.history.to_string_lossy(), None, None);
    let mine: Vec<&crate::evals_trend::Row> = rows
        .iter()
        .filter(|r| r.experiment_id.as_deref() == Some(cohort))
        .collect();
    let mut failing: Vec<&str> = Vec::new();
    let mut missing: Vec<&str> = Vec::new();
    let mut graded = 0usize;
    for task in tasks {
        let scored: Vec<&crate::evals_trend::Row> = mine
            .iter()
            .filter(|r| r.task_id == *task && crate::evals_trend::is_scored(r))
            .copied()
            .collect();
        if !scored.is_empty() {
            if scored.iter().all(|r| !r.pass) {
                failing.push(task.as_str());
            } else {
                graded += 1;
            }
        } else {
            missing.push(task.as_str());
        }
    }
    if !missing.is_empty() {
        return (
            "failure",
            no_result(sha, &format!("no grade: {}", missing.join(", "))),
        );
    }
    if !failing.is_empty() {
        return (
            "failure",
            format!(
                "always fails at this head over {REPEATS} runs: {}. Fix it or push a new head.",
                failing.join(", ")
            ),
        );
    }
    (
        "success",
        format!(
            "graded {} of {} on its own pass rate: 0 failed",
            graded,
            tasks.len()
        ),
    )
}

/// The in-flight head run: drop it when its head moved, read it when done.
fn settle_head_run(p: &Paths, d: &Deps, state: &mut State, slug: &str, prs: &[Pr]) {
    let Some(run) = state.head_run.clone() else {
        return;
    };
    let current = prs
        .iter()
        .any(|pr| pr.number == run.pr && pr.sha == run.sha);
    let alive = (d.alive)(run.pid);
    let over = alive && d.now.timestamp() - run.started > HEAD_LIMIT_S;
    // A run still in flight on a current head is nobody's settle; skip
    // before the lock so the minute sweep's cost is one probe.
    if current && alive && !over {
        return;
    }
    let Some(_lock) = SettleLock::acquire_or_sync(&p.state_dir, state) else {
        return;
    };
    // The state is fresh under the lock: the other grader may have settled
    // this run while this pass loaded it.
    let Some(run) = state.head_run.clone() else {
        return;
    };
    let current = prs
        .iter()
        .any(|pr| pr.number == run.pr && pr.sha == run.sha);
    let alive = (d.alive)(run.pid);
    if !current {
        if alive {
            (d.kill)(run.pid);
        }
        state.head_run = None;
        save_state(&p.state_dir, state);
        return;
    }
    // A run that exited is graded on its rows, however late the settle tick comes.
    let over = alive && d.now.timestamp() - run.started > HEAD_LIMIT_S;
    if alive && !over {
        return;
    }
    if alive {
        (d.kill)(run.pid);
    }
    let (status, text) = match (&state.worker.baseline, over) {
        (_, true) => (
            "failure",
            no_result(
                &run.sha,
                &format!(
                    "{}over the {}-minute limit",
                    if run.built { "build and run " } else { "" },
                    HEAD_LIMIT_S / 60
                ),
            ),
        ),
        // A run that wrote no row quit early: a failed build names itself in
        // the log, and a build admission stopped measured nothing.
        (_, false) if run.built && !wrote_rows(p, &run.cohort) => {
            match build_stopped(p, "head", HEAD_LOG) {
                Some(cause) => ("pending", format!("{cause}; the gate re-runs it")),
                None => (
                    "failure",
                    no_result(
                        &run.sha,
                        &format!("no grade: {}", log_tail(&p.state_dir.join(HEAD_LOG))),
                    ),
                ),
            }
        }
        (_, false) => {
            // Refused workers are the machine's gap, not the head's: a task
            // short of its grades reads pending, and the requeue re-runs the
            // head. A lane that scores nothing any other way (substituted)
            // stays red.
            if let Some(cause) = short_cause(&short_tasks(p, &run.cohort, &run.tasks)) {
                ("pending", format!("the run {cause}; the gate re-runs it"))
            } else {
                let rows = history_rows(p.history);
                match &state.worker.baseline {
                    Some(baseline) if baseline_covers(&rows, baseline, &run.tasks) => {
                        match compare(
                        &ref_bank(p, "head"),
                        p.history,
                        baseline,
                        &run.cohort,
                        Some(&run.tasks),
                    ) {
                        Ok(view) => {
                            // The unmeasured view compare folds for a baseline
                            // side that holds no rows for the kept tasks is a
                            // machine gap: pending, never green on an
                            // unmeasured grade.
                            let unmeasured =
                                view["regressions"].as_array().is_some_and(|r| r.is_empty())
                                    && view["errors"].as_array().is_some_and(|rows| {
                                        !rows.is_empty()
                                            && rows.iter().all(|r| {
                                                r.get("a_grades").and_then(Value::as_u64)
                                                    == Some(0)
                                            })
                                    });
                            if unmeasured {
                                (
                                    "pending",
                                    "waiting for a gate-main baseline that covers the tasks at this head"
                                        .to_string(),
                                )
                            } else {
                                let rows = read_rows(&p.history.to_string_lossy(), None, None);
                                verdict(&view, &rows, baseline, &run.sha)
                            }
                        }
                        // The covers read and the compare read the history at
                        // different instants; a drift between them requeues.
                        Err(_) if !baseline_covers(&history_rows(p.history), baseline, &run.tasks) => (
                            "pending",
                            "waiting for a gate-main baseline that covers the tasks at this head"
                                .to_string(),
                        ),
                        Err(e) => ("failure", no_result(&run.sha, &e)),
                    }
                    }
                    // No baseline, or one that cannot answer the selection:
                    // the head grades on its own pass rate, so no head waits
                    // forever.
                    _ => own_grade(p, &run.cohort, &run.tasks, &run.sha),
                }
            }
        }
    };
    let disposition = if status == "pending" { QUEUED } else { DONE };
    // A dropped POST keeps the run, so the next tick posts it. A terminal
    // post clears the run; a pending one requeues the head for the next tick.
    let skip_note = skip_suffix(&run.skipped);
    let text = format!("{text}{skip_note}");
    if post_status(p, d, slug, &run.sha, status, &text) {
        if disposition == QUEUED {
            queue_head(state, &run.sha, d.now.timestamp());
        } else {
            state.heads.insert(run.sha.clone(), disposition.to_string());
        }
        state.head_run = None;
        // The settle persists itself: the minute arm has no trailing save,
        // and an unpersisted settle would re-grade and re-post each minute.
        save_state(&p.state_dir, state);
    }
}

#[allow(clippy::too_many_arguments)]
fn launch_head(
    p: &Paths,
    d: &Deps,
    state: &mut State,
    slug: &str,
    pr: &Pr,
    baseline: Option<&str>,
    daily_usd: f64,
    today: &str,
) -> String {
    let refspec = format!("pull/{}/head", pr.number);
    if !fetch(p, d, &refspec) {
        return format!("head {} fetch failed", short(&pr.sha));
    }
    // The gate-tagged set is read at the head sha: the checkout can sit behind it.
    let arg_bank = ref_checkout(p, d, "head", &pr.sha, Some(&refspec))
        .map(|root| root.join("evals").join("bank"));
    let bank_dir = arg_bank
        .clone()
        .unwrap_or_else(|| p.repo.join("evals").join("bank"));
    let rows = history_rows(p.history);
    let slow = baseline.map(|b| slow_tasks(&rows, b)).unwrap_or_default();
    // An unreadable bank at the head is red, never green: a PR that broke
    // its bank file must not pass for want of tasks. A check kind newer
    // than this binary is the one exception: the readable tasks still run,
    // and the unread files are named in the pending post and the verdict.
    let (tasks, skipped) = match crate::evals::bank::discover_bank_tolerant(&bank_dir) {
        Ok((tasks, skipped)) => (tasks, skipped),
        Err(e) => {
            let text = no_result(&pr.sha, &format!("bank unread at the head: {}", e.0));
            if post_status(p, d, slug, &pr.sha, "failure", &text) {
                state.heads.insert(pr.sha.clone(), DONE.into());
            }
            return format!("head {} bank unread", short(&pr.sha));
        }
    };
    let mut finish = |status: &str, text: &str, disposition: String| {
        let text = format!("{text}{}", skip_suffix(&skipped));
        if post_status(p, d, slug, &pr.sha, status, &text) {
            state.heads.insert(pr.sha.clone(), disposition);
        }
    };
    let probe = DepsProbe { run: d.run };
    let Some(files) = crate::pr_status::lists::pr_file_paths(&probe, &p.repo, slug, pr.number).ok()
    else {
        return format!("head {} files unread", short(&pr.sha));
    };
    let tasks = gate_tasks(&tasks, &files, &pr.sha, &slow, d, p);
    if tasks.is_empty() {
        finish(
            "success",
            "no gate golden applies at this head",
            DONE.into(),
        );
        return format!("head {} has no gate golden", short(&pr.sha));
    }
    let lane = config_lane(p.repo);
    let price = |l: &str| lane_attempt_usd(p.repo, l);
    let spent = spent_today(&rows, d.now, &price);
    if spent > daily_usd {
        finish(
            "failure",
            &format!(
                "budget spent: {daily_usd:.2} USD a day. Clear: price the lane at zero in evals.gate.lane_usd, or raise evals.gate.daily_usd."
            ),
            format!("{BUDGET_PREFIX}{today}@{daily_usd:.2}"),
        );
        return format!("head {} over budget", short(&pr.sha));
    }
    // The head grades the PR, so it never reroutes. An undeclared lane posts
    // its refusal here instead of launching a run that dies on it.
    let lane = match launch_lane(p.repo, &lane, false, false, d.now, d.room) {
        Ok(lane) => lane,
        Err(cause) => {
            // post_status cuts the text at 140 characters, so the clearing
            // hint leads and the cause follows.
            finish(
                "failure",
                &format!("head lane refused, clear by declaring it in routing.models: {cause}"),
                DONE.into(),
            );
            return format!("head {} lane refused", short(&pr.sha));
        }
    };
    let workers = tasks.iter().filter(|t| t.prompt.is_some()).count();
    let cost = (workers * REPEATS) as f64 * lane_attempt_usd(p.repo, &lane);
    // A covering task grades the head's own build. A `cli/`-only head needs no
    // build: its covering tasks call `uv run` from the tree.
    let builds = tasks.iter().any(|t| !t.covers.is_empty())
        && files.iter().any(|f| f.starts_with("crates/"));
    let tasks: Vec<String> = tasks.into_iter().map(|t| t.id).collect();
    if spent + cost > daily_usd {
        finish(
            "failure",
            &format!(
                "budget spent: {daily_usd:.2} USD a day. Clear: price the lane at zero in evals.gate.lane_usd, or raise evals.gate.daily_usd."
            ),
            format!("{BUDGET_PREFIX}{today}@{daily_usd:.2}"),
        );
        return format!("head {} over budget", short(&pr.sha));
    }
    let cohort = format!("gate-head-{}", short(&pr.sha));
    let mut argv = run_argv(
        p,
        ("--task", &tasks.join(",")),
        HEAD_WORKERS,
        &lane,
        &cohort,
        &pr.sha,
        arg_bank.as_ref(),
    );
    if builds {
        let Some(root) = arg_bank.as_deref().and_then(checkout_of) else {
            // A failed slot swap heals by the next tick: skip instead of
            // spending a terminal red on plumbing.
            return format!(
                "head {} has no checkout to build; the next tick retries",
                short(&pr.sha)
            );
        };
        argv = with_build(p, "head", root, argv);
    }
    // Every launch posts pending, so a re-queued head (gate-retry, an
    // unavailable requeue) never keeps an older red while it re-runs. It
    // sits after the checkout resolves, so a tick that seats no run posts
    // nothing here.
    let skip_note = skip_suffix(&skipped);
    post_status(
        p,
        d,
        slug,
        &pr.sha,
        "pending",
        &format!("run in flight{skip_note}"),
    );
    let _ = std::fs::remove_file(receipt_path(p, "head"));
    match (d.spawn)(&argv, p.repo, &p.state_dir.join(HEAD_LOG)) {
        Ok(pid) => {
            state.head_run = Some(HeadRun {
                pr: pr.number,
                sha: pr.sha.clone(),
                cohort,
                pid,
                started: d.now.timestamp(),
                tasks,
                skipped: skipped.clone(),
                built: builds,
            });
            save_state(&p.state_dir, state);
            format!("head {} launched", short(&pr.sha))
        }
        Err(e) => {
            finish("failure", &no_result(&pr.sha, &e), DONE.into());
            format!("head {} launch failed", short(&pr.sha))
        }
    }
}

/// A gate that launches and grades nothing for this long is down, whatever
/// the cause: a renamed lane, a wrong build root and a mis-resolved binary
/// all read the same from outside.
const DROUGHT_S: i64 = 2 * 3600;
const DROUGHT_LANE: &str = "evals";
const DROUGHT_KEY: &str = "gate-grade-drought";

/// Epoch seconds of the newest graded gate row.
fn last_gate_grade(rows: &[Value]) -> Option<i64> {
    rows.iter()
        .filter(|r| row_cohort(r).starts_with("gate-"))
        .filter(|r| r.get("status").and_then(Value::as_str) == Some("graded"))
        .filter_map(|r| r.get("ts").and_then(Value::as_str))
        .filter_map(|ts| DateTime::parse_from_rfc3339(ts).ok())
        .map(|t| t.timestamp())
        .max()
}

/// Advances the drought clock. Returns the epoch the drought began once it
/// passes `DROUGHT_S`, and whether a grade just cleared one.
fn drought(state: &mut State, rows: &[Value], now: i64) -> (Option<i64>, bool) {
    let mut cleared = false;
    if let (Some(since), Some(graded)) = (state.ungraded_since, last_gate_grade(rows)) {
        if graded >= since {
            state.ungraded_since = None;
            cleared = true;
        }
    }
    if state.ungraded_since.is_none() && (state.head_run.is_some() || state.main_run.is_some()) {
        state.ungraded_since = Some(now);
    }
    let overdue = state
        .ungraded_since
        .filter(|since| now - since >= DROUGHT_S);
    (overdue, cleared)
}

fn drought_store() -> Option<PathBuf> {
    crate::paths::AgentsHome::from_env_opt().map(|home| crate::provider_cap::questions_path(&home))
}

/// Files one attention row per drought; `file_once` keeps a later tick from
/// filing it again.
fn page_drought(repo: &Path, since: i64, now: i64) {
    let Some(store) = drought_store() else {
        return;
    };
    let hours = (now - since) / 3600;
    let text = format!(
        "evals gate: no grade has landed for {hours}h while a gate run was launched. Read evals-gate/state.json last_note and the run log under the history dir."
    );
    if let Err(e) = crate::fleet_task::file_once(
        &store,
        DROUGHT_LANE,
        DROUGHT_KEY,
        &repo.to_string_lossy(),
        &text,
        None,
        None,
    ) {
        eprintln!("evals-gate: drought page refused: {e}");
    }
}

fn close_drought(repo: &Path) {
    let Some(store) = drought_store() else {
        return;
    };
    let _ = crate::fleet_task::close(
        &store,
        DROUGHT_LANE,
        DROUGHT_KEY,
        &repo.to_string_lossy(),
        "a gate grade landed",
        "evals-gate",
    );
}

fn tick_with(p: &Paths, d: &Deps, can_launch: bool) -> String {
    let daily_usd = config_daily_usd(p.repo);
    if daily_usd <= 0.0 {
        return "gate off: evals.gate.daily_usd is 0".into();
    }
    let mut state = load_state(&p.state_dir);
    let main_note = main_leg(p, d, &mut state, can_launch, daily_usd);
    let (head_note, disarm_notes) = match crate::stacked_base_stamp::origin_slug(p.repo, d.run) {
        Some(slug) => match open_prs(p, d, &slug) {
            Some(prs) => {
                let note = head_leg(p, d, &mut state, &slug, &prs, can_launch, daily_usd);
                let disarms = disarm_sweep(p, d, &slug, &prs);
                (note, disarms)
            }
            None => ("open PR read failed".into(), Vec::new()),
        },
        None => ("origin slug unread".into(), Vec::new()),
    };
    let mut note = format!("{main_note}; {head_note}");
    if !disarm_notes.is_empty() {
        note.push_str("; ");
        note.push_str(&disarm_notes.join("; "));
    }
    let (overdue, cleared) = drought(&mut state, &history_rows(p.history), d.now.timestamp());
    if let Some(since) = overdue {
        page_drought(p.repo, since, d.now.timestamp());
    } else if cleared {
        close_drought(p.repo);
    }
    state.last_note = note.clone();
    save_state(&p.state_dir, &state);
    note
}

/// The log is replaced at each launch, so one file per leg bounds its size.
fn spawn_detached(argv: &[String], cwd: &Path, log: &Path) -> Result<u32, String> {
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let out = std::fs::File::create(log).map_err(|e| e.to_string())?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    crate::evals_arm::setsid_hook(&mut cmd);
    cmd.spawn()
        .map(|c| {
            let pid = c.id();
            crate::orphan_reap::release_child(pid);
            pid
        })
        .map_err(|e| e.to_string())
}

/// The production `Deps` both drivers share: git/gh probes, the detached
/// spawner, pid liveness and kill, the real zai window. The closures are
/// locals, so `Deps` borrows them only for the call's scope.
fn with_live_deps<T>(body: impl FnOnce(&Deps<'_>) -> T) -> T {
    let run = crate::stacked_base_stamp::runner("git", "gh");
    let slot_runner =
        crate::stacked_base_stamp::runner_with("git", "gh", &crate::gate_probes::run_slot_probe);
    let kill = |pid: u32| {
        // The run leads its own session, so its pid is the group id.
        if let Some(pid) = Pid::new(pid) {
            let _ = pid.signal_group(libc::SIGKILL);
        }
    };
    let deps = Deps {
        run: &run,
        slot_run: &slot_runner,
        spawn: &spawn_detached,
        alive: &crate::evals_arm::pid_alive,
        kill: &kill,
        room: &real_room,
        now: Utc::now(),
    };
    body(&deps)
}

/// One pass of both legs. The daemon's tick calls this first, and it never
/// fails the tick: its note lands in `state.json`.
pub(crate) fn tick(
    history: &Path,
    fno_bin: &str,
    repo: &Path,
    graph: Option<&Path>,
    can_launch: bool,
) {
    let paths = Paths {
        history,
        fno_bin,
        repo,
        state_dir: state_dir(history),
        graph,
    };
    with_live_deps(|d| tick_with(&paths, d, can_launch));
}

/// The minute settle's one pass: grade a finished gate run here instead of
/// waiting for a pr-watch tick with budget left - a fleet-loaded sweep
/// saturates the tick, and a green run once waited over an hour. Never
/// launches: launches stay on the tick's gate pass. An idle gate costs one
/// state read; a run still in flight costs one pid probe. Returns the note
/// the sweep journals, `"idle"` when nothing is in flight.
pub(crate) fn daemon_settle(history: &Path, fno_bin: &str, repo: &Path) -> String {
    let paths = Paths {
        history,
        fno_bin,
        repo,
        state_dir: state_dir(history),
        graph: None,
    };
    with_live_deps(|d| daemon_settle_with(&paths, d))
}

/// The injectable core, so the settle's note contract is testable without
/// git, gh or a live pid table.
fn daemon_settle_with(paths: &Paths, d: &Deps) -> String {
    let mut state = load_state(&paths.state_dir);
    if state.head_run.is_none() && state.main_run.is_none() {
        return "idle".into();
    }
    let mut notes: Vec<String> = Vec::new();
    {
        if state.main_run.is_some() {
            match settle_main_run(&paths, d, &mut state) {
                Some(note) => notes.push(note),
                None => notes.push("main in flight".into()),
            }
        }
        if let Some(run) = state.head_run.clone() {
            let alive = (d.alive)(run.pid);
            let over = alive && d.now.timestamp() - run.started > HEAD_LIMIT_S;
            if alive && !over {
                notes.push(format!("head {} in flight", short(&run.sha)));
            } else {
                // One PR read settles it, however the tick's budget sits.
                let read = crate::stacked_base_stamp::origin_slug(paths.repo, d.run)
                    .and_then(|slug| open_prs(&paths, d, &slug).map(|prs| (slug, prs)));
                match read {
                    Some((slug, prs)) => {
                        settle_head_run(&paths, d, &mut state, &slug, &prs);
                        if state.head_run.is_some() {
                            notes.push(format!("head {} held", short(&run.sha)));
                        } else {
                            notes.push("head settled".into());
                        }
                    }
                    None => notes.push("head pr read failed".into()),
                }
            }
        }
    }
    if notes.is_empty() {
        "idle".into()
    } else {
        notes.join("; ")
    }
}

/// The zero-match answer. Heads on this machine but not this sha is a true
/// the line points at the status that names the owner.
fn zero_match_line(record_here: bool, prefix: &str, found: usize) -> String {
    let count = format!("gate-retry: {found} heads match {prefix}");
    if record_here {
        count
    } else {
        format!(
            "{count} - no evals-gate record on this machine; the gate status at \
             the head names the machine that owns it"
        )
    }
}

/// `fno-agent evals gate-retry <sha>`: forget a head, so the next tick runs it
/// again and posts a fresh status.
pub(crate) fn retry(rest: &[String]) -> i32 {
    let Some(prefix) = rest.first().filter(|s| s.len() >= 7) else {
        eprintln!("usage: fno-agent evals gate-retry <sha, 7 characters or more>");
        return 2;
    };
    let dir = state_dir(&crate::evals::history_path());
    let mut state = load_state(&dir);
    let found: Vec<String> = state
        .heads
        .keys()
        .filter(|sha| sha.get(..prefix.len()) == Some(prefix.as_str()))
        .cloned()
        .collect();
    let [sha] = found.as_slice() else {
        eprintln!(
            "{}",
            zero_match_line(!state.heads.is_empty(), prefix, found.len())
        );
        return 1;
    };
    queue_head(&mut state, &sha, chrono::Utc::now().timestamp());
    save_state(&dir, &state);
    println!("{sha} queued for the next tick");
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate_probes::Run;
    use serde_json::json;
    use std::cell::RefCell;

    const SHA: &str = "abcdef1234567890";
    const SHA2: &str = "1234567890abcdef";

    fn ok(stdout: &str) -> Option<Run> {
        Some(Run {
            ok: true,
            code: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
        })
    }

    struct World {
        dir: tempfile::TempDir,
        posts: RefCell<Vec<String>>,
        spawns: RefCell<Vec<Vec<String>>>,
        kills: RefCell<Vec<u32>>,
        adds: RefCell<Vec<String>>,
        real_git: bool,
        files: String,
        files_b: String,
        /// PR 7 sits in GitHub's auto-merge queue (`auto_merge` non-null).
        armed: bool,
        /// The state the combined-status read answers for the evals/gate
        /// context; empty means the context is absent.
        gate_status: String,
        /// The zai 5h window answer `real_room` would give; None is a failed
        /// probe.
        room: Option<bool>,
        disarms: RefCell<Vec<String>>,
    }

    impl World {
        fn new(files: &str) -> World {
            let dir = tempfile::tempdir().unwrap();
            let bank = dir.path().join("evals/bank");
            std::fs::create_dir_all(&bank).unwrap();
            // g4 is a demoted gate golden with baseline grades: every head
            // run must leave it out, and its baseline must not turn a head red.
            for (id, tag) in [
                ("g1", GATE_TAG),
                ("g2", GOLDEN_TAG),
                ("g4", "gate, demoted"),
            ] {
                std::fs::write(
                    bank.join(format!("{id}.yaml")),
                    format!("id: {id}\ntier: capability\nprompt: p\ngrade:\n  - kind: file-exists\n    path: x\ntags: [{tag}]\n"),
                )
                .unwrap();
            }
            World::config(
                dir.path(),
                // daily_usd is pinned so the config ladder never serves a
                // machine's global budget to these tests: a big budget
                // launches a head where CI refuses one. The world declares
                // the zai row the operator config ships, so the default lane
                // pick resolves and a main run forms a baseline the way a
                // healthy day does; the fallback and no-room shapes carry
                // their own configs.
                "[[routing.models]]\nname = \"zai-flash\"\naccount = \"zai\"\nroute = \"zai/glm-5.3-flash\"\n\n[agents.profiles.role]\nlanes = []\n[evals.gate]\ndaily_usd = 15\n[evals.gate.lane_usd]\nzai-flash = 0.05\n",
            );
            World {
                dir,
                posts: RefCell::default(),
                spawns: RefCell::default(),
                kills: RefCell::default(),
                adds: RefCell::default(),
                real_git: false,
                files: files.into(),
                files_b: String::new(),
                armed: false,
                gate_status: String::new(),
                // The healthy window: a zai pick keeps its lane. The capped
                // and unreadable shapes set their own room.
                room: Some(true),
                disarms: RefCell::default(),
            }
        }

        /// A world with real git: the checkout detached at X while main sits
        /// ahead at Y, the stale-checkout shape this fix serves.
        fn new_git(files: &str) -> World {
            let mut w = World::new(files);
            w.real_git = true;
            let git = |args: &[&str]| -> std::process::Output {
                let out = std::process::Command::new("git")
                    .args(args)
                    .current_dir(w.dir.path())
                    .output()
                    .expect("git runs in the test repo");
                assert!(
                    out.status.success(),
                    "git {args:?} failed: {} {}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                out
            };
            git(&["init", "-b", "main"]);
            git(&["config", "user.email", "t@t"]);
            git(&["config", "user.name", "t"]);
            // g1 is in both commits, so the checkout's bank and the head's bank
            // both carry its covers line.
            std::fs::write(
                w.dir.path().join("evals/bank/g1.yaml"),
                format!("id: g1\ntier: capability\nprompt: p\ngrade:\n  - kind: file-exists\n    path: x\ntags: [{GATE_TAG}]\ncovers: [\"crates/x/\"]\n"),
            )
            .unwrap();
            git(&["add", "evals"]);
            git(&["commit", "-m", "x"]);
            let x = String::from_utf8_lossy(&git(&["rev-parse", "HEAD"]).stdout)
                .trim()
                .to_string();
            std::fs::write(
                w.dir.path().join("evals/bank/g3.yaml"),
                "id: g3\ntier: capability\nprompt: p\ngrade:\n  - kind: file-exists\n    path: x\ntags: [gate]\n",
            )
            .unwrap();
            git(&["add", "evals"]);
            git(&["commit", "-m", "y"]);
            git(&["checkout", "--detach", &x]);
            w
        }

        fn config(repo: &Path, text: &str) {
            std::fs::create_dir_all(repo.join(".fno")).unwrap();
            std::fs::write(repo.join(".fno/config.toml"), text).unwrap();
        }

        fn history(&self) -> PathBuf {
            self.dir.path().join("h/history.jsonl")
        }

        fn state(&self, f: impl FnOnce(&mut State)) {
            let dir = state_dir(&self.history());
            let mut state = load_state(&dir);
            f(&mut state);
            save_state(&dir, &state);
        }

        fn rows(&self, cohort: &str, task: &str, passes: [bool; 3]) {
            std::fs::create_dir_all(self.history().parent().unwrap()).unwrap();
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.history())
                .unwrap();
            for pass in passes {
                let row = json!({"task_id": task, "tier": "capability", "pass": pass,
                    "status": "graded", "variant": "v1", "experiment_id": cohort});
                writeln!(f, "{row}").unwrap();
            }
        }

        fn tick(&self, alive: bool, now: DateTime<Utc>) -> String {
            self.tick_as(alive, now, true)
        }

        fn tick_as(&self, alive: bool, now: DateTime<Utc>, can_launch: bool) -> String {
            let run = |args: &[&str], _: &Path| -> Option<Run> {
                match args {
                    ["git", "remote", ..] => ok("git@github.com:o/r.git\n"),
                    ["git", "worktree", ..] if self.real_git => {
                        let out = std::process::Command::new("git")
                            .args(&args[1..])
                            .current_dir(self.dir.path())
                            .output()
                            .expect("git runs in the test repo");
                        if args.get(2) == Some(&"add") {
                            self.adds
                                .borrow_mut()
                                .push(args.get(4).map(|s| s.to_string()).unwrap_or_default());
                        }
                        Some(Run {
                            ok: out.status.success(),
                            code: out.status.code(),
                            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                        })
                    }
                    ["git", "rev-parse", "FETCH_HEAD"] if self.real_git => {
                        let out = std::process::Command::new("git")
                            .args(["rev-parse", "main"])
                            .current_dir(self.dir.path())
                            .output()
                            .expect("git runs in the test repo");
                        Some(Run {
                            ok: out.status.success(),
                            code: out.status.code(),
                            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                        })
                    }
                    ["git", "diff", "--quiet", ..] => Some(Run {
                        ok: false,
                        code: Some(1),
                        stdout: String::new(),
                        stderr: String::new(),
                    }),
                    ["git", "worktree", ..] => {
                        // Fallback mode: the gate reads the checkout bank.
                        Some(Run {
                            ok: false,
                            code: Some(1),
                            stdout: String::new(),
                            stderr: String::new(),
                        })
                    }
                    ["gh", "api", "--method", "POST", _, "-f", state, _, _, _, desc] => {
                        self.posts.borrow_mut().push(format!("{state} {desc}"));
                        ok("{}")
                    }
                    // The paginated pr_file_paths read asks one plain page
                    // at a time; the ETag door may carry `-i`/`-H` flags in
                    // the argv, so the arm finds the path token anywhere and
                    // wraps the fixture into the rows the read parses.
                    ["gh", "api", ..] if args.iter().any(|a| a.contains("/files?")) => {
                        let n = args
                            .iter()
                            .find(|a| a.contains("/pulls/"))
                            .and_then(|p| p.split("/pulls/").nth(1))
                            .and_then(|r| r.split('/').next())
                            .unwrap_or("7");
                        let text = if n == "8" { &self.files_b } else { &self.files };
                        let rows: Vec<Value> = text
                            .lines()
                            .filter(|l| !l.is_empty())
                            .map(|f| serde_json::json!({"filename": f}))
                            .collect();
                        ok(&Value::Array(rows).to_string())
                    }
                    ["gh", "api", ..] if args.iter().any(|a| a.contains("/status")) => {
                        // GitHub's REST commit-status states are lowercase.
                        let statuses = if self.gate_status.is_empty() {
                            Vec::new()
                        } else {
                            vec![
                                json!({"context": CONTEXT, "state": self.gate_status, "description": "fixture"}),
                            ]
                        };
                        ok(&json!({"statuses": statuses}).to_string())
                    }
                    // The listing rides the ETag door, whose spawn carries
                    // flag words beside the path, so the arm finds the
                    // endpoint token anywhere (the files/status arms above
                    // take the same shape).
                    ["gh", "api", ..] if args.iter().any(|a| a.contains("/pulls?")) => {
                        // The real-git world heads the PR at main, so the
                        // worktree add has a revision it can check out.
                        let head = if self.real_git {
                            String::from_utf8_lossy(
                                &std::process::Command::new("git")
                                    .args(["rev-parse", "main"])
                                    .current_dir(self.dir.path())
                                    .output()
                                    .expect("rev-parse main")
                                    .stdout,
                            )
                            .trim()
                            .to_string()
                        } else {
                            SHA.to_string()
                        };
                        let auto_merge = if self.armed {
                            json!({"merge_method": "squash"})
                        } else {
                            Value::Null
                        };
                        let mut prs = vec![json!({"number": 7,
                            "auto_merge": auto_merge,
                            "head": {"sha": head, "repo": {"full_name": "o/r"}}})];
                        if !self.files_b.is_empty() {
                            prs.push(json!({"number": 8,
                                "auto_merge": Value::Null,
                                "head": {"sha": SHA2, "repo": {"full_name": "o/r"}}}));
                        }
                        ok(&Value::Array(prs).to_string())
                    }
                    ["gh", "pr", "merge", n, "--disable-auto"] => {
                        self.disarms.borrow_mut().push(n.to_string());
                        ok("{}")
                    }
                    _ => ok("mainsha\n"),
                }
            };
            let spawn = |argv: &[String], _: &Path, _: &Path| -> Result<u32, String> {
                self.spawns.borrow_mut().push(argv.to_vec());
                Ok(4242)
            };
            let is_alive = move |_: u32| alive;
            let kill = |pid: u32| self.kills.borrow_mut().push(pid);
            let paths = Paths {
                history: &self.history(),
                fno_bin: "fno",
                repo: self.dir.path(),
                state_dir: state_dir(&self.history()),
                graph: None,
            };
            let room_v = self.room;
            let room_fn = move |_: &Path, _: DateTime<Utc>| room_v;
            let deps = Deps {
                run: &run,
                slot_run: &run,
                spawn: &spawn,
                alive: &is_alive,
                kill: &kill,
                room: &room_fn,
                now,
            };
            tick_with(&paths, &deps, can_launch)
        }

        /// A finished main run, so the head leg has its baseline.
        fn with_baseline(&self) {
            self.rows("base", "g1", [true, true, true]);
            self.rows("base", "g3", [true, true, true]);
            self.rows("base", "g4", [true, true, true]);
            let tried = format!(
                "gate-main-{}-{}",
                Utc::now().format("%Y-%m-%d"),
                route_hash(self.dir.path())
            );
            self.state(|s| {
                s.worker.baseline = Some("base".into());
                s.worker.main_tried = Some(tried);
            });
        }
    }

    #[test]
    fn a_crate_head_runs_only_the_tasks_covering_it_and_an_uncovered_one_posts_nothing() {
        // (changed files, tasks the one launch must hold or None, statuses
        // posted: the queue's pending plus the launch's run-in-flight)
        let cases = [
            ("cli/x/a.rs\n", Some("--task c1 "), 2),
            ("skills/s\ncli/x/a.rs\n", Some("--task c1,g1 "), 2),
            ("cli/y/a.rs\n", None, 0),
        ];
        for (files, task_arg, posted) in cases {
            let w = World::new(files);
            std::fs::write(
                w.dir.path().join("evals/bank/c1.yaml"),
                "id: c1\ntier: regression\ngrade:\n  - kind: file-exists\n    path: x\ncovers: [\"cli/x/\", \"crates/x/\"]\n",
            )
            .unwrap();
            w.with_baseline();
            // The covering task grades only when the baseline answers it too.
            w.rows("base", "c1", [true, true, true]);
            w.tick(true, Utc::now());
            let spawns = w.spawns.borrow();
            let argv = spawns.first().map(|a| a.join(" ")).unwrap_or_default();
            match task_arg {
                Some(arg) => assert!(argv.contains(arg), "{files}: {argv}"),
                None => assert!(spawns.is_empty(), "{files}: {argv}"),
            }
            let posts = w.posts.borrow();
            assert_eq!(posts.len(), posted, "{files}: {posts:?}");
        }
    }

    #[test]
    fn the_head_leg_reads_the_bank_at_the_head_sha_not_the_checkout() {
        let w = World::new_git("skills/x/SKILL.md\n");
        let y = String::from_utf8_lossy(
            &std::process::Command::new("git")
                .args(["rev-parse", "main"])
                .current_dir(w.dir.path())
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .to_string();
        w.with_baseline();
        w.tick(true, Utc::now());
        let spawns = w.spawns.borrow();
        assert_eq!(spawns.len(), 1, "one head launch");
        let argv = spawns[0].join(" ");
        assert!(argv.contains("--task g1,g3"), "{argv}");
        assert!(argv.contains("--bank"), "{argv}");
        assert!(argv.contains(&format!("--ref {y}")), "{argv}");
        assert_eq!(w.adds.borrow().len(), 1, "one worktree add");
    }

    #[test]
    fn a_main_run_with_no_grade_keeps_its_cause_and_retries_up_to_the_cap() {
        let w = World::new("crates/x.rs\n");
        let dir = state_dir(&w.history());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MAIN_LOG), "Error: unknown lane\n\n").unwrap();
        // Early in the day: the cohort names the date, so a clock past 21:00 UTC
        // crosses midnight here and the tries count starts over.
        let now = Utc::now()
            .date_naive()
            .and_hms_opt(1, 0, 0)
            .unwrap()
            .and_utc();
        let hour = chrono::Duration::seconds(MAIN_RETRY_S + 1);
        let at = |tries: i32| now + hour * tries;

        w.tick(true, now);
        w.tick(false, now);
        w.tick(false, now);
        let state = load_state(&dir);
        assert_eq!(w.spawns.borrow().len(), 1, "no retry before the wait ends");
        let failure = state.worker.main_failure.as_ref().unwrap();
        assert_eq!(
            failure.cause,
            "wrote no grade: 0 of 1 gate tasks (missing: g2): Error: unknown lane"
        );
        assert!(
            state.last_note.contains("unknown lane"),
            "{}",
            state.last_note
        );

        for tries in 1..=2 {
            w.tick(true, at(tries));
            w.tick(false, at(tries));
        }
        w.tick(true, at(3));
        assert_eq!(w.spawns.borrow().len(), MAIN_MAX_TRIES as usize + 1);
        let fallback = w.spawns.borrow()[MAIN_MAX_TRIES as usize].join(" ");
        assert!(fallback.contains("--lane claude-sonnet-5-5 "), "{fallback}");
        assert!(fallback.contains("-fallback"), "{fallback}");
        w.tick(false, at(3));
        w.tick(true, at(4));
        assert_eq!(
            w.spawns.borrow().len(),
            MAIN_MAX_TRIES as usize + 1,
            "one fallback per cohort"
        );
        let state = load_state(&dir);
        assert!(
            state.last_note.contains("gave up after 3 tries"),
            "{}",
            state.last_note
        );
        assert!(state.worker.baseline.is_none());
    }

    #[test]
    fn a_main_run_after_a_bank_change_resets_the_baseline_and_compares_nothing() {
        let w = World::new("crates/x.rs\n");
        let now = Utc::now()
            .date_naive()
            .and_hms_opt(1, 0, 0)
            .unwrap()
            .and_utc();
        w.state(|s| s.worker.baseline = Some("old".into()));
        w.tick(true, now);
        let cohort = load_state(&state_dir(&w.history()))
            .worker
            .main_tried
            .unwrap();
        std::fs::create_dir_all(w.history().parent().unwrap()).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(w.history())
            .unwrap();
        for (cohort, rev, pass) in [("old", "aaa", true), (cohort.as_str(), "bbb", false)] {
            let row = json!({"task_id": "g2", "tier": "capability", "pass": pass,
                "status": "graded", "variant": "v1", "experiment_id": cohort, "bank_rev": rev});
            writeln!(f, "{row}").unwrap();
        }
        drop(f);
        w.tick(false, now);
        let state = load_state(&state_dir(&w.history()));
        assert_eq!(state.worker.baseline.as_deref(), Some(cohort.as_str()));
        assert!(!state_dir(&w.history())
            .join(format!("compare-{cohort}.json"))
            .exists());

        // Same-rev cohorts compare. The older baseline's window is 3/6, so
        // its newest-run pass is a flake and the regression call is withheld:
        // no failure node, and the note names the unstable side.
        let w = World::new("crates/x.rs\n");
        w.state(|s| s.worker.baseline = Some("old".into()));
        w.tick(true, now);
        let cohort = load_state(&state_dir(&w.history()))
            .worker
            .main_tried
            .unwrap();
        std::fs::create_dir_all(w.history().parent().unwrap()).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(w.history())
            .unwrap();
        let plan = [
            ("old", false),
            ("old", false),
            ("old", false),
            ("old", true),
            ("old", true),
            ("old", true),
            (cohort.as_str(), false),
            (cohort.as_str(), false),
            (cohort.as_str(), false),
        ];
        for (c, pass) in plan {
            let row = json!({"task_id": "g2", "tier": "capability", "pass": pass,
                "status": "graded", "variant": "v1", "experiment_id": c, "bank_rev": "bbb"});
            writeln!(f, "{row}").unwrap();
        }
        drop(f);
        w.tick(false, now);
        let state = load_state(&state_dir(&w.history()));
        assert!(
            state
                .last_note
                .contains("0 regressed against old; withheld as unstable in old: g2"),
            "{}",
            state.last_note
        );
    }

    #[test]
    fn a_flaky_head_passes_a_stable_main_keeps_the_call_and_an_unstable_main_withholds_it() {
        let w = World::new("skills/x/SKILL.md\n");
        w.with_baseline();
        w.tick(true, Utc::now());
        let cohort = format!("gate-head-{}", short(SHA));
        w.rows(&cohort, "g1", [true, false, true]);
        w.tick(false, Utc::now());
        let post = w.posts.borrow().last().cloned().unwrap();
        assert!(post.contains("state=success"), "{post}");
        assert!(post.contains("1 now flaky: g1"), "{post}");

        let w = World::new("skills/x/SKILL.md\n");
        w.with_baseline();
        w.tick(true, Utc::now());
        w.rows(&cohort, "g1", [false, false, false]);
        w.tick(false, Utc::now());
        let post = w.posts.borrow().last().cloned().unwrap();
        assert!(post.contains("state=failure"), "{post}");
        assert!(post.contains("regressed over 3 runs: g1"), "{post}");

        // Main's newest run passed 3/3 but the day's fuller sample is 3/6: the
        // golden was already flaking on main, so its newest-run pass proves
        // nothing and the regression call is withheld.
        let w = World::new("skills/x/SKILL.md\n");
        w.with_baseline();
        w.rows("base", "g1", [false, false, false]);
        w.rows("base", "g1", [true, true, true]);
        w.tick(true, Utc::now());
        w.rows(&cohort, "g1", [false, false, false]);
        w.tick(false, Utc::now());
        let post = w.posts.borrow().last().cloned().unwrap();
        assert!(post.contains("state=success"), "{post}");
        assert!(
            post.contains("g1 unstable on main (3/6 under the 6/6 stability bar)"),
            "{post}"
        );
    }

    #[test]
    fn no_result_by_the_limit_kills_the_run_and_red_names_the_clearing_command() {
        let w = World::new("skills/x/SKILL.md\n");
        w.with_baseline();
        let now = Utc::now();
        w.tick(true, now);
        w.tick(true, now + chrono::Duration::seconds(HEAD_LIMIT_S + 1));
        assert_eq!(*w.kills.borrow(), [4242]);
        let post = w.posts.borrow().last().cloned().unwrap();
        assert!(post.contains("state=failure"), "{post}");
        assert!(post.contains("gate-retry abcdef123456"), "{post}");
        assert!(post.contains("Clear on "), "{post}");
        assert!(post.contains("20-minute limit"), "{post}");

        let w = World::new("skills/x/SKILL.md\n");
        w.with_baseline();
        w.tick(true, now);
        w.rows(
            &format!("gate-head-{}", short(SHA)),
            "g1",
            [true, true, true],
        );
        w.tick(false, now + chrono::Duration::seconds(HEAD_LIMIT_S + 600));
        assert!(w.kills.borrow().is_empty());
        let post = w.posts.borrow().last().cloned().unwrap();
        assert!(post.contains("state=success"), "{post}");
    }

    #[test]
    fn a_refused_head_launches_nothing_and_red_names_its_clearing_key() {
        let w = World::new("skills/x/SKILL.md\n");
        w.with_baseline();
        let now = Utc::now();
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(w.history())
            .unwrap();
        for _ in 0..400 {
            let row = json!({"task_id": "z", "tier": "capability", "pass": true, "status": "graded",
                "experiment_id": "gate-main-old", "ts": now.to_rfc3339(), "lane": {"name": "zai-flash"}});
            writeln!(f, "{row}").unwrap();
        }
        w.tick(true, now);
        assert!(w.spawns.borrow().is_empty());
        let post = w.posts.borrow().last().cloned().unwrap();
        assert!(post.contains("state=failure"), "{post}");
        assert!(post.contains("evals.gate.daily_usd"), "{post}");

        // An undeclared head lane is refused before launch too. The head never
        // reroutes, and the clearing hint leads the status text.
        let mut lane = World::new("skills/x/SKILL.md\n");
        lane.room = None;
        World::config(lane.dir.path(), "[evals.gate]\nlane = \"no-such-lane\"\n");
        lane.with_baseline();
        lane.tick(true, Utc::now());
        assert!(lane.spawns.borrow().is_empty(), "no doomed launch");
        let post = lane.posts.borrow().last().cloned().unwrap();
        assert!(
            post.contains("description=head lane refused, clear by declaring it in routing.models"),
            "clearing hint leads the description: {post}"
        );
        assert!(post.contains("unknown lane 'no-such-lane'"), "{post}");
    }

    #[test]
    fn a_baseline_that_predates_the_head_tasks_own_grades_not_red() {
        let w = World::new("skills/x/SKILL.md\n");
        w.with_baseline();
        w.tick(true, Utc::now());
        assert_eq!(w.spawns.borrow().len(), 1, "head launched");
        // The baseline's rows vanish mid-run (a reaped history answers
        // this), but the head wrote passing rows: the head grades on its
        // own pass rate instead of waiting for a covering baseline.
        let kept: Vec<String> = std::fs::read_to_string(w.history())
            .unwrap()
            .lines()
            .filter(|l| !l.contains("\"experiment_id\":\"base\""))
            .map(String::from)
            .collect();
        std::fs::write(w.history(), kept.join("\n") + "\n").unwrap();
        let cohort = format!("gate-head-{}", short(SHA));
        w.rows(&cohort, "g1", [true, true, true]);
        w.tick(false, Utc::now());
        let posts = w.posts.borrow();
        let post = posts.last().cloned().unwrap();
        assert!(post.contains("state=success"), "{post}");
        assert!(post.contains("own pass rate"), "{post}");
        drop(posts);
        let state = load_state(&dir_of(&w));
        assert_eq!(state.heads.get(SHA).map(String::as_str), Some(DONE));
        assert!(state.head_run.is_none(), "the verdict settles the head");

        // A head whose own run wrote nothing with no covering baseline has
        // no grade to show: red, retryable through gate-retry.
        let w2 = World::new("skills/x/SKILL.md\n");
        w2.with_baseline();
        w2.tick(true, Utc::now());
        let kept: Vec<String> = std::fs::read_to_string(w2.history())
            .unwrap()
            .lines()
            .filter(|l| !l.contains("\"experiment_id\":\"base\""))
            .map(String::from)
            .collect();
        std::fs::write(w2.history(), kept.join("\n") + "\n").unwrap();
        w2.tick(false, Utc::now());
        let post = w2.posts.borrow().last().cloned().unwrap();
        assert!(post.contains("state=failure"), "{post}");
        assert!(post.contains("no grade"), "{post}");
    }

    fn dir_of(w: &World) -> PathBuf {
        state_dir(&w.history())
    }

    // ── the settle lock ────────────────────────────────────────────────────

    /// Two graders, one finished run: the daemon settles a run whose grading
    /// tick loaded state before the settle saved. The second grader holds a
    /// stale clone with `head_run` still set; the lock admits the first and
    /// the second re-reads state under the lock and finds nothing, so the
    /// verdict posts once.
    #[test]
    fn a_second_grader_holding_a_stale_state_never_reposts_a_settled_run() {
        let w = World::new("skills/x/SKILL.md\n");
        w.with_baseline();
        let cohort = format!("gate-head-{}", short(SHA));
        w.rows(&cohort, "g1", [true, true, true]);
        let now = Utc::now();
        w.state(|s| {
            s.head_run = Some(HeadRun {
                pr: 7,
                sha: SHA.into(),
                cohort: cohort.clone(),
                pid: 4242,
                started: (now - chrono::Duration::seconds(30)).timestamp(),
                tasks: vec!["g1".into()],
                skipped: Vec::new(),
                built: true,
            });
        });
        let posts = RefCell::new(Vec::<String>::new());
        let run = |args: &[&str], _: &Path| -> Option<Run> {
            match args {
                ["gh", "api", "--method", "POST", _, "-f", _, _, _, _, _] => {
                    posts.borrow_mut().push("posted".into());
                    ok("{}")
                }
                _ => ok("{}"),
            }
        };
        let is_alive = |_: u32| false;
        let noop_kill = |_: u32| {};
        let noop_room = |_: &Path, _: DateTime<Utc>| Some(true);
        let deps = Deps {
            run: &run,
            slot_run: &run,
            spawn: &|_, _, _| Ok(0),
            alive: &is_alive,
            kill: &noop_kill,
            room: &noop_room,
            now,
        };
        let paths = Paths {
            history: &w.history(),
            fno_bin: "fno",
            repo: w.dir.path(),
            state_dir: dir_of(&w),
            graph: None,
        };
        let slug = "o/r";
        let prs = vec![Pr {
            number: 7,
            sha: SHA.into(),
            armed: false,
        }];
        let mut state = load_state(&paths.state_dir);
        settle_head_run(&paths, &deps, &mut state, slug, &prs);
        assert_eq!(posts.borrow().len(), 1, "the first grader posts");
        let settled = load_state(&paths.state_dir);
        assert!(settled.head_run.is_none(), "the run cleared");

        // The racing grader loaded state before the settle saved. Its stale
        // clone still carries the run; the lock is free now (the first
        // grader released), so it acquires, re-reads, and finds nothing.
        let mut stale = load_state(&paths.state_dir);
        stale.head_run = Some(HeadRun {
            pr: 7,
            sha: SHA.into(),
            cohort: cohort.clone(),
            pid: 4242,
            started: (now - chrono::Duration::seconds(30)).timestamp(),
            tasks: vec!["g1".into()],
            skipped: Vec::new(),
            built: true,
        });
        settle_head_run(&paths, &deps, &mut stale, slug, &prs);
        assert_eq!(posts.borrow().len(), 1, "the stale grader must not repost");
        // And it synced: the stale clone's run is gone after the re-read.
        assert!(stale.head_run.is_none());
    }

    // ── the disarm sweep ─────────────────────────────────────────────────

    /// An armed PR whose gate reads ungreen comes out of the queue: the
    /// ruleset requires only stacked-base-guard, so the queue would merge
    /// past the gate (FAILURE and PENDING alike).
    #[test]
    fn an_armed_pr_with_an_ungreen_gate_disarms() {
        for (state, word) in [("failure", "red"), ("pending", "pending")] {
            let mut w = World::new("docs/x.md");
            w.with_baseline();
            w.armed = true;
            w.gate_status = state.into();
            let note = w.tick(true, Utc::now());
            assert_eq!(
                w.disarms.borrow().as_slice(),
                &["7".to_string()],
                "{state}: {note}"
            );
            assert!(note.contains("disarmed pr 7"), "{state}: {note}");
            assert!(note.contains(&format!("({word}")), "{state}: {note}");
        }
    }

    #[test]
    fn a_capped_zai_lane_falls_back_to_the_fixed_sonnet_lane() {
        // The probe reads no room in both worlds, so the lane moves. The
        // fallback is the fixed sonnet lane: never the first claude
        // inventory row, which can be opus.
        for (config, banned) in [
            (
                "[[routing.models]]\nname = \"zai-flash\"\naccount = \"zai\"\nroute = \"zai/glm-5.3-flash\"\n\n[[routing.models]]\nname = \"claude-opus\"\naccount = \"claude\"\nroute = \"claude/opus-5\"\n\n[[routing.models]]\nname = \"claude-sonnet\"\naccount = \"claude\"\nroute = \"claude/sonnet-5\"\n\n[agents.profiles.role]\nlanes = []\n",
                "claude-opus",
            ),
            (
                "[[routing.models]]\nname = \"zai-flash\"\naccount = \"zai\"\nroute = \"zai/glm-5.3-flash\"\n\n[agents.profiles.role]\nlanes = []\n",
                "",
            ),
        ] {
            let mut w = World::new("skills/x/SKILL.md\n");
            w.room = None;
            World::config(w.dir.path(), config);
            w.with_baseline();
            w.tick(true, Utc::now());
            let spawns = w.spawns.borrow();
            assert_eq!(spawns.len(), 1, "the head launched on the fallback");
            let argv = spawns[0].join(" ");
            assert!(argv.contains("--lane claude-sonnet-5-5 "), "{argv}");
            if !banned.is_empty() {
                assert!(!argv.contains(banned), "{argv}");
            }
        }
    }
}
