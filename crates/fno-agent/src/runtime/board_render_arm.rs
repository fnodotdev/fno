//! The board_render arm: the board render is background work (law
//! d-bad5a42f), so a daemon tick owns it, never the write path. One tick
//! compares the store's version counter against the `rendered_version`
//! stamp for the canonical graph; a moved version runs the pass - `fno
//! backlog render-views`, which since the native port renders graph.md AND
//! the configured board targets - stamps the marker on success, and
//! journals `graph_render_failed` with backoff on failure. The pass and
//! its backoff moved here from graph_keeper.rs, whose resident-keeper
//! trigger now calls them in this module.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::paths::AgentsHome;

/// The arm's beat. Worst case a board reader waits one interval plus one
/// pass behind a landed write. 300 s, not the 60 s the arm shipped with:
/// a render pass costs 7-18 s CPU (sampled 2026-10-13), and a fleet of
/// fifteen live sessions moves the graph version every minute, so a 60 s
/// beat rendered at full cadence and burned 0.12-0.30 cores of child CPU -
/// the gate the daemon-burn audit set is 0.2. The rendered pages are the
/// static board targets; the live board reads the store directly and
/// never waits on this arm.
pub const BOARD_RENDER_INTERVAL_S: u64 = 300;

/// One render command's deadline. Kill on expiry: a wedged render command
/// costs the arm its interval, never the caller's 600s bound.
pub const RENDER_COMMAND_DEADLINE: Duration = Duration::from_secs(300);

/// The quiet window a render waits out after a write burst (the keeper's
/// settle floor; the backoff doubles from here).
pub(crate) const RENDER_SETTLE: Duration = Duration::from_secs(2);

/// The arm as the daemon holds it: cadence stamp, one-in-flight gate, and
/// the failure memory the backoff reads.
#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
    state: Arc<ArmState>,
}

#[derive(Default)]
struct ArmState {
    failures: AtomicU32,
    last_attempt: Mutex<Option<Instant>>,
}

/// Backoff between render attempts after consecutive failures: double from
/// the settle floor each time, capped at ten minutes. A permanently failing
/// pass then costs one spawn per cap window, not one per tick. (Moved
/// verbatim from graph_keeper.rs; the keeper's trigger calls it here.)
pub(crate) fn render_backoff(failures: u32) -> Duration {
    let shift = failures.min(10);
    RENDER_SETTLE
        .checked_mul(1u32 << shift)
        .unwrap_or(Duration::from_secs(600))
        .min(Duration::from_secs(600))
}

/// The daemon-facing wrapper: due-check plus one-in-flight gate (the
/// `merge_close::maybe_tick` shape). The pass shells two subprocesses, so
/// the body runs off-loop.
pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    maybe_tick_with(arm, home, run_render_pass);
}

fn maybe_tick_with(
    arm: &Arm,
    home: AgentsHome,
    run: impl FnOnce() -> Result<(), (i32, String)> + Send + 'static,
) {
    let interval = Duration::from_secs(BOARD_RENDER_INTERVAL_S);
    {
        let mut last = arm.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < interval)
            || arm.in_flight.swap(true, Ordering::SeqCst)
        {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    let state = Arc::clone(&arm.state);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "board_render_arm", interval);
        // The graph resolves here, once, on the blocking thread: tests pass
        // their own path through emit_one, so no test depends on process
        // env another test module may flip mid-run.
        let graph = crate::backlog::settings::graph_path();
        emit_one(&home, &graph, &state, run);
    });
}

