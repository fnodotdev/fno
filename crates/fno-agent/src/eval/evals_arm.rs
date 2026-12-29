//! `evals-arm`: the eval bank's scheduled writer, native.
//!
//! Two modes behind one command. **Tick mode** (default) is the daemon's
//! scheduled evals arm: when the newest regression-tier run is older than
//! `evals.schedule_days` it launches **run mode** detached (new session,
//! stdio on /dev/null) and holds the `evals:scheduled-run` claim across
//! daemon ticks, so the pr-watch deadline never bounds the task-timeout sum. The bank holds one reserved slot: a fleet at `max_live` never
//! blocks the launch (only a fleet incident or low ram does), so a busy
//! machine cannot starve the bank the way a `fleet_full` skip every tick
//! did. **Run mode** (`--run`) is the child:
//! it runs `fno doctor evals run --tier regression --repeat 3 -y` as its own
//! process group, bounded by the `--run-timeout-s` wall budget and by the
//! `--run-progress-stale-s` progress bound (no this-run history row for that
//! long reaps the child), attributes the appended history rows by timestamp,
//! journals `evals_scheduled_run` (or `evals_stale` for plumbing failures
//! and both kills), and always releases the claim. Its stdout (the per-task
//! progress lines) and stderr tee to `<history>/evals-run/main.log`, the
//! progress signal the hung-command checkin reads.
//!
//! An escalation-grade bank (never ran, or older than twice the stale
//! window) that a tick still cannot run is never a silent ok: the tick
//! journals `evals_stale` and files one `fleet_task` row - a machine chore
//! whose text names the bank's age and whose run line is
//! `fno doctor evals run --tier regression -y`. The row dedups on lane +
//! key + cwd and closes on evidence: a bank that records rows, or one that
//! next reads fresh.
//!
//! A graded failure in a scheduled run files one backlog node per task, keyed
//! by `origin_evidence`, and files nothing while that task's node stays open.
//! Plumbing rows file nothing: they carry no grade.
//!
//! Every tick first runs the change gate's pass (`evals_gate`), which owns its
//! own runs and state and reads none of the above.
//!
//! Behavior spec is the deleted Python phase (`git show
//! 2cf4d6297^:cli/src/fno/pr_watch/_evals_phase.py`): graded fails are data,
//! plumbing failures are `evals_stale`, the journal is the notice dedup, and
//! the operator notice fires at most once per schedule window.
use std::io::{Read, Seek, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

use crate::pid::Pid;
use chrono::DateTime;
use chrono::Utc;
use serde_json::json;
use serde_json::Value;

use crate::agents_config;
use crate::claims;
use crate::events::EventEmitter;
use crate::paths::AgentsHome;
use crate::spawn_gate;

const CLAIM_KEY: &str = "evals:scheduled-run";
/// The history tail the progress probe reads per growth event: several
/// minutes of rows at worst, never the whole 34 MB journal.
const TAIL_BYTES: u64 = 1_048_576;
const EXIT_USAGE: i32 = 2;
const USAGE: &str = "usage: fno-agent evals-arm --history <jsonl> --events <jsonl> --fno-bin <path> --schedule-days N --stale-days N [--summary-json <json|null>] [--questions-store <jsonl>] [--repo DIR] [--graph <path>] [--run --started <rfc3339> [--propose]] [--run-timeout-s S] [--run-progress-stale-s S] [--claims-root DIR]";

/// One JSON receipt line on stdout; the tick phase parses acted/skip_reason/detail.
fn receipt(acted: u8, skip_reason: Option<&str>, detail: &str) -> i32 {
    let line = json!({"acted": acted, "skip_reason": skip_reason, "detail": detail});
    println!("{}", serde_json::to_string(&line).unwrap_or_default());
    0
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

struct Opts {
    history: PathBuf,
    events: PathBuf,
    fno_bin: String,
    schedule_days: i64,
    stale_days: i64,
    summary_json: Option<String>,
    questions_store: Option<PathBuf>,
    run: bool,
    started: Option<String>,
    run_timeout_s: u64,
    /// The run-mode hang bound: reap the child when no this-run regression
    /// row lands for this long. The wall budget stays the backstop.
    run_progress_stale_s: u64,
    claims_root: Option<PathBuf>,
    repo: Option<PathBuf>,
    graph: Option<PathBuf>,
    /// The run-mode child's tier: the regression bank, or the capability leg.
    capability: bool,
    /// The propose-and-prove leg's detached child.
    propose: bool,
}

fn parse_args(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        history: PathBuf::new(),
        events: PathBuf::new(),
        fno_bin: String::new(),
        schedule_days: -1,
        stale_days: -1,
        summary_json: None,
        questions_store: None,
        run: false,
        started: None,
        run_timeout_s: 20_000,
        run_progress_stale_s: 2_700,
        claims_root: None,
        repo: None,
        graph: None,
        capability: false,
        propose: false,
    };
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].clone();
        i += 1;
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) => (n.to_string(), Some(v.to_string())),
            None => (arg.clone(), None),
        };
        let mut value = |what: &str| -> Result<String, String> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => match args.get(i).cloned() {
                    Some(v) => {
                        i += 1;
                        Ok(v)
                    }
                    None => Err(format!("evals-arm: {what} needs a value")),
                },
            }
        };
        match name.as_str() {
            "--history" => o.history = PathBuf::from(value("--history")?),
            "--events" => o.events = PathBuf::from(value("--events")?),
            "--fno-bin" => o.fno_bin = value("--fno-bin")?,
            "--schedule-days" => {
                o.schedule_days = value("--schedule-days")?
                    .parse()
                    .map_err(|_| "evals-arm: --schedule-days needs an integer".to_string())?;
            }
            "--stale-days" => {
                o.stale_days = value("--stale-days")?
                    .parse()
                    .map_err(|_| "evals-arm: --stale-days needs an integer".to_string())?;
            }
            "--summary-json" => o.summary_json = Some(value("--summary-json")?),
            "--questions-store" => {
                o.questions_store = Some(PathBuf::from(value("--questions-store")?))
            }
            "--run" => o.run = true,
            "--propose" => o.propose = true,
            "--started" => o.started = Some(value("--started")?),
            "--run-timeout-s" => {
                o.run_timeout_s = value("--run-timeout-s")?
                    .parse()
                    .map_err(|_| "evals-arm: --run-timeout-s needs an integer".to_string())?;
            }
            "--run-progress-stale-s" => {
                o.run_progress_stale_s =
                    value("--run-progress-stale-s")?.parse().map_err(|_| {
                        "evals-arm: --run-progress-stale-s needs an integer".to_string()
                    })?;
            }
            "--claims-root" => o.claims_root = Some(PathBuf::from(value("--claims-root")?)),
            "--repo" => o.repo = Some(PathBuf::from(value("--repo")?)),
            "--graph" => o.graph = Some(PathBuf::from(value("--graph")?)),
            "--tier" => match value("--tier")?.as_str() {
                "capability" => o.capability = true,
                "regression" => o.capability = false,
                other => return Err(format!("evals-arm: unknown --tier {other}")),
            },
            _ => return Err(format!("evals-arm: unknown flag {name}")),
        }
    }
    if o.history.as_os_str().is_empty()
        || o.events.as_os_str().is_empty()
        || o.fno_bin.is_empty()
        || o.schedule_days < 0
        || o.stale_days < 0
    {
        return Err("evals-arm: --history, --events, --fno-bin, --schedule-days and --stale-days are required".into());
    }
    if o.run && o.started.is_none() {
        return Err("evals-arm: --run needs --started".into());
    }
    Ok(o)
}

