//! The spawn placement read: which host takes the next worker.
//!
//! A `--machine <host>` pin relays the spawn through the existing
//! spawn-remote relay. With no pin, the fleet map answers: each machine's
//! daemon publishes its machine_watch sample (CPU fraction and verdict)
//! and capacity state (the session cap), so the caller reads every host's
//! free session slots and load, and the host with the most headroom takes
//! the worker when it beats this machine. A stale beat, `takes-work` off,
//! a hot or runaway verdict, or an unknown cap: the host never takes one.
//! No `store.remote_url`, an unreadable map, or no better host: the spawn
//! falls through to the local gate unchanged, where a refusal names the
//! host and its load.
//!
//! A relayed spawn never re-places. The relayed words carry `--spawned-by`
//! (the cross-host parent edge), and a same-host forward rides
//! `FNO_MAIL_LOCAL_FORWARD`, so the far intercept skips and the target
//! host's own gate answers.

use crate::fleet_beacon::{self, Machine, Session};
use crate::paths::AgentsHome;
use crate::store_remote;
use crate::AgentStatus;
use serde_json::Value;

/// The caller-side placement flags on the thread lane. Portal geometry
/// belongs to the caller's mux (dispatch_launch's remote-thread rule), so a
/// relayed thread spawn carries none of them and the caller places the
/// portal from its own params after the receipt.
pub const THREAD_STRIP: &[&str] = &[
    "--tab",
    "--portal",
    "--split",
    "-x",
    "--from",
    "--workspace",
    "--squad",
    "-s",
];

/// The pane lane keeps its target-host placement (dispatch_launch's rule:
/// remote panes anchor on the target host), so only the caller's mux-session
/// anchor is stripped.
pub const PANE_STRIP: &[&str] = &["--mux-session"];

/// One host that may take the worker: its free session slots and load.
#[derive(Debug, Clone, PartialEq)]
pub struct HostPick {
    pub host: String,
    /// The account ssh connects as, when the map holds one.
    pub login: Option<String>,
    pub free: i64,
    pub cpu: Option<f64>,
}

/// True when the spawn carries a machine-local credential id: `--account`
/// or `--dispatch-account`. The remote host resolves the id against its own
/// account store, and one that does not register the id refuses the spawn
/// there (mac2 refused zai on 2026-11-07). The fleet map carries no
/// account inventory, so an account-bearing spawn stays local, like a
/// node-bound one. An eval worker stays local too: its own env carries
/// `crate::evals::runner::EVAL_WORKER_MARKER`, set by the eval runner that
/// spawned this `fno` process. The readiness probe (`ready_or_here`) would
/// still catch a missing remote cwd, but every eval attempt paying an ssh
/// round trip for a question whose answer is always "no" is pointless, and
/// the machine an eval runs on is a deliberate choice this fleet map never
/// held in the first place.
pub fn stays_local(params: &Value) -> bool {
    std::env::var_os(crate::evals::runner::EVAL_WORKER_MARKER).is_some_and(|v| v == "1")
        || ["account", "dispatch_account", "kit"].iter().any(|key| {
            params
                .get(*key)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        })
}

/// Whether the spawn already rode a relay leg and must not re-place: the
/// explicit `--spawned-by` marker stamped at the parse. The ambient parent
/// capture stamps `spawned_by_session` on every in-session spawn; that is
/// provenance, never a leg.
pub fn relay_leg(params: &Value) -> bool {
    params.get("spawned_by_explicit").and_then(Value::as_bool) == Some(true)
}

/// The pre-fence `--machine` pin, space or `=` spelling. A duplicate or a
/// value with an `@` reads as a typo and is the caller's error.
pub fn pinned_host(args: &[String]) -> Result<Option<String>, String> {
    let mut pin: Option<String> = None;
    let mut it = args.iter();
    while let Some(word) = it.next() {
        if word == "--" {
            break;
        }
        if word == "--machine" {
            if pin.is_some() {
                return Err("spawn takes one --machine".to_string());
            }
            let value = it
                .next()
                .ok_or_else(|| "--machine needs a host".to_string())?;
            if value.is_empty() || value.contains('@') {
                return Err(format!("--machine takes a bare host, got {value:?}"));
            }
            pin = Some(value.clone());
        } else if let Some(v) = word.strip_prefix("--machine=") {
            if pin.is_some() {
                return Err("spawn takes one --machine".to_string());
            }
            if v.is_empty() || v.contains('@') {
                return Err(format!("--machine takes a bare host, got {v:?}"));
            }
            pin = Some(v.to_string());
        }
    }
    Ok(pin)
}

