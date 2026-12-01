//! The remote_control_watch arm: Remote Control sessions ride one
//! long-lived wss connection from the claude process to the bridge
//! gateway, and the drops the operator sees are that connection breaking,
//! most often under machine load (the node's observation: drops on the
//! lead session while load averaged 100 on 16 cores). Claude emits no
//! local record of the break: debug logs are off by default, and the OTEL logs lane carries no bridge lifecycle records
//! (761,793 ingested rows, zero bridge rows, measured 2026-11-30). So the
//! watch reads the connection directly: once per minute it lists every
//! claude/Claude process's established TCP peers
//! (`Pid::established_tcp_peers`, in-process, no subprocess) and journals
//! the transitions.
//!
//! Rows land in both events journals (project + machine-global), source
//! `daemon`, with the machine load at that moment (getloadavg + cores) in
//! the row, so drops-vs-load correlation is measurable against `fno
//! doctor footprint` samples and past incidents. Reading them:
//!
//! ```text
//! jq 'select(.type == "remote_control_drop")' \
//!   ~/.fno/agents/events.jsonl
//! ```
//!
//! Sensitivity: a drop shorter than one interval between two present
//! samples is invisible; the reconnect backoff that follows a stalled
//! machine is exactly what makes real drops observable. Cost: one
//! process-table read plus per-claude-pid fd reads per minute - the
//! daemon's steady CPU is itself the suspect under investigation, so the
//! watch adds no subprocess to it.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::paths::AgentsHome;

/// The arm's beat. The bridge reconnects with backoff after a break, so a
/// stalled machine leaves the connection absent for at least one 60 s
/// window; shorter drops between two present samples stay invisible (see
/// the sensitivity note in the module doc).
pub const REMOTE_CONTROL_WATCH_INTERVAL_S: u64 = 60;

/// The Remote Control bridge gateway: the host the claude binary dials for
/// `wss://bridge.claudeusercontent.com` (read from claude 2.1.325). A new
/// claude version that moves the gateway grows this list.
const BRIDGE_HOSTS: [&str; 1] = ["bridge.claudeusercontent.com"];

/// The bridge port: the gateway is a wss endpoint.
const BRIDGE_PORT: u16 = 443;

/// How long a resolved bridge address set stays trusted. A tick never pays
/// getaddrinfo per pid; a moved gateway re-resolves within a minute of the
/// TTL lapsing.
const ADDR_CACHE_TTL: Duration = Duration::from_secs(600);

/// One watched process, keyed by pid plus start time so a reused pid is a
/// different process and a dead pid's row is never mistaken for its
/// successor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ProcKey {
    pid: u32,
    start_us: u64,
}

/// Why the watch woke a reader this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A bridge connection seen last tick is gone and the pid still runs.
    Drop,
    /// A bridge connection seen absent after a drop is back.
    Regain,
}

impl Kind {
    fn event_name(self) -> &'static str {
        match self {
            Kind::Drop => "remote_control_drop",
            Kind::Regain => "remote_control_regained",
        }
    }
}

/// What the watch remembers about one process's bridge presence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presence {
    /// A bridge connection was present as of the last sighting.
    Live,
    /// A drop was observed and the connection has not returned.
    Dropped,
    /// The pid was first seen with no bridge connection: a session that
    /// never went remote (yet), not a dropped one.
    NeverLive,
}

/// The watch's memory: per-process presence map and the resolved bridge
/// address cache.
#[derive(Default)]
pub(crate) struct WatchState {
    present: Mutex<HashMap<ProcKey, Presence>>,
    addrs: Mutex<Option<(Instant, HashSet<IpAddr>)>>,
}

/// The arm as the daemon holds it: cadence stamp, one-in-flight gate, and
/// the shared state.
#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
    state: Arc<WatchState>,
}

