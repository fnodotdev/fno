//! The settle arm (US6b+c of the loop-check idle design, every harness): the
//! fno-agent daemon is the watcher for a parked `<watching>` idle. loop-check
//! registers the watch (the idle event IS the registration), and this arm
//! polls the PR cheaply - a fresh cached row, else CI alone, no model turns -
//! and wakes the owning session on CI settle through that harness's own lane:
//! codex keeps the `turn/start` socket inject the codex waker introduced,
//! every other harness rides the mail lane whose durable queue is the
//! routability floor.
//! Leads and workers are the same consumer: the eligibility rule is claim
//! ownership, never role. Inject failure retries next tick; the claim-lease
//! expiry respawns the node as the terminal backstop. The declared-timeout
//! wake stays with watch_expiry, whose mail lane already reaches every
//! harness.
//!
//! Wake trigger rules:
//! - blocker "ci": wake when the CI read answers settled: true (green or red;
//!   the session re-evaluates either way).
//! - codex watches: drop the watch when the thread leaves the loaded roster
//!   (a successful discovery that no longer lists the thread is definitive).
//!   Other harnesses have no roster read; their lane's durable floor and the
//!   claim/liveness expiry reap them.
//! - claude watches: never polled. The session's own watcher reads the PR.
//! - every other blocker: no early wake; the expiry arm owns the timeout
//!   wake (already harness-neutral).
//!
//! The file keeps the `codex_watch` name it was born with; the arm it houses
//! is the settle arm for every parkable harness.

use crate::harness::{AsHarness, Harness};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::paths::AgentsHome;
use crate::watch_expiry::{self, Evidence, Watch};
pub(crate) mod quiet;
mod salvage_prune;
mod settle_rows;
mod stall;

/// Poll cadence, and the reads one ci watch costs per tick: none on a fresh
/// status row, else one conditional read while a check still runs.
const INTERVAL: Duration = Duration::from_secs(60);

/// How long a running check may answer for its PR before CI is read again in
/// full. It bounds what the checks of one head cannot show: a push that moved
/// the head, and a running check the verdict does not count.
const CI_READ_MAX: Duration = Duration::from_secs(180);

/// The head and time of the last CI read that found a PR unsettled.
type Unsettled = Mutex<HashMap<(String, u64), (String, Instant)>>;

/// Settle wakes stand down this close to expiry: the timeout wake owns the
/// boundary, and the grace keeps the two arms' evidence reads from
/// straddling the expiry line inside one inject round trip.
const EXPIRY_GRACE_MS: i64 = 90 * 1000;

/// The arm state: cadence stamp + one-in-flight gate, the shape every
/// FleetArms member keeps.
#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
}

/// The watch this arm acts on: a `loop_check_watch_idle` row from a harness
/// that may park, with the addresses its lane needs - the session id (every
/// lane resolves it) and, for codex, the thread id the socket inject names.
#[derive(Debug, Clone)]
pub(crate) struct SettleWatch {
    pub(crate) watch: Watch,
    pub(crate) harness: String,
    pub(crate) codex_thread_id: Option<String>,
    pub(crate) cwd: String,
}

/// Every current parkable watch in the window: a harness the lease admits,
/// and for codex a thread id. The latest idle row per session wins (the same
/// newest-per-session rule watch_expiry's watches() applies).
pub(crate) fn settle_watches(evidence: &[Evidence]) -> Vec<SettleWatch> {
    let mut latest: std::collections::BTreeMap<String, SettleWatch> = Default::default();
    for row in evidence
        .iter()
        .filter(|row| row.kind == watch_expiry::WATCH_IDLE)
    {
        let Some(session_id) = row.session_id.clone() else {
            continue;
        };
        let data = &row.data;
        let Some(harness) = data
            .get("harness")
            .and_then(Value::as_str)
            .filter(|h| crate::loopcheck::watch_lease::IDLE_HARNESSES.contains(h))
            .map(str::to_string)
        else {
            continue;
        };
        let codex_thread_id = if harness.as_harness() == Harness::Codex {
            match data
                .get("codex_thread_id")
                .and_then(Value::as_str)
                .filter(|t| !t.trim().is_empty())
            {
                Some(thread) => Some(thread.to_string()),
                None => continue, // a codex watch without its socket address is unroutable
            }
        } else {
            None
        };
        let Some(watch) = watch_expiry::watch_of(row) else {
            continue;
        };
        let entry = SettleWatch {
            watch,
            harness,
            codex_thread_id,
            cwd: data
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        };
        if latest.get(&session_id).map_or(true, |old| {
            (entry.watch.ts_ms, entry.watch.seq) > (old.watch.ts_ms, old.watch.seq)
        }) {
            latest.insert(session_id, entry);
        }
    }
    latest.into_values().collect()
}