/// The checkout whose `evals/bank` the scheduled run grades. `fno doctor
/// evals run` resolves the bank from its cwd, and the launchd tick runs from
/// `$HOME`, so the child must be handed a repo: `--repo` when the caller
/// names one, else the plugin root, else the cwd or an ancestor, else the
/// first registered project that carries a bank. None means no bank
/// anywhere, and the tick skips instead of launching a run that can only
/// fail. The plugin root counts only as a git checkout: every task cuts a
/// disposable worktree from the root, so a staged copy grades all false.
fn bank_repo(o: &Opts) -> Option<PathBuf> {
    let has_bank = |root: &PathBuf| root.join("evals").join("bank").is_dir();
    if let Some(repo) = &o.repo {
        return Some(repo.clone()).filter(has_bank);
    }
    any_bank_repo()
}

/// The repo resolution minus the explicit `--repo` override: the plugin
/// root, the cwd and its ancestors, the registered projects - the first
/// checkout with a bank. The daemon's settle arm resolves the gate's repo
/// with this, since no caller hands it one.
pub(crate) fn any_bank_repo() -> Option<PathBuf> {
    let has_bank = |root: &PathBuf| root.join("evals").join("bank").is_dir();
    let plugin = crate::provider::plugin_root().filter(|root| root.join(".git").exists());
    let cwd = std::env::current_dir().ok();
    plugin
        .into_iter()
        .chain(
            cwd.iter()
                .flat_map(|c| c.ancestors().map(Path::to_path_buf)),
        )
        .chain(crate::backlog::settings::project_roots())
        .find(has_bank)
}

/// The spawn-gate readings the launch check reads: a durable stop and low
/// ram gate it, while the slot counters only annotate (the bank's reserved
/// slot launches at full fleet). Production reads the live counters; tests
/// inject them (`GateReading` in, no fs or `vm_stat` touched).
struct GateReading {
    slots: usize,
    max_live: u32,
    ram_gb: Option<f64>,
    min_free_gb: f64,
}

fn read_gate() -> GateReading {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut warnings: Vec<String> = Vec::new();
    let registry = AgentsHome::from_env().registry_json();
    GateReading {
        slots: spawn_gate::slot_count(&registry, &mut warnings),
        max_live: agents_config::max_live(&cwd),
        ram_gb: spawn_gate::available_ram_gb(),
        min_free_gb: agents_config::min_free_gb(&cwd),
    }
}

/// Newest prior `evals_stale` ts in the journal's last 500 lines, or None.
/// The journal IS the notice dedup: one operator notice per schedule window
/// needs no state file of its own.
fn last_stale_ts(events: &Path) -> Option<DateTime<Utc>> {
    // Committed rows, newest first: the store commit is the write boundary,
    // so the dedup reads what a reader would see.
    let rows = crate::event_store::query_events(
        events,
        &crate::event_store::EventQuery {
            types: vec!["evals_stale".to_string()],
            ..Default::default()
        },
    )
    .ok()?;
    rows.iter()
        .rev()
        .filter_map(|r| serde_json::from_str::<Value>(&r.line).ok())
        .filter_map(|row| {
            row.get("ts")
                .and_then(Value::as_str)
                .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
        })
        .max()
        .map(|newest| newest.with_timezone(&Utc))
}

/// The bank's attention row lives on the fleet-task channel: a machine
/// chore whose row names the command that clears it, deduped by lane + key
/// + cwd, so a journaling tick every 480s still files exactly one row.
/// It closes on evidence only - the bank recorded rows (run mode) or reads
/// fresh (tick mode) - never on intent.
const TASK_LANE: &str = "evals";
const TASK_KEY: &str = "regression-bank";
const TASK_RUN: &str = "fno doctor evals run --tier regression -y";

/// The store the row files into: the explicit `--questions-store` when the
/// caller names one, else the agents home's inbox index, or None when this
/// process declares no agents home (a test process with no root files
/// nowhere rather than inventing one out of ambient $HOME).
fn bank_task_store(o: &Opts) -> Option<PathBuf> {
    o.questions_store.clone().or_else(|| {
        AgentsHome::from_env_opt().map(|home| crate::provider_cap::questions_path(&home))
    })
}