/// One pass of the arm body: the version check, the owed pass, and exactly
/// one tick row on every owed-or-failed path, so a silent tick cannot be
/// told from one that never ran. A store with no version counter is the one
/// silent return: nothing was ever written, nothing to render, and a row
/// every interval would flood the journal on a store-less machine. The
/// runner is a parameter so tests drive the body without shelling out (the
/// merge_close closure pattern).
fn emit_one(
    home: &AgentsHome,
    graph: &Path,
    state: &ArmState,
    run: impl FnOnce() -> Result<(), (i32, String)>,
) {
    use Ordering::SeqCst;
    let Ok(current) = crate::backlog::version(graph) else {
        return;
    };
    let rendered = crate::backlog::rendered_version(graph).ok().flatten();
    let journal = crate::loop_runtime::Journal::new_raw(
        home.events_jsonl(),
        crate::daemon::global_events_path(home),
    );
    let emit = |acted: u64, skip: Option<&str>, detail: &str| {
        crate::tick_ledger::emit_tick(
            &journal,
            "board_render",
            crate::tick_ledger::SCHED_DAEMON,
            acted,
            skip,
            Some(detail),
            BOARD_RENDER_INTERVAL_S,
        );
    };
    if rendered.as_deref() == Some(current.as_str()) {
        emit(0, Some("fresh"), &format!("rendered {current}"));
        return;
    }
    // Backoff gate: after failures, wait out the doubled quiet window since
    // the last attempt before paying for another one. A fresh write still
    // renders at the settle floor: the backoff only delays RETRIES of a
    // pass that already failed at some version.
    let failures = state.failures.load(SeqCst);
    if failures > 0 {
        let due = state
            .last_attempt
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map_or(true, |last| last.elapsed() >= render_backoff(failures));
        if !due {
            emit(
                0,
                Some("backoff"),
                &format!("{failures} failure(s); retry past the backoff window"),
            );
            return;
        }
    }
    *state.last_attempt.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    match run() {
        Ok(()) => {
            if let Err(error) = crate::backlog::set_rendered_version(graph, &current) {
                state.failures.fetch_add(1, SeqCst);
                render_failed(
                    home,
                    &current,
                    -1,
                    &format!("rendered_version stamp failed: {error}"),
                );
                emit(0, Some("error"), &format!("stamp failed: {error}"));
            } else {
                state.failures.store(0, SeqCst);
                emit(1, None, &format!("rendered {current}"));
            }
        }
        Err((exit, stderr_tail)) => {
            state.failures.fetch_add(1, SeqCst);
            render_failed(home, &current, exit, &stderr_tail);
            emit(0, Some("error"), &format!("exit {exit}: {stderr_tail}"));
        }
    }
}

/// The failure event the AC names: `graph_render_failed`, daemon-sourced,
/// into BOTH journals the tick row lands in - the project file the folds
/// read and the machine-global path the daemon's consumers read.
fn render_failed(home: &AgentsHome, current: &str, exit: i32, stderr_tail: &str) {
    let payload = serde_json::json!({
        "version": current,
        "exit": exit,
        "stderr_tail": stderr_tail,
    });
    for path in [home.events_jsonl(), crate::daemon::global_events_path(home)] {
        let emitter = crate::events::EventEmitter::new(path, "daemon");
        let _ = emitter.emit("graph_render_failed", &payload);
    }
}

/// Run the canonical view pass as one bounded subprocess: `fno backlog
/// render-views`, which since the native port renders graph.md AND the
/// configured board targets (through `fno board-render`). The daemon is a
/// Rust worker: the pass is config- and vault-aware, so it shells to the
/// `fno` CLI the same way the mux's retired replay did. `Err` carries the
/// exit code and the stderr tail for the failure event.
pub(crate) fn run_render_pass() -> Result<(), (i32, String)> {
    run_render_pass_within(RENDER_COMMAND_DEADLINE)
}

/// [`run_render_pass`] with the per-command deadline as a parameter, so a
/// test can arm a short one.
fn run_render_pass_within(deadline: Duration) -> Result<(), (i32, String)> {
    let bin = match std::env::var_os("FNO_BIN") {
        Some(v) => std::path::PathBuf::from(v),
        None => {
            // A lib unit test declared no fno: refuse before the PATH walk,
            // the same declared-only rule scrape::fno_bin applies.
            if cfg!(test) {
                return Err((-1, "no fno declared under a unit test".into()));
            }
            let path = match std::env::var_os("PATH") {
                Some(p) => p,
                None => return Err((-1, "PATH is unset; the view pass cannot run".into())),
            };
            match std::env::split_paths(&path)
                .map(|dir| dir.join("fno"))
                .find(|candidate| candidate.is_file())
            {
                Some(p) => p,
                None => {
                    return Err((-1, "no fno CLI on PATH; the view pass cannot run".into()));
                }
            }
        }
    };
    // One command since the native port: `render-views` renders graph.md
    // AND the configured board targets (through `fno board-render`), so
    // the pass fails when that one command fails.
    let mut cmd = std::process::Command::new(bin);
    cmd.args(["backlog", "render-views"])
        .stdin(std::process::Stdio::null());
    match crate::bounded_cmd::output_with_timeout(cmd, deadline.as_secs()) {
        Some(out) if out.status.success() => Ok(()),
        Some(out) => {
            let code = out.status.code().unwrap_or(-1);
            let text = String::from_utf8_lossy(&out.stderr);
            // Tail only, char-safe: the emitter caps payloads at 500 B, so
            // the tail must leave room for the envelope fields.
            let tail: String = {
                let skip = text.chars().count().saturating_sub(300);
                text.chars().skip(skip).collect()
            };
            Err((code, tail))
        }
        // Deadline fired: bounded_cmd killed the process group, so the arm
        // is never parked behind a wedged render.
        None => Err((
            -1,
            format!(
                "backlog render-views timed out after {}s",
                deadline.as_secs()
            ),
        )),
    }
}

#[cfg(test)]
#[path = "board_render_arm_tests.rs"]
mod tests;