/// Whether the arm must act on this watch now: unexpired, still the session's
/// current watch (no later loop_check/terminal row), and no wake receipt yet
/// (the receipt dedupe covers wake success, roster drop, and the expiry
/// arm's own wake, so exactly one lane ever fires per watch episode).
pub(crate) fn should_act(watch: &Watch, now_ms: i64, evidence: &[Evidence]) -> bool {
    now_ms < watch.expires_at_ms
        && watch_expiry::is_current_watch(watch, evidence)
        && watch.wakes(evidence).next().is_none()
}

/// One coalesced status answer, degraded to not-settled on a refused read.
pub(crate) struct PollAnswer {
    settled: bool,
    verdict: String,
}

/// One poll. `running` asks whether a check still runs at a head, `read` reads
/// CI in full. A PR with a running check is not settled, so `read` is spared
/// until the checks finish or [`CI_READ_MAX`] passes. None when `read` got no
/// answer.
fn poll_ci(
    unsettled: &Unsettled,
    slug: &str,
    pr: u64,
    running: impl FnOnce(&str) -> Option<bool>,
    read: impl FnOnce() -> Option<crate::pr_status::cache::CiRead>,
) -> Option<PollAnswer> {
    let key = (slug.to_string(), pr);
    let held = || unsettled.lock().unwrap_or_else(|e| e.into_inner());
    let head = held()
        .get(&key)
        .filter(|(_, at)| at.elapsed() < CI_READ_MAX)
        .map(|(head, _)| head.clone());
    if head.is_some_and(|head| running(&head) == Some(true)) {
        return Some(PollAnswer {
            settled: false,
            verdict: "pending".to_string(),
        });
    }
    let ci = read()?;
    let mut held = held();
    held.retain(|_, (_, at)| at.elapsed() < CI_READ_MAX);
    if ci.settled {
        held.remove(&key);
    } else {
        held.insert(key, (ci.head, Instant::now()));
    }
    Some(PollAnswer {
        settled: ci.settled,
        verdict: ci.verdict,
    })
}