fn file_bank_task(o: &Opts, age_days: Option<f64>, reason: &str, detail: &str) {
    // The attention row tracks an escalation-grade bank only: run-mode
    // plumbing failures on a fresh bank are journal data, not a chore, and
    // an unreadable age asserts nothing. The summary, forwarded to run mode
    // with its argv, supplies the age when the caller has none.
    let summary = parse_summary(o.summary_json.as_deref());
    let age = age_days.or(summary.age_days);
    let escalates = summary.never_ran || age.map_or(false, |a| a > 2.0 * o.stale_days as f64);
    if !escalates {
        return;
    }
    let Some(store) = bank_task_store(o) else {
        return;
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let age_txt = age
        .map(|a| format!("{a:.0}d"))
        .unwrap_or_else(|| "unmeasured".into());
    if let Err(e) = crate::fleet_task::file_once(
        &store,
        TASK_LANE,
        TASK_KEY,
        &cwd.to_string_lossy(),
        &format!(
            "evals regression bank: last run {age_txt}, window {}d: {reason}: {}",
            o.schedule_days,
            truncate(detail, 120)
        ),
        Some(TASK_RUN),
        None,
    ) {
        eprintln!("evals-arm: fleet task refused: {e}");
    }
}

fn close_bank_task(o: &Opts, reason: &str) {
    let Some(store) = bank_task_store(o) else {
        return;
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let _ = crate::fleet_task::close(
        &store,
        TASK_LANE,
        TASK_KEY,
        &cwd.to_string_lossy(),
        reason,
        "evals-arm",
    );
}

/// The origin key the cohort-split redeclaration ask files under, deduped by
/// the open-node scan so one open node holds every later filing.
const COHORT_NODE_KEY: &str = "evals-cohort-split";

/// The one declaration field the tick reads.
#[derive(serde::Deserialize)]
struct CohortsPin {
    bank_rev: String,
}

/// The tick's pin check: a bank change voids the split, the redeclaration is
/// a person's act, so the tick files one keyed node the day it happens.
/// Malformed declarations return silently (the run gate warns); an unreadable
/// graph files nothing, as with the regression filing.
fn file_cohort_split_node(o: &Opts) {
    let Some(repo) = bank_repo(o) else {
        return;
    };
    let decl_path = repo.join("evals/bank/cohorts.yaml");
    let Ok(text) = std::fs::read_to_string(&decl_path) else {
        return;
    };
    // R1: the one field the tick reads, typed at the boundary; a missing or
    // non-string pin reads like the malformed declaration it is.
    let Ok(pin) = serde_yaml_ng::from_str::<CohortsPin>(&text) else {
        return;
    };
    let pinned = pin.bank_rev;
    if pinned.is_empty() || crate::eval_attempt::bank_same(&repo.to_string_lossy(), &pinned, "HEAD")
    {
        return;
    }
    let graph = o
        .graph
        .clone()
        .unwrap_or_else(|| crate::backlog::settings::graph_path_at(Some(repo.as_path())));
    let Some(open) = open_regression_keys(&graph, COHORT_NODE_KEY) else {
        return;
    };
    if open.contains(COHORT_NODE_KEY) {
        return;
    }
    let mut cmd = Command::new(&o.fno_bin);
    cmd.current_dir(&repo);
    cmd.args([
        "backlog",
        "idea",
        "Cohort split void: redeclare evals/bank/cohorts.yaml at the current bank",
        "--type",
        "bug",
        "--difficulty",
        "low",
        "--source-kind",
        "from_observation",
        "--origin-evidence",
        COHORT_NODE_KEY,
        // A daemon cannot answer the fold-or-separate prompt, and the
        // origin key decides which node a task owns.
        "--separate",
        "-J",
        "--details",
        &format!(
            "The declared cohort split pins bank rev {} but the bank changed since, so the split is void. Redeclare bank_rev in evals/bank/cohorts.yaml against the current bank, then re-run: fno doctor evals run --tier regression -y",
            pinned.chars().take(12).collect::<String>()
        ),
    ]).args(crate::backlog::create_cli::machine_filing_args("Repair failed evaluation coverage"))
    .stdin(Stdio::null());
    match crate::bounded_cmd::output_with_timeout_result(cmd, 30) {
        Ok(out) if out.status.success() => {}
        Ok(out) => eprintln!(
            "evals-arm: cohort-split redeclaration node refused: {}",
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(err) => eprintln!("evals-arm: cohort-split filing failed: {err}"),
    }
}

/// Journal `evals_stale`, file the bank's attention row, then notify at
/// most once per schedule window, the deleted phase's contract: the dedup
/// ts is read BEFORE emitting (this very row must not swallow the mail),
/// the notice rides a successful emit, and a notify failure never breaks
/// the caller. The attention row files on every call: it dedups itself,
/// and it must not inherit the notice's once-per-window bound.
fn journal_stale(o: &Opts, age_days: Option<f64>, never_ran: bool, reason: &str, detail: &str) {
    let last = last_stale_ts(&o.events);
    let emitted = EventEmitter::new(&o.events, "daemon")
        .emit(
            "evals_stale",
            &json!({
                "reason": reason,
                "detail": truncate(detail, 200),
                "age_days": age_days,
                "never_ran": never_ran,
                "window_days": o.schedule_days,
            }),
        )
        .is_ok();
    file_bank_task(o, age_days, reason, detail);
    if let Some(last) = last {
        if (Utc::now() - last).num_seconds() < o.schedule_days * 86_400 {
            return;
        }
    }
    if !emitted {
        // The journal is the rate bound: a notice without its receipt row is
        // unverifiable state. The next tick re-journals and notifies.
        return;
    }
    let _ = Command::new(&o.fno_bin)
        .args([
            "inbox",
            "notify",
            "fno evals stale",
            &format!(
                "{reason}: {}. Run: fno doctor evals run --tier regression -y",
                truncate(detail, 160)
            ),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The summary document the Python side passes inline (`--summary-json`):
/// `evals_health_summary()`'s JSON, or the literal `null` when it had no rows.
struct Summary {
    never_ran: bool,
    age_days: Option<f64>,
}

fn parse_summary(raw: Option<&str>) -> Summary {
    let value = match raw {
        None | Some("null") => Value::Null,
        Some(s) => serde_json::from_str(s).unwrap_or(Value::Null),
    };
    match value {
        Value::Null => Summary {
            never_ran: true,
            age_days: None,
        },
        v => Summary {
            never_ran: v.get("never_ran").and_then(Value::as_bool).unwrap_or(false),
            age_days: v.get("age_days").and_then(Value::as_f64),
        },
    }
}

/// Spawns the detached run-mode child and returns its pid; the seam tests
/// inject so no test needs the real binary to re-exec itself.
type Spawner<'a> = &'a dyn Fn(&[String]) -> Result<u32, String>;

pub(crate) fn self_exe() -> String {
    crate::agent_binary::resolve()
        .to_string_lossy()
        .into_owned()
}

/// kill(pid, 0): existence probe, no signal delivered. rc==0 reads as alive;
/// every error including EPERM (a foreign-owned live process) reads as dead.
/// Its callers only ever probe fno's own spawned children, so a foreign-owned
/// pid is never a live worker.
pub(crate) fn pid_alive(pid: u32) -> bool {
    Pid::new(pid).is_some_and(|p| p.probe())
}

/// The child argv, shared by the production spawner and the tests that
/// assert on it.
fn run_argv(o: &Opts, repo: &Path, started_rfc3339: &str) -> Vec<String> {
    run_argv_for(o, repo, started_rfc3339, o.capability)
}

fn run_argv_for(o: &Opts, repo: &Path, started_rfc3339: &str, capability: bool) -> Vec<String> {
    let mut argv = vec![
        self_exe(),
        "evals-arm".into(),
        "--run".into(),
        "--history".into(),
        o.history.to_string_lossy().into_owned(),
        "--events".into(),
        o.events.to_string_lossy().into_owned(),
        "--fno-bin".into(),
        o.fno_bin.clone(),
        "--schedule-days".into(),
        o.schedule_days.to_string(),
        "--stale-days".into(),
        o.stale_days.to_string(),
        "--run-timeout-s".into(),
        o.run_timeout_s.to_string(),
        "--run-progress-stale-s".into(),
        o.run_progress_stale_s.to_string(),
        "--started".into(),
        started_rfc3339.to_string(),
        "--repo".into(),
        repo.to_string_lossy().into_owned(),
    ];
    if capability {
        argv.push("--tier".into());
        argv.push("capability".into());
    }
    if let Some(sj) = &o.summary_json {
        argv.push("--summary-json".into());
        argv.push(sj.clone());
    }
    if let Some(store) = &o.questions_store {
        argv.push("--questions-store".into());
        argv.push(store.to_string_lossy().into_owned());
    }
    if let Some(graph) = &o.graph {
        argv.push("--graph".into());
        argv.push(graph.to_string_lossy().into_owned());
    }
    if let Some(root) = &o.claims_root {
        argv.push("--claims-root".into());
        argv.push(root.to_string_lossy().into_owned());
    }
    argv
}

/// Tick mode: the pr-watch evals leg.
fn run_tick_mode(
    o: &Opts,
    gate: &dyn Fn() -> GateReading,
    pause: &dyn Fn() -> crate::loops_pause::DispatchPause,
    spawner: Spawner<'_>,
) -> i32 {
    let claims_root = o.claims_root.clone().or_else(claims::global_claims_root);
    let summary = parse_summary(o.summary_json.as_deref());

    // 1. The cross-tick claim. Live holder: a run is in flight; Suspect/Stale:
    // the child died without a receipt - journal it, release, go again.
    match claims::status(CLAIM_KEY, claims_root.as_deref()) {
        (claims::ClaimState::Live, _) => {
            return receipt(0, Some("in_flight"), "a scheduled run holds the claim")
        }
        (claims::ClaimState::Corrupted, _) => {
            return receipt(
                0,
                Some("claim_corrupted"),
                "claim file unreadable; left for force-release",
            )
        }
        (state, Some(rec))
            if matches!(
                state,
                claims::ClaimState::Suspect | claims::ClaimState::Stale
            ) =>
        {
            let holder = rec.holder.clone();
            journal_stale(
                o,
                summary.age_days,
                summary.never_ran,
                "error",
                "scheduled run died without a receipt",
            );
            let _ = claims::release(CLAIM_KEY, &holder, claims_root.as_deref(), None);
        }
        _ => {}
    }

    // 2. The demand read: is the newest regression run older than the window?
    // No summary and never_ran are both DUE; an unreadable age neither
    // asserts staleness nor spends budget.
    let age_days = summary.age_days;
    if !summary.never_ran && age_days.is_none() {
        return receipt(
            0,
            Some("age_unknown"),
            "history carries no readable regression timestamp",
        );
    }

    // Independent of the launch decision; see file_cohort_split_node.
    file_cohort_split_node(o);

    if !summary.never_ran && age_days.map_or(false, |a| a <= o.schedule_days as f64) {
        close_bank_task(o, "bank-fresh");
        return receipt(
            0,
            Some("fresh"),
            &format!(
                "age {:.0}d <= {}d window",
                age_days.unwrap_or(0.0),
                o.schedule_days
            ),
        );
    }
    let escalates = summary.never_ran || age_days.map_or(false, |a| a > 2.0 * o.stale_days as f64);

    let Some(repo) = bank_repo(o) else {
        let detail = "no evals/bank in the cwd or any registered project";
        // No bank and no earlier run is a user's project: nothing is overdue
        // and no command there can help, so the receipt is the whole answer.
        // A bank that ran before and is gone still escalates.
        if escalates && !summary.never_ran {
            journal_stale(o, age_days, summary.never_ran, "no_bank", detail);
        }
        return receipt(0, Some("no_bank"), detail);
    };

    // 3. The gate, read-only: a durable stop outranks everything, and low
    // ram still gates. The slot counters do not - the bank's reserved slot
    // launches at a full fleet, and the cross-tick claim keeps it to one
    // run, so `fleet_full` can never starve the bank again. The fleet
    // tests-stop gates too: a bank launched into it grades parked cargos.
    let g = gate();
    let hold = pause();
    let at_capacity = g.slots >= g.max_live as usize;
    let gate_refusal = if hold.is_paused() {
        Some((hold.skip_reason(), hold.detail()))
    } else if let Some(line) = crate::gate::fleet_incident::tests_hold_line() {
        Some(("fleet_stop", line))
    } else {
        g.ram_gb.and_then(|ram| {
            (ram < g.min_free_gb).then(|| {
                (
                    "ram",
                    format!(
                        "spawn gate refused: ram {ram:.1}GB below min {:.1}GB",
                        g.min_free_gb
                    ),
                )
            })
        })
    };
    if let Some((skip, detail)) = gate_refusal {
        if escalates {
            journal_stale(o, age_days, summary.never_ran, "gate", &detail);
        }
        return receipt(0, Some(skip), &detail);
    }

    // 4. Detached launch, then the cross-tick claim on the child's pid.
    let started = Utc::now().to_rfc3339();
    let argv = run_argv(o, &repo, &started);
    match spawner(&argv) {
        Err(e) => {
            if escalates {
                journal_stale(
                    o,
                    age_days,
                    summary.never_ran,
                    "error",
                    &format!("could not launch run mode: {e}"),
                );
            }
            receipt(
                0,
                Some("spawn_failed"),
                &format!("could not launch run mode: {e}"),
            )
        }
        Ok(pid) => {
            let opts = claims::AcquireOpts {
                host: None,
                pid: Some(pid),
                pid_unavailable: false,
                ttl_ms: Some((o.run_timeout_s as i64 + 600) * 1000),
                reason: Some("evals scheduled regression run".into()),
                metadata: None,
                pid_provenance: None,
                identity: None,
                root: claims_root.clone(),
                events_dir: None,
            };
            let held = matches!(
                claims::acquire(CLAIM_KEY, &pid.to_string(), opts),
                claims::AcquireOutcome::Acquired(_)
            );
            // A child that fails fast can release before this acquire lands,
            // pinning the claim to a dead pid until the next tick notices.
            // Re-probe now; if it already exited, drop the claim instead.
            if held && !pid_alive(pid) {
                let _ = claims::release(CLAIM_KEY, &pid.to_string(), claims_root.as_deref(), None);
                return receipt(
                    0,
                    Some("child_exited"),
                    "run child exited before the claim landed; the next tick re-arms",
                );
            }
            let claim_note = if held { "" } else { " (claim held elsewhere)" };
            let reserve_note = if at_capacity {
                " on the evals reservation (fleet full)"
            } else {
                ""
            };
            receipt(
                1,
                None,
                &format!("launched pid {pid}{claim_note}{reserve_note}"),
            )
        }
    }
}

/// The pid probe is only honest for same-machine holders; the claim carried
/// one pid, so a stale-free read means the child released or died - both are
/// "the claim is free" to the next tick (it re-arms either way).

// -- Run mode -----------------------------------------------------------------

/// The ts of a this-run row: regression tier, baseline variant, appended at
/// or after `started`. One predicate for rows_since and the probe.
fn run_row_ts(r: &Value, started: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if r.get("tier").and_then(Value::as_str) != Some("regression") {
        return None;
    }
    let baseline = match r.get("variant") {
        None | Some(Value::Null) => true,
        Some(Value::String(v)) => v == "baseline",
        _ => false,
    };
    if !baseline {
        return None;
    }
    let ts = r.get("ts").and_then(Value::as_str)?;
    let dt = DateTime::parse_from_rfc3339(ts).ok()?;
    (dt.with_timezone(&Utc) >= started).then_some(dt.with_timezone(&Utc))
}

/// The newest ts among this run's regression rows (tier regression, baseline
/// variant, appended at or after `started`) in the file's last `tail` bytes,
/// complete lines only. The predicate is `rows_since`'s, read from a tail
/// window so a 34 MB journal is never reparsed whole on the 200 ms poll.
fn newest_run_row_ts(history: &Path, started: DateTime<Utc>, tail: u64) -> Option<DateTime<Utc>> {
    let mut file = std::fs::File::open(history).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let from = len.saturating_sub(tail);
    let mut buf = Vec::new();
    file.seek(std::io::SeekFrom::Start(from)).ok()?;
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let skip = if from > 0 {
        text.find('\n').map(|i| i + 1).unwrap_or(text.len())
    } else {
        0
    };
    text[skip..]
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|r| run_row_ts(&r, started))
        .max()
}

/// The run's progress probe: newest this-run row ts from the history tail,
/// refreshed only when the file grows, so a quiet 34 MB journal is never
/// reparsed whole on the 200 ms poll.
struct TailProgress {
    history: PathBuf,
    last_len: u64,
    newest: Option<DateTime<Utc>>,
}

impl TailProgress {
    fn new(history: &Path) -> Self {
        Self {
            history: history.to_path_buf(),
            last_len: 0,
            newest: None,
        }
    }

    /// True when a this-run row newer than any seen before landed. The file
    /// size gates the tail parse: a quiet file is never reparsed, and a
    /// foreign append parses to no this-run row, so neither moves the
    /// progress clock.
    fn saw_new_row(&mut self, started: DateTime<Utc>) -> bool {
        let Ok(meta) = std::fs::metadata(&self.history) else {
            return false;
        };
        let len = meta.len();
        if len == self.last_len {
            return false;
        }
        self.last_len = len;
        match newest_run_row_ts(&self.history, started, TAIL_BYTES) {
            Some(t) if self.newest.map_or(true, |p| t > p) => {
                self.newest = Some(t);
                true
            }
            _ => false,
        }
    }
}
/// Regression rows appended at or after `started`, attributed by each row's
/// own ts (a concurrent writer's rows carry their own ts and stay out of this
/// run's receipt). Variant: absent reads as baseline.
fn rows_since(history: &Path, started: DateTime<Utc>) -> Vec<Value> {
    let text = match std::fs::read_to_string(history) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|r| run_row_ts(r, started).is_some())
        .collect()
}

const NODE_KEY_PREFIX: &str = "evals-regression:";

/// One graded failure, with the journal anchor a later auditor greps for.
/// `anchor` is empty when the evidence is synthesized (the gate's compare
/// verdict), not one graded history row.
#[derive(Clone, Debug)]
pub(crate) struct GradedFailure {
    pub reason: String,
    pub anchor: String,
}

/// task_id -> its first graded failure in these rows.
fn graded_failures(rows: &[Value]) -> std::collections::BTreeMap<String, GradedFailure> {
    let mut out = std::collections::BTreeMap::new();
    for r in rows {
        let failed = r.get("pass") == Some(&Value::Bool(false))
            && crate::eval_attempt::classify(r, None).status == "graded";
        if let (true, Some(task)) = (failed, r.get("task_id").and_then(Value::as_str)) {
            out.entry(task.to_string())
                .or_insert_with(|| GradedFailure {
                    reason: r
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    anchor: row_anchor(r),
                });
        }
    }
    out
}

/// The audit anchor for one graded row: attempt id, run id and ts, present
/// parts only. A filed node without it costs a nine-source audit to verify.
fn row_anchor(r: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (key, label) in [("attempt_id", "attempt"), ("run_id", "run"), ("ts", "ts")] {
        if let Some(v) = r.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()) {
            parts.push(format!("{label} {v}"));
        }
    }
    parts.join(", ")
}

/// Origin keys of the open nodes under one origin-key prefix. None on an
/// unreadable graph: the caller then files nothing, because a duplicate per
/// run is the worse error and a task still failing gets its node on the next
/// run.
fn open_regression_keys(graph: &Path, prefix: &str) -> Option<std::collections::BTreeSet<String>> {
    let rows = origin_key_rows(graph, prefix).ok()?;
    Some(
        rows.iter()
            .filter(|n| {
                !matches!(
                    n.get("status").and_then(Value::as_str),
                    Some("done" | "superseded")
                )
            })
            .filter_map(|n| n.get("origin_evidence").and_then(Value::as_str))
            .map(str::to_string)
            .collect(),
    )
}

pub(crate) fn origin_key_rows(
    graph: &Path,
    prefix: &str,
) -> Result<Vec<std::collections::BTreeMap<String, Value>>, String> {
    let ids = crate::backlog::ids_by_origin(graph, prefix).map_err(|e| e.to_string())?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    crate::graph_store::read_rows_where(
        graph,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(ids),
                ..Default::default()
            },
            fields: Some(
                ["id", "status", "origin_evidence", "completed_at"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())
    .map(|rows| {
        rows.into_iter()
            .filter(|n| {
                n.get("origin_evidence")
                    .and_then(Value::as_str)
                    .is_some_and(|k| k.starts_with(prefix))
            })
            .filter_map(|row| {
                row.as_object()
                    .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            })
            .collect()
    })
}

/// File one node per failing task with no open node. Returns (filed, refused).
fn file_regression_nodes(o: &Opts, rows: &[Value]) -> (Vec<String>, Vec<String>) {
    let repo = bank_repo(o);
    file_failure_nodes(
        &o.fno_bin,
        repo.as_deref(),
        o.graph.as_deref(),
        graded_failures(rows),
        "The scheduled regression bank",
    )
}

/// One node per task, keyed by origin, so every eval leg shares one dedup.
pub(crate) fn file_failure_nodes(
    fno_bin: &str,
    repo: Option<&Path>,
    graph: Option<&Path>,
    failures: std::collections::BTreeMap<String, GradedFailure>,
    source: &str,
) -> (Vec<String>, Vec<String>) {
    if failures.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let graph = graph
        .map(Path::to_path_buf)
        .unwrap_or_else(|| crate::backlog::settings::graph_path_at(repo));
    let Some(open) = open_regression_keys(&graph, NODE_KEY_PREFIX) else {
        return (Vec::new(), failures.into_keys().collect());
    };
    let (mut filed, mut refused) = (Vec::new(), Vec::new());
    for (task, failure) in failures {
        let key = format!("{NODE_KEY_PREFIX}{task}");
        if open.contains(&key) {
            continue;
        }
        let title = format!("Eval regression: {task} failed its grade");
        let evidence = if failure.anchor.is_empty() {
            String::new()
        } else {
            format!(" Evidence: {}.", failure.anchor)
        };
        let details = format!(
            "{source} graded {task} as failed: {}.{evidence} Read history with: fno doctor evals report.",
            truncate(&failure.reason, 300)
        );
        let mut cmd = Command::new(fno_bin);
        if let Some(repo) = repo {
            cmd.current_dir(repo);
        }
        cmd.args([
            "backlog",
            "idea",
            &title,
            "--type",
            "bug",
            "--difficulty",
            "low",
            "--source-kind",
            "from_observation",
            "--origin-evidence",
            &key,
            // A daemon cannot answer the fold-or-separate prompt, and the
            // origin key decides which node a task owns.
            "--separate",
            "-J",
            "--details",
            &details,
        ])
        .args(crate::backlog::create_cli::machine_filing_args(
            "Repair failed evaluation coverage",
        ))
        .stdin(Stdio::null());
        match crate::bounded_cmd::output_with_timeout_result(cmd, 30) {
            Ok(out) if out.status.success() => filed.push(task),
            Ok(out) => {
                eprintln!(
                    "evals-arm: filing refused: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                refused.push(task);
            }
            Err(err) => {
                eprintln!("evals-arm: filing failed: {err}");
                refused.push(task);
            }
        }
    }
    (filed, refused)
}

/// Drain a piped stream on a reader thread so a chatty child can never fill
/// the pipe and deadlock the bounded wait. The optional sink tees every
/// chunk to a file as it arrives; the returned buffer stays the in-memory
/// copy stderr_tail reads.
fn drain_to<R: std::io::Read>(mut pipe: R, sink: Option<std::fs::File>) -> Vec<u8> {
    let mut buf = Vec::new();
    match sink {
        Some(mut sink) => {
            let mut chunk = [0u8; 8192];
            let mut teeing = true;
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let Some(bytes) = chunk.get(..n) else {
                            break;
                        };
                        buf.extend_from_slice(bytes);
                        if teeing && sink.write_all(bytes).is_err() {
                            // The tee is best-effort: a failed write retires
                            // it and the drain keeps running, so the pipe
                            // never fills and the in-memory copy stays the
                            // error-detail source.
                            teeing = false;
                        }
                    }
                }
            }
        }
        None => {
            let _ = pipe.read_to_end(&mut buf);
        }
    }
    buf
}

/// The run's stdout carries the per-task progress lines, its stderr the
/// warnings and refusals; both tee into the one run log.
pub(crate) fn spawn_stdout_drain_to(
    pipe: std::process::ChildStdout,
    sink: Option<std::fs::File>,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || drain_to(pipe, sink))
}

pub(crate) fn spawn_stderr_drain_to(
    child: &mut std::process::Child,
    sink: Option<std::fs::File>,
) -> Option<std::thread::JoinHandle<Vec<u8>>> {
    child
        .stderr
        .take()
        .map(|pipe| std::thread::spawn(move || drain_to(pipe, sink)))
}

/// Drain without a tee; the capability leg keeps its old shape.
pub(crate) fn spawn_stderr_drain(
    child: &mut std::process::Child,
) -> Option<std::thread::JoinHandle<Vec<u8>>> {
    spawn_stderr_drain_to(child, None)
}

/// The run-mode log file: `<history parent>/evals-run/main.log`, the file
/// the hung-command checkin stats for progress, appended so a second run
/// continues it. None when the history path has no parent or the open fails:
/// the drain then buffers without the tee.
fn run_log_file(o: &Opts) -> Option<std::fs::File> {
    let dir = o.history.parent()?.join("evals-run");
    std::fs::create_dir_all(&dir).ok()?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("main.log"))
        .ok()
}