/// The daemon-facing wrapper: due-check plus one-in-flight gate (the
/// board_render shape). The body reads the process table and per-pid fd
/// tables, so it runs off-loop.
pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    maybe_tick_with(arm, home, real_pass);
}

fn maybe_tick_with(
    arm: &Arm,
    home: AgentsHome,
    pass: impl FnOnce(&WatchState) -> PassOutcome + Send + 'static,
) {
    let interval = Duration::from_secs(REMOTE_CONTROL_WATCH_INTERVAL_S);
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
        let _gate = crate::daemon::SweepGate(flag);
        emit_one(&home, &state, pass(&state));
    });
}

/// One watched process, as this tick saw it.
pub(crate) struct Sighting {
    pub(crate) key: ProcKey,
    pub(crate) command: String,
    pub(crate) bridge: bool,
}

/// One journal row waiting to be written: a transition plus the command
/// excerpt that names the session it happened to.
pub(crate) struct Transition {
    pub(crate) key: ProcKey,
    pub(crate) kind: Kind,
    pub(crate) command: String,
}

/// The transitions one tick's sightings imply against the remembered
/// presence. A first sighting records silently; present to absent on a
/// live pid is a drop; absent to present after a drop is a regain; a pid
/// that left the table is forgotten silently, because process exit is not
/// a Remote Control drop.
fn transitions(
    prev: &mut HashMap<ProcKey, Presence>,
    sightings: &[(ProcKey, bool)],
) -> Vec<(ProcKey, Kind)> {
    let mut events = Vec::new();
    let seen: HashSet<ProcKey> = sightings.iter().map(|(k, _)| *k).collect();
    for (key, present) in sightings {
        match prev.get(key) {
            None => {
                let remembered = if *present {
                    Presence::Live
                } else {
                    Presence::NeverLive
                };
                prev.insert(*key, remembered);
            }
            Some(Presence::Live) => {
                if !present {
                    events.push((*key, Kind::Drop));
                    prev.insert(*key, Presence::Dropped);
                }
            }
            Some(Presence::Dropped) => {
                if *present {
                    events.push((*key, Kind::Regain));
                    prev.insert(*key, Presence::Live);
                }
            }
            // NeverLive turning live is a Remote Control session START,
            // not a regain: no drop was ever observed for this process.
            Some(Presence::NeverLive) => {
                if *present {
                    prev.insert(*key, Presence::Live);
                }
            }
        }
    }
    prev.retain(|k, _| seen.contains(k));
    events
}

/// The bridge gateway's addresses through the shared cache: resolution
/// runs at most once per TTL window, and an empty resolution is a refusal
/// (the caller skips the tick), never a stale guess.
fn bridge_addrs<F: FnMut() -> HashSet<IpAddr>>(
    cache: &Mutex<Option<(Instant, HashSet<IpAddr>)>>,
    mut resolve: F,
) -> Option<HashSet<IpAddr>> {
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, set)) = guard.as_ref() {
        if at.elapsed() < ADDR_CACHE_TTL {
            return Some(set.clone());
        }
    }
    let set = resolve();
    if set.is_empty() {
        return None;
    }
    *guard = Some((Instant::now(), set.clone()));
    Some(set)
}

/// Resolve every bridge host through getaddrinfo. An empty set means no
/// host answered; the caller refuses the tick.
fn resolve_bridge_hosts() -> HashSet<IpAddr> {
    let mut set = HashSet::new();
    for host in BRIDGE_HOSTS {
        if let Ok(addrs) = (host, BRIDGE_PORT).to_socket_addrs() {
            for addr in addrs {
                set.insert(addr.ip());
            }
        }
    }
    set
}

/// The command names worth watching: the first argv token's file name is
/// the claude CLI or the desktop app. Anything else (fno binaries, mcp
/// servers, launchd) holds no Remote Control session.
fn watched_name(command: &str) -> Option<()> {
    let first = command.split_whitespace().next()?;
    let base = first.rsplit('/').next().unwrap_or(first);
    if base == "claude" || base == "Claude" {
        Some(())
    } else {
        None
    }
}

