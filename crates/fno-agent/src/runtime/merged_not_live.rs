//! The merged-not-live arm: a merged crates/ fix the deployed build lacks
//! is a condition on the fleet signal table, and this arm is its remedy.
//!
//! The reading is the lead beat's own (`install_drift::reading`): the
//! deployed `fno-agent`'s crates rev against the source checkout's. A stale
//! reading opens the key and waits one CI publish cycle, since the post-merge
//! sync installs the build itself when it runs. Past the grace the arm runs
//! `fno update --published`, which installs the newest build CI
//! published and never compiles: main's head build rarely publishes, because
//! every merge cancels the build in flight. A pass that moves the deployed
//! rev notifies once and restarts the daemon where the autonomy policy lets
//! it restart unattended. A pass that moves nothing waits another cycle,
//! quietly.
//!
//! Each daemon start runs the costly sweeps again, so the install also waits
//! until the daemon has been up [`MIN_UPTIME`]. The restart follows the
//! install, so the commands and the daemon stay on one build. A failed install
//! or a daemon that crashed waits for the publish cycle alone.
//!
//! `fno update` refuses this arm during an install hold. The arm reads the hold
//! first, so its tick names the hold and the key stays open for the lift.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::backlog::install_hold::{self, Reading};
use crate::signal::{self, Store, MERGED_NOT_LIVE};

pub const MERGED_NOT_LIVE_INTERVAL_S: u64 = 600;

/// One CI publish cycle: the build lands about 30 minutes after the merge.
const PUBLISH_CYCLE_S: i64 = 1800;
/// How long a daemon runs before it replaces itself.
const MIN_UPTIME: Duration = Duration::from_secs(7_200);
const UPDATE_BUDGET_S: u64 = 1200;
const OPEN: &str = "open";
const FAILED: &str = "install-failed";
const OWNER: &str = "daemon";

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Open,
    Wait,
    Install,
}

/// `age` is seconds since the key opened, None when it is not open. `up` is
/// how long this daemon has run, and `urgent` spares it the wait for it.
fn decide(age: Option<i64>, up: Duration, urgent: bool) -> Step {
    match age {
        None => Step::Open,
        Some(a) if a < PUBLISH_CYCLE_S => Step::Wait,
        Some(_) if up < MIN_UPTIME && !urgent => Step::Wait,
        Some(_) => Step::Install,
    }
}

/// Whether a daemon crashed within [`MIN_UPTIME`]: a start whose predecessor
/// wrote no exit. The newest build can hold the fix, so an unread store counts
/// as a crash.
fn crashed_lately(home: &crate::paths::AgentsHome, now: i64) -> bool {
    const LOOKBACK_S: i64 = 7 * 86_400;
    let query = crate::event_store::EventQuery {
        types: vec!["daemon_started".to_string(), "daemon_exited".to_string()],
        since_ms: Some((now - LOOKBACK_S) * 1_000),
        ..Default::default()
    };
    let since_ms = (now - MIN_UPTIME.as_secs() as i64) * 1_000;
    crate::event_store::query_events(&home.events_jsonl(), &query).map_or(true, |rows| {
        rows.windows(2).any(|pair| {
            pair.iter().all(|row| row.r#type == "daemon_started")
                && pair.iter().any(|row| row.ts_ms >= since_ms)
        })
    })
}

fn bin_beside(name: &str) -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?.parent()?.join(name);
    path.is_file().then_some(path)
}

/// Why an install or its restart did not land.
#[derive(Debug)]
enum InstallError {
    NoBinary(&'static str),
    TimedOut,
    Exit { code: Option<i32>, tail: String },
    Spawn(std::io::Error),
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoBinary(name) => write!(f, "{name} is not beside the daemon"),
            Self::TimedOut => write!(f, "fno update did not answer in time"),
            Self::Exit { code, tail } => write!(f, "fno update exited {code:?}: {tail}"),
            Self::Spawn(e) => write!(f, "the daemon restart did not start: {e}"),
        }
    }
}

fn deployed_rev(cwd: &Path) -> Option<String> {
    let reading = crate::install_drift::reading(cwd).ok()?;
    crate::install_drift::parse_drift(&reading).binary_rev
}

/// Install the newest published build and leave the daemon running. Answers the
/// new deployed rev, None when nothing newer is published. `before` is the
/// deployed rev the pass opened on.
fn install(cwd: &Path, before: &str) -> Result<Option<String>, InstallError> {
    let fno = bin_beside("fno").ok_or(InstallError::NoBinary("fno"))?;
    let mut update = Command::new(fno);
    update
        .args(["update", "--published", "--no-restart"])
        .current_dir(cwd);
    let out = crate::bounded_cmd::output_with_timeout(update, UPDATE_BUDGET_S)
        .ok_or(InstallError::TimedOut)?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail = err.lines().last().unwrap_or("").trim().to_string();
        return Err(InstallError::Exit {
            code: out.status.code(),
            tail,
        });
    }
    Ok(deployed_rev(cwd).filter(|after| after != before))
}

