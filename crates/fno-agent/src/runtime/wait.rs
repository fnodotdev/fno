//! `fno-agent wait` -- block until a named agent reaches a target state.
//!
//! Client-side and daemon-free by design. The daemon writes `registry.json`
//! atomically (tempfile + rename), so a plain shared-lock read always sees a
//! coherent snapshot; we poll that file and fold each row's effective state
//! through the same 3-tier lattice the badge uses (in-TTL `inside_leg` > fresh
//! `screen_state` > liveness), reusing [`InsideLegReport::is_live_at`] /
//! [`ScreenStateReport::is_live_at`] rather than forking crate `fno`'s
//! `derive_rows` (which the daemon crate cannot import -- the dependency runs
//! the other way). Terminal `Exited`/`PermanentDead` tops the lattice as `done`.
//!
//! Exit codes: `0` match, [`WAIT_TIMEOUT_EXIT`] (124, the GNU `timeout(1)`
//! convention) on timeout, `13` unknown agent, `2` usage, `1` read error.

use crate::harness::Harness;
use crate::paths::AgentsHome;
use crate::state::{self, InsideLegState, RegistryEntry};
use crate::AgentStatus;
use serde_json::json;
use std::time::{Duration, Instant};

/// Exit code when `wait` times out before the agent reaches the target state.
/// 124 is the code GNU `timeout(1)` uses, so scripts already special-case it.
pub const WAIT_TIMEOUT_EXIT: i32 = 124;

/// Registry poll interval. The registry is one local file the daemon writes
/// atomically, so a bounded poll is fine (the plan's stated v1 approach); no
/// fs-watch dependency for a file that changes on the order of seconds.
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Default wait budget when `--timeout-ms` is omitted.
const DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// The effective state a `wait` observes, folded from a registry row. Mirrors
/// the badge lattice: `Working`/`Blocked`/`Done` are live verdicts; `Idle` is
/// "alive but no live working/blocked/done badge" (badge `None` in `derive_rows`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffState {
    Working,
    Blocked,
    Done,
    Idle,
}

impl EffState {
    /// Lowercase wire label (matches the inside-leg / screen-state vocabulary).
    pub fn label(self) -> &'static str {
        match self {
            EffState::Working => "working",
            EffState::Blocked => "blocked",
            EffState::Done => "done",
            EffState::Idle => "idle",
        }
    }
}

/// Fold one registry row to its effective state + the authority that decided it
/// (`"exit"` | `"hook"` | `"screen"` | `"liveness"`), at `now_secs` epoch
/// seconds. This is the daemon-side re-expression of crate `fno`'s `derive_rows`
/// lattice over the typed row: pane-exit > in-TTL hook > fresh screen > liveness.
pub fn effective_state(e: &RegistryEntry, now_secs: u64) -> (EffState, &'static str) {
    // Pane exit tops the lattice: a dead pane is `done`, never resurrected by a
    // stale badge.
    if matches!(e.status, AgentStatus::Exited | AgentStatus::PermanentDead) {
        return (EffState::Done, "exit");
    }
    // Hooks own working/done. A declared screen backstop (or no blocked
    // producer) admits a fresh blocked screen over the last hook report.
    // Other screen states never override a hook, even when its TTL lapses.
    if let Some(leg) = &e.inside_leg {
        let live = leg.is_live_at(now_secs);
        let no_producer =
            crate::harness_capabilities::session_state_names_no_blocked_producer(e.harness_name());
        // A hook-blocked leg keeps its own authority (parity with the view:
        // the merge fires only when the leg's word is not blocked itself).
        if !(live && leg.state == InsideLegState::Blocked) && no_producer {
            if let Some(ss) = &e.screen_state {
                if ss.is_live_at(now_secs) && ss.state == "blocked" {
                    return (EffState::Blocked, "screen");
                }
            }
        }
        if live {
            let st = match leg.state {
                InsideLegState::Working => EffState::Working,
                InsideLegState::Blocked => EffState::Blocked,
                InsideLegState::Done => EffState::Done,
            };
            return (st, "hook");
        }
        return (EffState::Idle, "liveness");
    }
    // Screen-manifest fallback, only for hook-less rows.
    if let Some(ss) = &e.screen_state {
        if ss.is_live_at(now_secs) {
            let st = match ss.state.as_str() {
                "working" => EffState::Working,
                "blocked" => EffState::Blocked,
                // "idle" and any unknown verdict read as idle.
                _ => EffState::Idle,
            };
            return (st, "screen");
        }
    }
    (EffState::Idle, "liveness")
}