/// The claude/Claude processes on the machine, each with its bridge
/// presence. A pid whose start time cannot be read (died mid-walk) is
/// skipped: no key, no row, no state.
fn collect_sightings(
    table: &[crate::eval::proc_table::ProcRow],
    bridge: &HashSet<IpAddr>,
) -> Vec<Sighting> {
    let mut out = Vec::new();
    for row in table {
        if watched_name(&row.command).is_none() {
            continue;
        }
        let pid = match crate::pid::Pid::new(row.pid) {
            Some(p) => p,
            None => continue,
        };
        let start_us = match pid.start_time() {
            Some(s) => s,
            None => continue,
        };
        let bridge_live = pid
            .established_tcp_peers()
            .into_iter()
            .any(|(ip, port)| port == BRIDGE_PORT && bridge.contains(&ip));
        out.push(Sighting {
            key: ProcKey {
                pid: row.pid,
                start_us,
            },
            command: row.command.clone(),
            bridge: bridge_live,
        });
    }
    out
}

/// The real-world pass: resolve the gateway (cached), read every watched
/// process's bridge presence, and return the transitions against the
/// remembered state.
fn real_pass(state: &WatchState) -> PassOutcome {
    let bridge = match bridge_addrs(&state.addrs, resolve_bridge_hosts) {
        Some(set) => set,
        None => return PassOutcome::GatewayUnresolved,
    };
    let table = crate::eval::proc_table::process_table().0;
    let sightings = collect_sightings(&table, &bridge);
    let mut prev = state.present.lock().unwrap_or_else(|e| e.into_inner());
    let pairs: Vec<(ProcKey, bool)> = sightings.iter().map(|s| (s.key, s.bridge)).collect();
    let events = transitions(&mut prev, &pairs);
    let rows = events
        .into_iter()
        .map(|(key, kind)| Transition {
            key,
            kind,
            command: sightings
                .iter()
                .find(|s| s.key == key)
                .map(|s| s.command.clone())
                .unwrap_or_default(),
        })
        .collect();
    PassOutcome::Rows(rows)
}

/// The machine load at the moment of the row: getloadavg plus the core
/// count, the same numbers `fno doctor footprint` quotes.
fn now_load() -> (Option<f64>, Option<f64>, Option<f64>, Option<f64>) {
    let load = crate::machine_sample::load_average();
    let cores = std::thread::available_parallelism()
        .ok()
        .map(|n| n.get() as f64);
    match load {
        Some((a, b, c)) => (Some(a), Some(b), Some(c), cores),
        None => (None, None, None, cores),
    }
}

/// Cap a command excerpt so the row stays inside the event payload cap.
fn excerpt(command: &str) -> String {
    command.chars().take(120).collect()
}

/// One pass of the arm body: the journal rows for every transition, then
/// exactly one tick row on every path, so a silent tick cannot be told
/// from one that never ran.
/// What one pass produced: the transitions to journal, or the one
/// refusal the pass carries (an unresolved gateway). A typed sum, not
/// string-typed error: the value-reads ratchet holds that shape
/// shrink-only per crate.
pub(crate) enum PassOutcome {
    Rows(Vec<Transition>),
    GatewayUnresolved,
}