fn restart() -> Result<(), InstallError> {
    let agent = bin_beside("fno-agent").ok_or(InstallError::NoBinary("fno-agent"))?;
    let mut restart = Command::new(agent);
    restart
        .args(["restart", "--if-drifted"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    std::os::unix::process::CommandExt::process_group(&mut restart, 0);
    crate::old_spelling::hand_over(&mut restart);
    restart.spawn().map_err(InstallError::Spawn)?;
    crate::runtime::arm_pass::note_launch();
    Ok(())
}

/// What one pass did.
#[derive(Default)]
struct Outcome {
    acted: u64,
    skip: Option<&'static str>,
    /// What the skip names beyond its reason.
    detail: Option<String>,
    /// Set when this pass restarts the daemon, naming both builds.
    self_restart: Option<String>,
}

impl Outcome {
    fn skipped(why: &'static str) -> Self {
        Self {
            skip: Some(why),
            ..Self::default()
        }
    }
}

/// The skip an install hold asks for, None when nothing holds.
fn held(reading: Reading) -> Option<Outcome> {
    let (why, detail) = match reading {
        Reading::Clear => return None,
        Reading::Held(line) => ("install_hold", line),
        Reading::Unreadable(error) => ("install_hold_unreadable", error),
    };
    Some(Outcome {
        detail: Some(detail),
        ..Outcome::skipped(why)
    })
}

fn pass(cwd: &Path, home: &crate::paths::AgentsHome, up: Duration, now: i64) -> Outcome {
    let Ok(reading) = crate::install_drift::reading(cwd) else {
        return Outcome::skipped("unreadable");
    };
    let drift = crate::install_drift::parse_drift(&reading);
    if drift.status.as_deref() != Some("stale") {
        return Outcome::skipped("fresh");
    }
    let (Some(deployed), Some(store)) = (drift.binary_rev.clone(), Store::from_env()) else {
        return Outcome::skipped("no_store");
    };
    let cond = signal::condition(MERGED_NOT_LIVE, cwd);
    // Keyed on the deployed rev: a merge moves the source rev and would
    // restart the grace, so a fleet merging faster than one cycle never
    // reached the install.
    let key = format!("merged-not-live:{deployed}");
    let snap = store.read();
    let failed = snap.opened(&key, FAILED);
    let age = failed
        .or_else(|| snap.opened(&key, OPEN))
        .map(|opened| now - opened);
    let urgent = failed.is_some() || (up < MIN_UPTIME && crashed_lately(home, now));
    let mut outcome = Outcome {
        acted: 1,
        ..Outcome::default()
    };
    let step = decide(age, up, urgent);
    if step == Step::Install {
        if let Some(skip) = held(install_hold::read()) {
            return skip;
        }
    }
    match step {
        Step::Wait => return Outcome::skipped("waiting"),
        Step::Open => store.record(&cond, &[key], OPEN, OWNER, now),
        Step::Install => match install(cwd, &deployed) {
            Ok(None) => {
                store.resolve(&key, now);
                store.record(&cond, &[key], OPEN, OWNER, now);
                return Outcome::skipped("nothing_newer");
            }
            Ok(Some(after)) => {
                store.resolve(&key, now);
                let tail = if crate::autonomy_policy::restart_allowed(cwd) {
                    outcome.self_restart = Some(format!("self-restart from {deployed} to {after}"));
                    "The daemon is restarting onto it."
                } else {
                    "The autonomy policy holds the daemon restart: run `fno restart --if-drifted`."
                };
                crate::operator_notice::notify_operator(
                    "fno: installed the newest published main build",
                    &format!("A merged crates/ change was not live for a publish cycle. {tail}"),
                    None,
                );
            }
            Err(why) => {
                store.resolve(&key, now);
                store.speak(&cond, &key, FAILED, OWNER, now);
                if failed.is_none() {
                    crate::operator_notice::notify_operator(
                        "fno: installing the newest published main build failed",
                        &why.to_string(),
                        None,
                    );
                }
            }
        },
    }
    outcome
}

pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
    config_cwd: PathBuf,
    started: Instant,
}

impl Arm {
    pub fn new(config_cwd: PathBuf) -> Self {
        Self {
            last_tick: Mutex::new(None),
            in_flight: Arc::new(AtomicBool::new(false)),
            config_cwd,
            started: Instant::now(),
        }
    }
}

struct InFlight(Arc<AtomicBool>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub fn maybe_tick(arm: &Arm, home: crate::paths::AgentsHome) {
    {
        let mut last = arm.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(MERGED_NOT_LIVE_INTERVAL_S))
            || arm
                .in_flight
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    let cwd = arm.config_cwd.clone();
    let up = arm.started.elapsed();
    std::thread::spawn(move || {
        let _pass = crate::runtime::arm_pass::Pass::enter(
            "merged_not_live",
            std::time::Duration::from_secs(MERGED_NOT_LIVE_INTERVAL_S),
        );
        let _gate = InFlight(flag);
        let outcome = pass(&cwd, &home, up, signal::now_epoch());
        if let Err(e) = home.ensure_root() {
            eprintln!("merged_not_live: agents home not ready (non-fatal): {e}");
        }
        let journal = crate::loop_runtime::Journal::new_raw(
            home.events_jsonl(),
            crate::daemon::global_events_path(&home),
        );
        crate::tick_ledger::emit_tick(
            &journal,
            "merged_not_live",
            crate::tick_ledger::SCHED_DAEMON,
            outcome.acted,
            outcome.skip,
            outcome
                .self_restart
                .as_deref()
                .or(outcome.detail.as_deref()),
            MERGED_NOT_LIVE_INTERVAL_S,
        );
        // The row lands first: the restart ends this process.
        if outcome.self_restart.is_some() {
            if let Err(why) = restart() {
                crate::operator_notice::notify_operator(
                    "fno: the daemon did not restart onto its new build",
                    &format!("{why}. Run `fno restart --if-drifted`."),
                    None,
                );
            }
        }
    });
}

#[cfg(test)]
#[path = "merged_not_live_tests.rs"]
mod tests;