/// Parse a `--state` target into the `EffState` it names. Only the three
/// documented targets are accepted (`working` is a transient, not a wait goal).
fn parse_target(s: &str) -> Option<EffState> {
    match s {
        "idle" => Some(EffState::Idle),
        "blocked" => Some(EffState::Blocked),
        "done" => Some(EffState::Done),
        _ => None,
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Read the registry and fold the named row's effective state.
/// `Ok(None)` == no such agent (a fast, non-retryable miss).
fn find_effective(
    home: &AgentsHome,
    name: &str,
    now: u64,
) -> Result<Option<(EffState, &'static str)>, String> {
    Ok(find_effective_entry(home, name, now)?.map(|(_, state, authority)| (state, authority)))
}

/// Read the named registry row, fold its candidate state, and retain the row
/// for any authority that must reconcile the candidate with a second source.
fn find_effective_entry(
    home: &AgentsHome,
    name: &str,
    now: u64,
) -> Result<Option<(RegistryEntry, EffState, &'static str)>, String> {
    let reg = state::load_registry(&home.registry_json()).map_err(|e| e.to_string())?;
    // A CLI-supplied name: the resolver refuses a second match rather than
    // letting the first row answer for a shared label.
    Ok(
        match crate::agent_ref::resolve(&reg.entries, crate::agent_ref::Key::Name(name), |_| true) {
            crate::agent_ref::Join::One(e) => {
                let (state, authority) = effective_state(e, now);
                Some((e.clone(), state, authority))
            }
            _ => None,
        },
    )
}

/// `fno-agent wait --agent <name> --state idle|blocked|done [--timeout-ms N] [--json]`
pub async fn run_wait(rest: &[String], home: &AgentsHome) -> i32 {
    run_wait_with_timed_probe(rest, home, |handle, timeout| {
        crate::truth_probe::family1_truth_probe_with_timeout(handle, timeout)
    })
    .await
}

/// Testable implementation of [`run_wait`], with the family-1 truth reader
/// injected so wait's authority arbitration can be tested without spawning a
/// second CLI process.
pub async fn run_wait_with_probe(
    rest: &[String],
    home: &AgentsHome,
    truth_probe: impl Fn(&str) -> Option<crate::truth_probe::TruthProbe>,
) -> i32 {
    run_wait_with_timed_probe(rest, home, |handle, _timeout| truth_probe(handle)).await
}

async fn run_wait_with_timed_probe(
    rest: &[String],
    home: &AgentsHome,
    truth_probe: impl Fn(&str, Duration) -> Option<crate::truth_probe::TruthProbe>,
) -> i32 {
    let mut name: Option<String> = None;
    let mut target: Option<String> = None;
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;
    let mut json_out = false;

    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--agent" => match it.next() {
                Some(v) => name = Some(v.clone()),
                None => {
                    eprintln!("fno-agent: --agent needs a value");
                    return 2;
                }
            },
            "--state" => match it.next() {
                Some(v) => target = Some(v.clone()),
                None => {
                    eprintln!("fno-agent: --state needs a value");
                    return 2;
                }
            },
            "--timeout-ms" => match it.next().and_then(|v| v.parse::<u64>().ok()) {
                Some(n) => timeout_ms = n,
                None => {
                    eprintln!("fno-agent: --timeout-ms needs a numeric value");
                    return 2;
                }
            },
            "--json" | "-J" => json_out = true,
            other if other.starts_with("--") => {
                eprintln!("fno-agent: wait: unknown flag: {other}");
                return 2;
            }
            // A bare positional is accepted as the agent name (parity with `logs`).
            _ if name.is_none() => name = Some(a.clone()),
            _ => {
                eprintln!("fno-agent: wait: unexpected argument: {a}");
                return 2;
            }
        }
    }

    let name = match name {
        Some(n) => n,
        None => {
            eprintln!("fno-agent: wait requires --agent <name>");
            return 2;
        }
    };
    let target_state = match target.as_deref().map(parse_target) {
        Some(Some(t)) => t,
        Some(None) => {
            eprintln!("fno-agent: wait --state must be idle|blocked|done");
            return 2;
        }
        None => {
            eprintln!("fno-agent: wait requires --state idle|blocked|done");
            return 2;
        }
    };

    // checked_add so an astronomically large --timeout-ms (which would overflow
    // the Instant) is treated as "wait indefinitely" rather than panicking.
    let deadline = Instant::now().checked_add(Duration::from_millis(timeout_ms));
    let mut last_observation: Option<String>;
    loop {
        match find_effective_entry(home, &name, now_secs()) {
            Ok(Some((entry, st, authority))) => {
                last_observation =
                    Some(format!("{} (candidate_authority={authority})", st.label()));
                if st == target_state {
                    if target_state == EffState::Done
                        && authority == "hook"
                        && entry.harness_kind() == Harness::Claude
                    {
                        if let Some(handle) = entry
                            .harness_session_id
                            .as_deref()
                            .filter(|handle| !handle.is_empty())
                        {
                            let probe_timeout = deadline
                                .map(|d| d.saturating_duration_since(Instant::now()))
                                .unwrap_or(Duration::from_secs(5));
                            match truth_probe(handle, probe_timeout) {
                                Some(probe) if probe.state == "done" => {
                                    if json_out {
                                        println!(
                                            "{}",
                                            json!({
                                                "state": st.label(),
                                                "authority": "transcript",
                                                "candidate_authority": authority,
                                            })
                                        );
                                    } else {
                                        println!(
                                            "{name} is {} (authority=transcript; candidate_authority={authority})",
                                            st.label(),
                                        );
                                    }
                                    return 0;
                                }
                                Some(probe) => {
                                    last_observation = Some(format!(
                                        "done (candidate_authority={authority}, transcript={})",
                                        probe.state
                                    ));
                                }
                                None => {
                                    last_observation = Some(
                                        "done (candidate_authority=hook, transcript=unknown/probe-failed)"
                                            .to_string(),
                                    );
                                }
                            }
                        } else {
                            last_observation = Some(
                                "done (candidate_authority=hook, transcript=unknown; no handle)"
                                    .to_string(),
                            );
                        }
                    } else {
                        if json_out {
                            println!("{}", json!({"state": st.label(), "authority": authority}));
                        } else {
                            println!("{name} is {} (via {authority})", st.label());
                        }
                        return 0;
                    }
                }
            }
            // Unknown agent: an immediate, non-retryable miss (AC edge).
            Ok(None) => {
                eprintln!("fno-agent: no such agent: {name}");
                return 13;
            }
            Err(e) => {
                eprintln!("fno-agent: wait: {e}");
                return 1;
            }
        }
        // A `None` deadline (overflow above) never fires -> effectively infinite.
        if deadline.is_some_and(|d| Instant::now() >= d) {
            // Report the last-observed state (one read; the timeout path is rare).
            let last = last_observation
                .or_else(|| {
                    find_effective(home, &name, now_secs())
                        .ok()
                        .flatten()
                        .map(|(s, _)| s.label().to_string())
                })
                .unwrap_or_else(|| "unknown".to_string());
            eprintln!(
                "fno-agent: wait timed out after {timeout_ms}ms \
                 (agent {name} last observed: {last}, wanted: {})",
                target_state.label()
            );
            return WAIT_TIMEOUT_EXIT;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

#[cfg(test)]
#[path = "wait_tests.rs"]
mod tests;