fn emit_one(home: &AgentsHome, state: &WatchState, outcome: PassOutcome) {
    let journal = crate::loop_runtime::Journal::new_raw(
        home.events_jsonl(),
        crate::daemon::global_events_path(home),
    );
    let interval = REMOTE_CONTROL_WATCH_INTERVAL_S;
    match outcome {
        PassOutcome::GatewayUnresolved => {
            crate::tick_ledger::emit_tick(
                &journal,
                "remote_control_watch",
                crate::tick_ledger::SCHED_DAEMON,
                0,
                Some("error"),
                Some("bridge host unresolved; refusing to guess presence"),
                interval,
            );
        }
        PassOutcome::Rows(rows) if rows.is_empty() => {
            let watched = state
                .present
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len();
            crate::tick_ledger::emit_tick(
                &journal,
                "remote_control_watch",
                crate::tick_ledger::SCHED_DAEMON,
                0,
                Some("quiet"),
                Some(&format!("{watched} watched, no transition")),
                interval,
            );
        }
        PassOutcome::Rows(rows) => {
            let load = now_load();
            for t in &rows {
                let payload = serde_json::json!({
                    "pid": t.key.pid,
                    "proc_start_us": t.key.start_us,
                    "command": excerpt(&t.command),
                    "load_1m": load.0,
                    "load_5m": load.1,
                    "load_15m": load.2,
                    "cores": load.3,
                });
                for path in [home.events_jsonl(), crate::daemon::global_events_path(home)] {
                    let emitter = crate::events::EventEmitter::new(path, "daemon");
                    if let Err(error) = emitter.emit(t.kind.event_name(), &payload) {
                        eprintln!("fno remote_control_watch: event write failed: {error}");
                    }
                }
            }
            crate::tick_ledger::emit_tick(
                &journal,
                "remote_control_watch",
                crate::tick_ledger::SCHED_DAEMON,
                rows.len() as u64,
                None,
                Some(&format!("{} row(s)", rows.len())),
                interval,
            );
        }
    }
}