/// Build the relay tail. Strips the `strip` flags (each with its value,
/// space or `=` form, never past a `--` fence) and the consumed `--machine`
/// pin, then carries `name_to_carry` across: a plain pre-fence `--name`
/// extends with `@host`, an `@`-bearing `--name` is left alone (it carries
/// its own address), and with no `--name` at all `--name <name>@<host>` is
/// injected at the front.
pub fn relay_args(args: &[String], host: &str, name_to_carry: &str, strip: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut name_seen = false;
    let mut it = args.iter();
    while let Some(word) = it.next() {
        if word == "--" {
            out.push(word.clone());
            out.extend(it.cloned());
            break;
        }
        let (flag, inline) = match word.split_once('=') {
            Some((f, v)) => (f.to_string(), Some(v.to_string())),
            None => (word.clone(), None),
        };
        if strip.contains(&flag.as_str()) {
            if inline.is_none() {
                it.next();
            }
            continue;
        }
        // The pin is consumed the moment the relay picks its target: the
        // plan carries the host, and pin beside the carried @name is a
        // refusal at the plan.
        if flag == "--machine" {
            if inline.is_none() {
                it.next();
            }
            continue;
        }
        if flag == "--name" && !name_seen {
            name_seen = true;
            let was_inline = inline.is_some();
            let value = match inline {
                Some(v) => v,
                // A dangling bare --name rides: the gate refuses it with its
                // own voice, so the relay stays infallible.
                None => match it.next() {
                    Some(v) => v.clone(),
                    None => {
                        out.push(word.clone());
                        continue;
                    }
                },
            };
            if !value.contains('@') {
                let extended = format!("{value}@{host}");
                if !was_inline {
                    out.push(word.clone());
                    out.push(extended);
                } else {
                    out.push(format!("--name={extended}"));
                }
                continue;
            }
        }
        out.push(word.clone());
    }
    if !name_seen {
        let mut with_name = vec!["--name".to_string(), format!("{name_to_carry}@{host}")];
        with_name.extend(out);
        return with_name;
    }
    out
}

/// The machine's live sessions in the fleet read: rows with no status yet
/// and rows whose status is one of the census live words.
pub fn live_count(sessions: &[Session], machine_id: &str) -> usize {
    sessions
        .iter()
        .filter(|s| s.machine_id == machine_id)
        .filter(|s| {
            s.status
                .as_deref()
                .map_or(true, |st| AgentStatus::LIVE_STATUSES.contains(&st))
        })
        .count()
}

/// Whether the machine may take a worker: fresh beat, takes-work on, verdict
/// not hot or runaway, and a capacity figure it can judge.
pub fn eligible(machine: &Machine, now: i64) -> bool {
    let fresh = now - machine.beat_at <= fleet_beacon::DEFAULT_FRESH_S;
    // The host is a shared-store word, and ssh reads a leading dash as an
    // option.
    fresh
        && !machine.host.starts_with('-')
        && machine.takes_work
        && !matches!(machine.verdict.as_deref(), Some("hot") | Some("runaway"))
        && machine.cap.is_some()
}

/// The login the fleet map holds for a host the caller named. No store, an
/// unreadable map or an unknown host answers `None`, and ssh picks the user.
pub fn map_login(host: &str) -> Option<String> {
    fleet_beacon::login_of(&store_remote::configured().ok()??, host)
}

/// The pin as a pick: a pinned host relays regardless of the numbers.
pub fn pinned_pick(host: String) -> HostPick {
    HostPick {
        login: map_login(&host),
        host,
        free: 0,
        cpu: None,
    }
}

/// Whether the pin names this machine: a same-host pin never relays, the
/// local gate takes it (today's behavior, portal placement included).
pub fn same_host_pin(host: &str) -> bool {
    fno_mail::address::normalize_host(host) == crate::name_ledger::local_bus_host()
}

/// Whether a leg that must not re-place carries a pin naming another host.
/// A relay leg's tail lost its pin at the strip, so a pin on a leg is a
/// direct caller contradicting the leg; a local forward is same-host by
/// definition. Refusing names why instead of dropping the pin silently.
pub fn leg_refuses_pin(pinned: Option<&str>, leg: bool) -> bool {
    leg && pinned.is_some_and(|host| !same_host_pin(host))
}