pub(crate) fn stderr_tail(buf: &[u8]) -> String {
    let text = String::from_utf8_lossy(buf);
    text.trim()
        .lines()
        .next_back()
        .map(|l| truncate(l, 200))
        .unwrap_or_default()
}

/// Set a setsid pre-exec hook so the child leads its own process group: a
/// signal aimed at the group can never boomerang onto this process.
pub(crate) fn setsid_hook(cmd: &mut Command) {
    // SAFETY: setsid() is async-signal-safe and takes no arguments; called
    // here it runs in the child after fork, before exec, single-threaded.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    };
}

/// Spawn `argv` as the leader of a brand-new session (the `test_run` pattern).
fn spawn_group(argv: &[String]) -> std::io::Result<std::process::Child> {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());
    setsid_hook(&mut cmd);
    cmd.spawn()
}

/// Run mode: the detached child. Runs the bank bounded by `--run-timeout-s`,
/// attributes rows, journals the outcome, always releases the claim.
fn run_run_mode(o: &Opts) -> i32 {
    let started = match o
        .started
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
    {
        Some(dt) => dt.with_timezone(&Utc),
        None => return receipt(0, Some("started_invalid"), "--started must be RFC3339"),
    };
    let claims_root = o.claims_root.clone().or_else(claims::global_claims_root);
    let t0 = Instant::now();
    let deadline = t0 + Duration::from_secs(o.run_timeout_s);

    let mut cmd = Command::new(&o.fno_bin);
    if let Some(repo) = bank_repo(o) {
        cmd.current_dir(repo);
    }
    // The trend and the alarm read nothing below this many grades per window.
    let repeat = crate::evals_trend::MIN_WINDOW_GRADES.to_string();
    cmd.args([
        "doctor",
        "evals",
        "run",
        "--tier",
        "regression",
        "--repeat",
        &repeat,
        "-y",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    setsid_hook(&mut cmd);
    let mut run = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            journal_stale(
                o,
                None,
                false,
                "error",
                &format!("could not spawn {}: {e}", o.fno_bin),
            );
            let _ = claims::release(
                CLAIM_KEY,
                &std::process::id().to_string(),
                claims_root.as_deref(),
                None,
            );
            return receipt(0, Some("run_failed"), &format!("could not spawn: {e}"));
        }
    };
    let run_log = run_log_file(o);
    let stdout_log = run_log.as_ref().and_then(|f| f.try_clone().ok());
    let stderr_log = run_log.as_ref().and_then(|f| f.try_clone().ok());
    let stdout_handle = run
        .stdout
        .take()
        .map(|pipe| spawn_stdout_drain_to(pipe, stdout_log));
    let stderr_handle = spawn_stderr_drain_to(&mut run, stderr_log);
    let progress_bound = Duration::from_secs(o.run_progress_stale_s);
    let mut probe = TailProgress::new(&o.history);
    let mut progress_at = t0;
    let mut progress_stale = false;
    let exit_code = loop {
        match run.try_wait() {
            Ok(Some(status)) => break Some(status.code().unwrap_or(-1)),
            Ok(None) => {
                if Instant::now() >= deadline {
                    break None;
                }
                if probe.saw_new_row(started) {
                    progress_at = Instant::now();
                }
                if progress_at.elapsed() >= progress_bound {
                    progress_stale = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(_) => break Some(-1),
        }
    };
    let duration_s = t0.elapsed().as_secs_f64();
    let _ = stdout_handle.map(std::thread::JoinHandle::join);
    let stderr_buf = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    let outcome: Result<(usize, usize), (&str, String)> = match exit_code {
        None => {
            // The child is its own group leader (setsid), so its pid is the group.
            Pid::kill_child_group(&run);
            let _ = run.wait();
            if progress_stale {
                Err((
                    "progress_stale",
                    format!(
                        "no regression row for {}s; killed at the progress bound",
                        o.run_progress_stale_s
                    ),
                ))
            } else {
                Err((
                    "timeout",
                    format!("killed at the {}s run budget", o.run_timeout_s),
                ))
            }
        }
        Some(code) if code != 0 => Err((
            "error",
            format!("exit {code}: {}", stderr_tail(&stderr_buf)),
        )),
        Some(_) => {
            let rows = rows_since(&o.history, started);
            if rows.is_empty() {
                Err((
                    "no_rows",
                    "run exited 0 but appended no history rows".into(),
                ))
            } else {
                let task_ids: std::collections::BTreeSet<String> = rows
                    .iter()
                    .filter_map(|r| r.get("task_id").and_then(Value::as_str).map(str::to_string))
                    .collect();
                let passes = rows
                    .iter()
                    .filter(|r| r.get("pass") == Some(&Value::Bool(true)))
                    .count();
                Ok((task_ids.len(), passes))
            }
        }
    };

    let _ = claims::release(
        CLAIM_KEY,
        &std::process::id().to_string(),
        claims_root.as_deref(),
        None,
    );
    match outcome {
        Ok((task_count, passes)) => {
            close_bank_task(o, "bank-ran");
            let summary = parse_summary(o.summary_json.as_deref());
            let (filed, refused) = file_regression_nodes(o, &rows_since(&o.history, started));
            let _ = EventEmitter::new(&o.events, "daemon").emit(
                "evals_scheduled_run",
                &json!({
                    "task_count": task_count,
                    "passes": passes,
                    "duration_s": (duration_s * 1000.0).round() / 1000.0,
                    "age_days_before": summary.age_days,
                    "window_days": o.schedule_days,
                    "regression_nodes_filed": filed,
                    "regression_nodes_refused": refused,
                }),
            );
            receipt(
                1,
                None,
                &format!(
                    "{task_count} task(s), {passes}/{} pass, {duration_s:.0}s",
                    task_count
                ),
            )
        }
        Err((reason, detail)) => {
            journal_stale(o, None, false, reason, &detail);
            receipt(0, Some(reason), &detail)
        }
    }
}

/// Whether a gate run may launch now: no dispatch pause, no runaway brake,
/// and free RAM at the spawn gate's floor. The arm tick and `gate-run` ask the
/// same question.
pub(crate) fn launch_admitted() -> bool {
    let g = read_gate();
    let hold = crate::loops_pause::dispatch_pause();
    // The runaway brake refuses every worker spawn, so a batch
    // launched under it grades nothing: the work stays queued.
    let brake = crate::machine_watch::brake_holds();
    if let Some(line) = &brake {
        eprintln!("evals-arm: gate launches wait: {line}");
    }
    !hold.is_paused() && brake.is_none() && g.ram_gb.map_or(true, |r| r >= g.min_free_gb)
}

/// `fno-agent evals-arm`: one JSON receipt line, exit 0; usage errors exit 2.
pub fn run_evals_arm(args: &[String]) -> i32 {
    let o = match parse_args(args) {
        Ok(o) => o,
        Err(msg) => {
            eprintln!("{msg}");
            eprintln!("{USAGE}");
            return EXIT_USAGE;
        }
    };
    if o.run && o.propose {
        run_propose_mode(&o)
    } else if o.run && o.capability {
        run_capability_mode(&o)
    } else if o.run {
        run_run_mode(&o)
    } else {
        if let Some(repo) = bank_repo(&o) {
            let can_launch = launch_admitted();
            crate::evals_gate::tick(
                &o.history,
                &o.fno_bin,
                &repo,
                o.graph.as_deref(),
                can_launch,
            );
            let now = Utc::now();
            let leg = leg_for(&o, &repo);
            let argv = run_argv_for(&o, &repo, &now.to_rfc3339(), true);
            let seen = crate::evals_capability::tick(&leg, now, can_launch, &argv, &spawn_detached);
            if !matches!(seen, "fresh" | "in_flight") {
                eprintln!("evals-arm: capability leg: {seen}");
            }
            // One heavy leg per tick: a capability launch this tick holds
            // the propose cycle to the next.
            let mut pargv = run_argv_for(&o, &repo, &now.to_rfc3339(), false);
            pargv.push("--propose".into());
            let pcan = can_launch && seen != "launched";
            let pseen = crate::evals_propose::tick(&leg, now, pcan, &pargv, &|a: &[String]| {
                spawn_detached(a).ok()
            });
            if !matches!(pseen, "fresh" | "in_flight") {
                eprintln!("evals-arm: propose leg: {pseen}");
            }
        }
        run_tick_mode(
            &o,
            &read_gate,
            &crate::loops_pause::dispatch_pause,
            &spawn_detached,
        )
    }
}

fn leg_for<'a>(o: &'a Opts, repo: &'a Path) -> crate::evals_capability::Leg<'a> {
    crate::evals_capability::Leg {
        history: &o.history,
        repo,
        window_days: o.schedule_days,
        run_timeout_s: o.run_timeout_s,
        claims_root: o.claims_root.as_deref(),
    }
}

/// Run mode for `--propose`: the detached propose cycle child.
fn run_propose_mode(o: &Opts) -> i32 {
    let Some(repo) = bank_repo(o) else {
        return receipt(0, Some("propose_args"), "needs a bank");
    };
    let r = crate::evals_propose::Run {
        leg: leg_for(o, &repo),
    };
    match crate::evals_propose::run_leg(&r) {
        0 => receipt(1, None, "propose leg settled"),
        _ => receipt(0, Some("propose_failed"), "propose leg failed; see stderr"),
    }
}

/// Run mode for `--tier capability`: the weekly leg and its graduation PR.
fn run_capability_mode(o: &Opts) -> i32 {
    let started = o
        .started
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let (Some(started), Some(repo)) = (started, bank_repo(o)) else {
        return receipt(0, Some("capability_args"), "needs --started and a bank");
    };
    let r = crate::evals_capability::Run {
        leg: leg_for(o, &repo),
        events: &o.events,
        fno_bin: &o.fno_bin,
        started,
    };
    crate::evals_capability::run(&r);
    receipt(1, None, "capability leg settled")
}

/// The production spawner: the run-mode child in a new session, stdio null.
fn spawn_detached(argv: &[String]) -> Result<u32, String> {
    spawn_group(argv).map(|c| c.id()).map_err(|e| e.to_string())
}

// -- Tests --------------------------------------------------------------------

#[cfg(test)]
mod tests;
