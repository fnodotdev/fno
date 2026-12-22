//! The merged-not-live arm: a merged crates/ fix the deployed build lacks
//! is a condition on the fleet signal table, and this arm is its remedy.
//!
//! The reading is the lead beat's own (`install_drift::reading`): the
//! deployed `fno-agent`'s crates rev against the source checkout's. A stale
//! reading opens the key and waits one CI publish cycle, since the post-merge
//! sync installs the build itself when it runs. Past the grace the arm runs
//! `fno doctor update --published`, which installs the newest build CI
//! published and never compiles: main's head build rarely publishes, because
//! every merge cancels the build in flight. A pass that moves the deployed
//! rev notifies once and restarts the daemon where the autonomy policy lets
//! it restart unattended. A pass that moves nothing waits another cycle,
//! quietly.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::signal::{self, Store, MERGED_NOT_LIVE};

pub const MERGED_NOT_LIVE_INTERVAL_S: u64 = 600;

/// One CI publish cycle: the build lands about 30 minutes after the merge.
const PUBLISH_CYCLE_S: i64 = 1800;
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

/// `age` is seconds since the key opened, None when it is not open.
fn decide(age: Option<i64>) -> Step {
    match age {
        None => Step::Open,
        Some(a) if a < PUBLISH_CYCLE_S => Step::Wait,
        Some(_) => Step::Install,
    }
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
            Self::TimedOut => write!(f, "fno doctor update did not answer in time"),
            Self::Exit { code, tail } => write!(f, "fno doctor update exited {code:?}: {tail}"),
            Self::Spawn(e) => write!(f, "the daemon restart did not start: {e}"),
        }
    }
}

/// What one install pass did to the deployed build.
#[derive(Debug, PartialEq, Eq)]
enum Installed {
    /// The deployed rev did not move: nothing newer is published.
    Nothing,
    /// The deployed rev moved. `restarted` is true when a daemon restart
    /// was started, false when the autonomy policy held it.
    Moved { restarted: bool },
}

fn deployed_rev(cwd: &Path) -> Option<String> {
    let reading = crate::install_drift::reading(cwd).ok()?;
    crate::install_drift::parse_drift(&reading).binary_rev
}

/// Install the newest published build, then restart the daemon where policy
/// allows. `before` is the deployed rev the pass opened on.
fn install_and_restart(cwd: &Path, before: Option<&str>) -> Result<Installed, InstallError> {
    let fno = bin_beside("fno").ok_or(InstallError::NoBinary("fno"))?;
    let mut update = Command::new(fno);
    update
        .args(["doctor", "update", "--published"])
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
    let after = deployed_rev(cwd);
    if before.is_none() || after.is_none() || after.as_deref() == before {
        return Ok(Installed::Nothing);
    }
    if !crate::autonomy_policy::restart_allowed(cwd) {
        return Ok(Installed::Moved { restarted: false });
    }
    let agent = bin_beside("fno-agent").ok_or(InstallError::NoBinary("fno-agent"))?;
    let mut restart = Command::new(agent);
    restart
        .args(["restart", "--if-drifted"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    std::os::unix::process::CommandExt::process_group(&mut restart, 0);
    restart.spawn().map_err(InstallError::Spawn)?;
    crate::runtime::arm_pass::note_launch();
    Ok(Installed::Moved { restarted: true })
}

/// One pass: how many conditions it acted on, and why it did nothing.
fn pass(cwd: &Path, now: i64) -> (u64, Option<&'static str>) {
    let Ok(reading) = crate::install_drift::reading(cwd) else {
        return (0, Some("unreadable"));
    };
    let drift = crate::install_drift::parse_drift(&reading);
    if drift.status.as_deref() != Some("stale") {
        return (0, Some("fresh"));
    }
    let (Some(deployed), Some(store)) = (drift.binary_rev.clone(), Store::from_env()) else {
        return (0, Some("no_store"));
    };
    let cond = signal::condition(MERGED_NOT_LIVE, cwd);
    // Keyed on the deployed rev: a merge moves the source rev and would
    // restart the grace, so a fleet merging faster than one cycle never
    // reached the install.
    let key = format!("merged-not-live:{deployed}");
    let snap = store.read();
    let age = snap
        .opened(&key, FAILED)
        .or_else(|| snap.opened(&key, OPEN))
        .map(|opened| now - opened);
    match decide(age) {
        Step::Wait => return (0, Some("waiting")),
        Step::Open => store.record(&cond, &[key], OPEN, OWNER, now),
        Step::Install => match install_and_restart(cwd, drift.binary_rev.as_deref()) {
            Ok(Installed::Nothing) => {
                store.resolve(&key, now);
                store.record(&cond, &[key], OPEN, OWNER, now);
                return (0, Some("nothing_newer"));
            }
            Ok(Installed::Moved { restarted }) => {
                store.resolve(&key, now);
                let tail = if restarted {
                    "The daemon is restarting onto it."
                } else {
                    "The autonomy policy holds the daemon restart: run `fno agent restart --if-drifted`."
                };
                crate::operator_notice::notify_operator(
                    "fno: installed the newest published main build",
                    &format!("A merged crates/ change was not live for a publish cycle. {tail}"),
                    None,
                );
            }
            Err(why) => {
                let first = snap.opened(&key, FAILED).is_none();
                store.resolve(&key, now);
                store.speak(&cond, &key, FAILED, OWNER, now);
                if first {
                    crate::operator_notice::notify_operator(
                        "fno: installing the newest published main build failed",
                        &why.to_string(),
                        None,
                    );
                }
            }
        },
    }
    (1, None)
}

pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
    config_cwd: PathBuf,
}

impl Arm {
    pub fn new(config_cwd: PathBuf) -> Self {
        Self {
            last_tick: Mutex::new(None),
            in_flight: Arc::new(AtomicBool::new(false)),
            config_cwd,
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
    std::thread::spawn(move || {
        let _pass = crate::runtime::arm_pass::Pass::enter(
            "merged_not_live",
            std::time::Duration::from_secs(MERGED_NOT_LIVE_INTERVAL_S),
        );
        let _gate = InFlight(flag);
        let (acted, skip) = pass(&cwd, signal::now_epoch());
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
            acted,
            skip,
            None,
            MERGED_NOT_LIVE_INTERVAL_S,
        );
    });
}

#[cfg(test)]
#[path = "merged_not_live_tests.rs"]
mod tests;