/// Whether the spawn words read machine-local state: the operator turn
/// queue and the claims root live in this machine's fno home, so a payload
/// that names them needs this machine's answers. The match is a lowercase
/// substring over the pre-fence words, because a payload usually rides as
/// one quoted token; the join catches a split argv too. A prose false
/// positive only keeps the spawn local, the safe direction; an explicit
/// pin still overrides the sniff.
pub fn reads_local_state(args: &[String]) -> bool {
    let mut joined = String::new();
    for word in args {
        if word == "--" {
            break;
        }
        joined.push_str(&word.to_lowercase());
        joined.push(' ');
    }
    joined.contains("inbox user")
        || joined.contains("inbox operator")
        || joined.contains("agents claim")
        || joined.contains("agent claim")
}

/// The relay receipt's final line: the host is named whether the relay
/// placed the worker or the leg failed, so a tail reader always sees where
/// the spawn went. The early "spawn relays to" line stays progress; this
/// line is the receipt.
pub fn receipt_line(host: &str, how: &str, code: i32) -> String {
    if code == 0 {
        format!("spawn placed on {host} ({how})")
    } else {
        format!("spawn to {host} failed (exit {code})")
    }
}

/// The pick when its host can take the worker, else `None`: the spawn runs
/// on this machine, and one line names the host and the reason. A pin is not
/// asked, because the caller chose the machine and its refusal must stay loud.
pub fn ready_or_here(pick: HostPick, pinned: bool, cwd: Option<&str>) -> Option<HostPick> {
    if pinned {
        return Some(pick);
    }
    let target = crate::spawn_remote::ssh_target(&pick.host, pick.login.as_deref());
    let refusal = crate::spawn_remote::refusal(&target, cwd, crate::spawn_remote::READY_SECS);
    let Some(why) = refusal else {
        return Some(pick);
    };
    eprintln!(
        "fno agent spawn: {} (least-loaded) takes no worker, so this one starts here: {why}",
        pick.host
    );
    None
}

/// Rank the candidates by free slots, then by lower CPU; the caller relays
/// only when the winner beats the local machine's own free slots (`None`
/// never relays: an unknown local headroom keeps today's behavior).
pub fn pick<'a>(candidates: &'a [HostPick], local_free: Option<i64>) -> Option<&'a HostPick> {
    let best = candidates.iter().max_by(|a, b| {
        a.free.cmp(&b.free).then(
            a.cpu
                .partial_cmp(&a.cpu)
                .unwrap_or(std::cmp::Ordering::Equal),
        )
    });
    let best = best?;
    match local_free {
        Some(local) if best.free > local => Some(best),
        _ => None,
    }
}

/// The fleet read behind the placement decision: this machine's own row from
/// the local sample and capacity state, every eligible remote machine ranked,
/// and the winner only when it beats local. A hot or runaway local verdict
/// reads as zero local headroom, so a cooler host takes the worker.
pub fn best_remote_host(home: &AgentsHome, now: i64) -> Result<Option<HostPick>, String> {
    let local = fleet_beacon::local_machine(home, now);
    let Some(remote) = store_remote::configured()? else {
        return Ok(None);
    };
    let fleet = fleet_beacon::read(&remote)?;
    let local_live = live_count(&fleet.sessions, &local.machine_id);
    let local_free = match local.cap {
        Some(cap) => {
            let free = cap - local_live as i64;
            if matches!(local.verdict.as_deref(), Some("hot") | Some("runaway")) {
                Some(0)
            } else {
                Some(free.max(0))
            }
        }
        None => None,
    };
    let candidates: Vec<HostPick> = fleet
        .machines
        .iter()
        .filter(|m| m.machine_id != local.machine_id)
        .filter(|m| eligible(m, now))
        .map(|m| HostPick {
            host: m.host.clone(),
            login: m.login.clone(),
            free: m.cap.unwrap_or(0) - live_count(&fleet.sessions, &m.machine_id) as i64,
            cpu: m.cpu,
        })
        .filter(|c| c.free > 0)
        .collect();
    Ok(pick(&candidates, local_free).cloned())
}

#[cfg(test)]
#[path = "spawn_place_tests.rs"]
mod tests;