/// The daemon-facing pass bundle for tests: arm state, home dir.
#[cfg(test)]
fn arm_home() -> (Arm, AgentsHome, std::path::PathBuf) {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("remote-watch-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    (Arm::default(), AgentsHome::at(dir.join("home")), dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The transition rules in one table: a first sighting records
    /// silently, present-to-absent fires a Drop, absent-to-present after
    /// that fires a Regain, and a pid that left the table is forgotten
    /// with no event.
    #[test]
    fn transitions_follow_the_four_rules() {
        let mut prev = HashMap::new();
        let k = ProcKey {
            pid: 7,
            start_us: 1,
        };
        // First sighting: records, fires nothing.
        assert!(transitions(&mut prev, &[(k, true)]).is_empty());
        // Drop on the next tick.
        assert_eq!(transitions(&mut prev, &[(k, false)]), vec![(k, Kind::Drop)]);
        // Regain when it returns.
        assert_eq!(
            transitions(&mut prev, &[(k, true)]),
            vec![(k, Kind::Regain)]
        );
        // Stable ticks stay silent.
        assert!(transitions(&mut prev, &[(k, true)]).is_empty());
        // Death is not a drop: the key leaves, no event, state pruned.
        assert!(transitions(&mut prev, &[]).is_empty());
        assert!(!prev.contains_key(&k));
        // A session first seen without a bridge, then starting one, fires
        // nothing: a start is not a regain.
        let k2 = ProcKey {
            pid: 8,
            start_us: 2,
        };
        assert!(transitions(&mut prev, &[(k2, false)]).is_empty());
        assert!(transitions(&mut prev, &[(k2, true)]).is_empty());
    }

    /// THE pin for the done-means: a drop journals a row with the pid,
    /// the process start token, and the machine load fields.
    #[test]
    fn the_drop_row_carries_pid_and_load() {
        let (arm, home, dir) = arm_home();
        let key = ProcKey {
            pid: 42,
            start_us: 7,
        };
        let rows = vec![Transition {
            key,
            kind: Kind::Drop,
            command: "/usr/local/bin/claude agents".into(),
        }];
        emit_one(&home, &arm.state, PassOutcome::Rows(rows));
        let log = crate::events::committed_journal_text(&home.events_jsonl());
        assert!(log.contains("remote_control_drop"), "log: {log}");
        assert!(log.contains("\"pid\":42"), "log: {log}");
        assert!(log.contains("\"proc_start_us\":7"), "log: {log}");
        assert!(log.contains("\"load_1m\""), "log: {log}");
        assert!(log.contains("\"load_5m\""), "log: {log}");
        assert!(log.contains("\"load_15m\""), "log: {log}");
        assert!(log.contains("\"cores\""), "log: {log}");
        assert!(
            log.contains("\"command\":\"/usr/local/bin/claude agents\""),
            "log: {log}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The regain row uses its own event name, so a drop window's edges
    /// are both findable.
    #[test]
    fn the_regain_row_uses_its_own_event_name() {
        let (arm, home, dir) = arm_home();
        let key = ProcKey {
            pid: 9,
            start_us: 3,
        };
        let rows = vec![Transition {
            key,
            kind: Kind::Regain,
            command: "claude".into(),
        }];
        emit_one(&home, &arm.state, PassOutcome::Rows(rows));
        let log = crate::events::committed_journal_text(&home.events_jsonl());
        assert!(log.contains("remote_control_regained"), "log: {log}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A quiet pass still writes its tick row, so silence is readable as
    /// a ran-and-found-nothing, not a never-ran.
    #[test]
    fn a_quiet_pass_writes_a_quiet_tick_row() {
        let (arm, home, dir) = arm_home();
        emit_one(&home, &arm.state, PassOutcome::Rows(Vec::new()));
        let log = crate::events::committed_journal_text(&home.events_jsonl());
        assert!(log.contains("\"skip_reason\":\"quiet\""), "log: {log}");
        assert!(
            log.contains("\"arm\":\"remote_control_watch\""),
            "log: {log}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An unresolved gateway refuses the pass loudly: error tick row, no
    /// presence rows, and the remembered state stays untouched.
    #[test]
    fn an_unresolved_gateway_is_an_error_not_a_guess() {
        let (arm, home, dir) = arm_home();
        let key = ProcKey {
            pid: 11,
            start_us: 5,
        };
        arm.state
            .present
            .lock()
            .unwrap()
            .insert(key, Presence::Live);
        emit_one(&home, &arm.state, PassOutcome::GatewayUnresolved);
        let log = crate::events::committed_journal_text(&home.events_jsonl());
        assert!(log.contains("\"skip_reason\":\"error\""), "log: {log}");
        assert!(
            arm.state.present.lock().unwrap().contains_key(&key),
            "the error path must not prune state"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The address cache resolves once per TTL window and re-resolves
    /// after it lapses.
    #[test]
    fn the_addr_cache_resolves_once_per_ttl() {
        let cache: Mutex<Option<(Instant, HashSet<IpAddr>)>> = Mutex::new(None);
        let mut calls = 0u32;
        {
            let mut resolve = || {
                calls += 1;
                HashSet::from([IpAddr::from([1, 2, 3, 4])])
            };
            assert!(bridge_addrs(&cache, &mut resolve).is_some());
            assert!(bridge_addrs(&cache, &mut resolve).is_some());
        }
        assert_eq!(calls, 1, "the second read inside the TTL pays no resolve");
        {
            let mut guard = cache.lock().unwrap();
            guard.replace((
                Instant::now() - ADDR_CACHE_TTL - Duration::from_secs(1),
                HashSet::new(),
            ));
        }
        {
            let mut resolve = || {
                calls += 1;
                HashSet::from([IpAddr::from([1, 2, 3, 5])])
            };
            assert!(bridge_addrs(&cache, &mut resolve).is_some());
        }
        assert_eq!(calls, 2, "an expired cache re-resolves");
    }

    /// An empty resolution is a refusal, not an empty presence.
    #[test]
    fn an_empty_resolution_refuses() {
        let cache: Mutex<Option<(Instant, HashSet<IpAddr>)>> = Mutex::new(None);
        let mut resolve = || HashSet::new();
        assert!(bridge_addrs(&cache, &mut resolve).is_none());
    }
}