/// One settled delivery: the lane that took it and whether it landed live
/// (`delivered=false` with a lane that queues durably is still terminal - the
/// message reaches the session at its next turn).
pub(crate) type Delivered = Result<(&'static str, bool), String>;

/// One pass: consume watches, drop dead codex ones, wake settled ci watches
/// through the owning session's lane. `roster`, `poll` and `deliver` are
/// injected so tests stage the world without a live daemon, gh, mail bus, or
/// codex app-server.
pub(crate) fn run_pass_with(
    home: &AgentsHome,
    roster: &dyn Fn() -> Result<HashSet<String>, &'static str>,
    poll: &dyn Fn(&str, u64) -> Result<PollAnswer, String>,
    deliver: &dyn Fn(&SettleWatch, &str) -> Delivered,
    emitter: &crate::events::EventEmitter,
) -> Result<(), String> {
    let now_ms = millis_now();
    let evidence = watch_expiry::read_evidence(home, now_ms)?;
    let watches = settle_watches(&evidence);
    if watches.is_empty() {
        return Ok(());
    }
    // One roster read per pass; an unreadable roster keeps every watch (the
    // claim-lease expiry stays the backstop, never a drop on a blind read).
    let roster = match roster() {
        Ok(set) => Some(set),
        Err(_) => None,
    };
    // Only a ci watch has an early wake; the expiry arm owns the rest.
    // A claude session runs its own watcher on the same PR, so a poll
    // here would pay for one answer twice.
    let polled = |watch: &SettleWatch| {
        watch.watch.blocker == "ci" && watch.harness.as_harness() != Harness::Claude
    };
    // One claim read per pass, the expiry arm's eligibility map: session ->
    // its live node claims.
    let claims = watch_expiry::current_node_claims(
        home,
        &watches
            .iter()
            .filter(|watch| polled(watch))
            .flat_map(|watch| {
                [
                    Some(watch.watch.session_id.as_str()),
                    watch.codex_thread_id.as_deref(),
                ]
            })
            .flatten()
            .collect(),
    )?;
    for watch in watches {
        let w = &watch.watch;
        if !should_act(w, now_ms, &evidence) {
            continue;
        }
        // Roster exit is definitive - and codex-only: the codex loaded-roster
        // discovery is the one lane that can prove its session left. A
        // successful discovery that no longer lists the thread ends the
        // watch; a blind roster read never drops.
        if let Some(thread) = &watch.codex_thread_id {
            if let Some(set) = &roster {
                if !set.contains(thread) {
                    emit_receipt(
                        emitter,
                        w,
                        false,
                        "codex_daemon",
                        &format!("watch dropped: thread {thread} left the loaded roster"),
                    );
                    continue;
                }
            }
        }
        if !polled(&watch) {
            continue;
        }
        // Grace before expiry belongs to the timeout wake: inside it the two
        // arms' evidence reads can straddle the expiry line before either
        // receipt lands, and both would wake. The bound is longer than one
        // inject round trip, so a receipt always precedes the expiry arm's
        // read.
        if w.expires_at_ms - now_ms < EXPIRY_GRACE_MS {
            continue;
        }
        // The expiry arm's eligibility rule, shared: a wake goes only to a
        // session that still owns the same live node claim, so a settled PR
        // never burns a turn into a session whose node moved on. The claims
        // map indexes by the registry's harness_session_id (for codex the
        // thread id), which a target session's manifest session_id need not
        // equal, so both identities answer. A read error keeps the watch
        // (retry next tick), never a wake.
        let claim = claims
            .get(&w.session_id)
            .or_else(|| claims.get(watch.codex_thread_id.as_deref().unwrap_or("")))
            .map_or(Ok(None), |owned| watch_expiry::claimed_node(owned, &w.node));
        let Ok(Some(_)) = claim else {
            continue;
        };
        let Some(pr) = w.pr else {
            continue;
        };
        let poll_result = poll(&watch.cwd, pr.unsigned_abs());
        let Some(answer) = poll_result.ok() else {
            continue; // refused read: retry next tick (c) - never a drop
        };
        if !answer.settled {
            continue;
        }
        let text = wake_text(w, &answer.verdict);
        match deliver(&watch, &text) {
            Ok((via, delivered)) => {
                emit_receipt(emitter, w, delivered, via, "watch settled; wake accepted");
            }
            Err(_) => {
                // Delivery failure retries next tick (AC4-FR); the receipt is
                // not emitted, so no dedupe suppresses the retry.
            }
        }
    }
    Ok(())
}

fn wake_text(watch: &Watch, verdict: &str) -> String {
    format!(
        "Automatic watch-settle notice from the fno daemon. Your ci watch on PR #{pr} \
settled ({verdict}): the daemon woke this session instead of a watcher. Re-evaluate now.",
        pr = watch.pr.unwrap_or(0),
    )
}

/// One watch receipt: a settled wake accepted, or a watch dropped. Split
/// from the decision body so the failed-write case is named on stderr
/// instead of vanishing (silent-failure posture).
fn emit_receipt(
    emitter: &crate::events::EventEmitter,
    watch: &Watch,
    delivered: bool,
    via: &str,
    reason: &str,
) {
    let payload = serde_json::json!({
        "session_id": watch.session_id,
        "node": watch.node,
        "watch_event_id": watch.event_id,
        "blocker": watch.blocker,
        "task_id": watch.task_id,
        "expires_at_ms": watch.expires_at_ms,
        "delivered": delivered,
        "via": via,
        "reason": reason,
    });
    if let Err(error) = emitter.emit(watch_expiry::WAKE_EVENT, &payload) {
        eprintln!("settle-watch: receipt emit failed: {error}");
    }
}

fn millis_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

/// The settle delivery through one session's harness lane. Codex keeps the
/// turn/start socket inject; every other harness rides the mail lane (live
/// inject first, the durable queue carried home by the resume fallback).
/// Any accepted outcome means the message reaches the session, and the
/// receipt keeps the retry from double-sending.
fn deliver_settle(watch: &SettleWatch, text: &str) -> Delivered {
    if watch.harness.as_harness() == Harness::Codex {
        let thread = match watch.codex_thread_id.as_deref() {
            Some(thread) => thread,
            None => return Err("codex watch lost its thread id".into()),
        };
        return match crate::codex_inject::deliver_via_codex_daemon_sync(
            thread,
            "settle-watch",
            text,
        ) {
            Ok(()) => Ok(("codex_daemon", true)),
            // The wire send succeeded and only the response was lost, so
            // the turn may already run: a receipt here suppresses the
            // redelivery that would start a duplicate turn every tick.
            Err(crate::codex_inject::ReviewStartError::Reason("turn-start-unacked")) => {
                Ok(("codex_daemon", true))
            }
            Err(e) => Err(format!("{e:?}")),
        };
    }
    let mut runner = crate::burn_watch::run_command;
    let (delivered, via) = crate::burn_watch::wake_with_text(
        &watch.watch.session_id,
        false,
        text,
        "settle-watch",
        &mut runner,
    );
    match (delivered, via) {
        (true, via) => Ok((via, true)),
        (false, via) => Err(format!("mail lane refused the settle wake via {via}")),
    }
}

/// Production closures: the loaded-roster read, the CI poll,
/// and the per-harness settle delivery.
pub(crate) fn run_pass(home: &AgentsHome) -> Result<(), String> {
    let settled = run_pass_with(
        home,
        &crate::codex_inject::loaded_thread_ids,
        &|cwd, pr| {
            // The session node's PR repo pins the poll, the same pin the
            // wait applies: a cutover worktree must not read the ambient
            // origin's same-number PR.
            let node_repo = crate::gate::loopcheck::pr_read::session_node_pr_repo(
                std::path::Path::new(cwd),
                pr,
            );
            let cwd = std::path::Path::new(cwd);
            let slug = node_repo
                .filter(|repo| !repo.is_empty())
                .or_else(|| crate::pr_status::cache::git_slug(cwd))
                .ok_or("no repo slug")?;
            if let Some((_, row, _, _)) =
                crate::pr_status::cache::fresh_tick(cwd, pr, None, Some(&slug))
            {
                return Ok(PollAnswer {
                    settled: row.get("settled").and_then(Value::as_bool) == Some(true),
                    verdict: row
                        .get("verdict")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string(),
                });
            }
            static UNSETTLED: OnceLock<Unsettled> = OnceLock::new();
            poll_ci(
                UNSETTLED.get_or_init(Default::default),
                &slug,
                pr,
                |head| crate::pr_status::cache::checks_running(cwd, &slug, head),
                || crate::pr_status::cache::ci_read(cwd, &slug, pr, None),
            )
            .ok_or_else(|| "GitHub did not answer".to_string())
        },
        &deliver_settle,
        &crate::events::EventEmitter::new(crate::daemon::global_events_path(home), "daemon"),
    );
    match crate::state::load_registry(&home.registry_json())
        .map_err(|error| error.to_string())
        .and_then(|registry| {
            settle_rows::read(&crate::gc_sweep::graph_path(home), &registry)
                .map_err(|error| error.to_string())
                .map(|rows| (registry, rows))
        }) {
        Ok((registry, rows)) => {
            if let Err(error) = quiet::run(home, &registry, &rows) {
                eprintln!("quiet recovery: {error}");
            }
            if let Err(error) = stall::run(home, &registry, &rows) {
                eprintln!("blueprint stall: {error}");
            }
        }
        Err(error) => eprintln!("settle recovery: {error}"),
    }
    settled
}

pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    {
        let mut last = arm
            .last_tick
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if last.is_some_and(|tick| tick.elapsed() < INTERVAL)
            || arm.in_flight.swap(true, Ordering::SeqCst)
        {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "codex_watch", INTERVAL);
        if let Err(error) = run_pass(&home) {
            eprintln!("settle-watch: {error}");
        }
    });
}

#[cfg(test)]
#[path = "codex_watch_tests.rs"]
mod tests;
