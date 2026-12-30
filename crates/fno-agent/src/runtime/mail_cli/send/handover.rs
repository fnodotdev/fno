//! fno wakes the agent that started a worker when that worker sends it mail.
//!
//! The sender asks by leaving `<id>.ask` in `<bus>/handover/`, the daemon
//! takes it by renaming it to `<id>.taken`, so each side knows who owns the
//! message. The daemon decides again who may be woken and keeps its schedule
//! in a ledger under the agents home. A source it cannot read starts no turn.

use super::lanes::later_try_can_fix;
use super::verify::post_send_settle_seconds;
use crate::client_commands::{find_agent_entry, load_registry_entries, ResolveError};
use crate::paths::AgentsHome;
use fno_mail::state::{newest_state, DeliveryState};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Most turns one worker starts in its starter per rolling hour. Without a
/// limit the two can answer each other without end.
const WAKES_PER_HOUR: usize = 6;
const HOUR_S: u64 = 3600;
/// A request older than this was left by a sender that died before it gave
/// up, and a live sender waits for seconds.
const STALE_ASK_S: u64 = 300;

/// What the daemon remembers. It lives where a started worker cannot write.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Ledger {
    asks: BTreeMap<String, Ask>,
    /// `worker starter` -> when each wake happened.
    wakes: BTreeMap<String, Vec<u64>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Ask {
    asked_at: u64,
    attempts: u32,
    next_at: u64,
    /// Set before any byte is typed. Still set at the next pass means the
    /// daemon died while typing, so the message is never typed again.
    typing: bool,
    done: bool,
}

/// The two places the handover lives.
pub(super) struct Places {
    pub(super) bus: PathBuf,
    pub(super) ledger: PathBuf,
    pub(super) chats: PathBuf,
}

impl Places {
    fn here() -> Option<Self> {
        let bus = crate::mail_paths::state_bus_dir_opt()?;
        let home = AgentsHome::from_env();
        let ledger = home.root().join("mail-wake").join("ledger.json");
        let chats = crate::chats::chats_dir();
        Some(Self { bus, ledger, chats })
    }

    fn folder(&self) -> PathBuf {
        self.bus.join("handover")
    }

    fn file(&self, id: &str, end: &str) -> PathBuf {
        self.folder().join(format!("{id}.{end}"))
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

fn bus_rows(bus: &Path) -> Option<Vec<Value>> {
    let text = std::fs::read_to_string(bus.join("messages.jsonl")).ok()?;
    Some(
        text.lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect(),
    )
}

fn send_row<'a>(rows: &'a [Value], id: &str) -> Option<&'a Value> {
    rows.iter()
        .find(|r| text(r, "id") == id && text(r, "kind") == "send")
}

/// The pair a send may wake: its sender's registry row names the recipient as
/// the session that started it. `None` for no row, two rows, no recorded
/// starter, or any other recipient.
pub(super) fn wake_target(registry: &[Value], send: &Value) -> Option<String> {
    let sender = find_agent_entry(registry, text(send, "from")).ok()?;
    let worker = text(sender, "harness_session_id");
    let starter = text(sender, "spawned_by_session");
    if worker.is_empty() || starter.is_empty() || worker == starter {
        return None;
    }
    let stated = text(send, "from_session");
    if !stated.is_empty() && stated != worker {
        return None;
    }
    let to = text(send, "to");
    let recipient = match find_agent_entry(registry, to) {
        Ok(row) => text(row, "harness_session_id"),
        // A codex thread needs no registry row, so only its full id counts.
        Err(ResolveError::NotFound(_)) => to,
        Err(ResolveError::Ambiguous(_)) => return None,
    };
    (recipient == starter).then(|| format!("{worker} {starter}"))
}

/// Whether the header the daemon would type names this message and resolves to
/// the same registry row as the row's `from`.
fn header_names_sender(registry: &[Value], send: &Value) -> bool {
    let first = text(send, "body").lines().next().unwrap_or_default();
    let Some((who, id, _)) = crate::mail_ids::split_header_span(first)
        .and_then(|(inner, _)| crate::mail_ids::header_fields(inner))
    else {
        return false;
    };
    let named = find_agent_entry(registry, who.strip_prefix('@').unwrap_or(who));
    let sender = find_agent_entry(registry, text(send, "from"));
    crate::numbers::mail_hash(id) == text(send, "id")
        && matches!((named, sender), (Ok(a), Ok(b)) if std::ptr::eq(a, b))
}

/// An absent ledger is empty. One that cannot be read or parsed is `None`.
fn load_ledger(path: &Path) -> Option<Ledger> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Ledger::default()),
        Err(_) => None,
    }
}

fn save_ledger(path: &Path, ledger: &Ledger) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, serde_json::to_vec(ledger)?)?;
    std::fs::rename(temp, path)
}

fn recent_wakes(ledger: &Ledger, pair: &str, now: u64) -> usize {
    ledger.wakes.get(pair).map_or(0, |times| {
        times.iter().filter(|t| now < **t + HOUR_S).count()
    })
}

#[derive(Deserialize)]
struct Cursor {
    #[allow(dead_code)]
    last_seen_id: String,
}

/// A cursor file that is there but says nothing leaves "read or not" unknown.
fn cursor_unknown(bus: &Path, name: &str) -> bool {
    match std::fs::read_to_string(bus.join("cursors").join(format!("{name}.json"))) {
        Ok(text) => serde_json::from_str::<Cursor>(&text).is_err(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

fn still_unread(bus: &Path, rows: &[Value], id: &str, to: &str) -> bool {
    crate::mail_control_drain::unread_messages(bus, rows, to)
        .iter()
        .any(|m| text(m, "id") == id)
}

/// Whether a later pass may try again. `not-confirmed` may have landed.
pub(super) fn retry_later(reason: &str) -> bool {
    let tokens = || reason.split(';').map(str::trim);
    !tokens().any(|t| t == "not-confirmed")
        && tokens().any(|t| later_try_can_fix(t) || matches!(t, "option-prompt" | "prompt-unread"))
}

/// What one pass does with one taken message.
enum Step {
    /// Nothing is left to deliver: it arrived, was read or was withdrawn.
    Forget,
    /// The daemon gives up and says why on the bus.
    Drop(&'static str),
    Deliver(String),
}

fn step(
    places: &Places,
    rows: &[Value],
    registry: Option<&[Value]>,
    ledger: &Ledger,
    id: &str,
    ask: &Ask,
    now: u64,
) -> Step {
    let Some(send) = send_row(rows, id) else {
        return Step::Forget;
    };
    if ask.done || newest_state(rows, id).reached() {
        return Step::Forget;
    }
    if ask.typing {
        return Step::Drop("the daemon stopped while it typed, so it may have arrived");
    }
    if now >= ask.asked_at + HOUR_S {
        return Step::Drop("the recipient was not free for 1 hour");
    }
    let to = text(send, "to");
    if cursor_unknown(&places.bus, to) {
        return Step::Drop("the read mark of the recipient is unreadable");
    }
    if !still_unread(&places.bus, rows, id, to) {
        return Step::Forget;
    }
    let unconfirmed = Step::Drop("it cannot confirm that the recipient started the sender");
    let Some(registry) = registry else {
        return unconfirmed;
    };
    let Some(pair) = wake_target(registry, send) else {
        return unconfirmed;
    };
    if !header_names_sender(registry, send) {
        return Step::Drop("the header of the message does not match its sender and id");
    }
    if recent_wakes(ledger, &pair, now) >= WAKES_PER_HOUR {
        return Step::Drop("the wake limit for this hour is reached");
    }
    Step::Deliver(pair)
}

fn say_dropped(places: &Places, rows: &[Value], id: &str, why: &str) {
    let Some(send) = send_row(rows, id) else {
        return;
    };
    let state = DeliveryState::failed(format!("fno daemon stopped: {why}"));
    let row = crate::mail_receipt::state_row(id, &state, text(send, "from"), text(send, "to"));
    let live = places.bus.join("messages.jsonl");
    if let Err(e) = crate::announce::append_line_open(&live, &row, &places.chats) {
        eprintln!("mail-handover: the last state of {id} was not written: {e}");
    }
}

fn taken_ids(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(".taken").map(str::to_string))
        .collect()
}

/// Rename every request the daemon has not owned yet.
pub(super) fn take(places: &Places) {
    let Ok(entries) = std::fs::read_dir(places.folder()) else {
        return;
    };
    for name in entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
    {
        let Some(id) = name.strip_suffix(".ask") else {
            continue;
        };
        let ask = places.file(id, "ask");
        let fresh = std::fs::metadata(&ask)
            .and_then(|m| m.modified())
            .is_ok_and(|at| at.elapsed().unwrap_or_default().as_secs() < STALE_ASK_S);
        // A sender that gave up removed it first, and then it is not ours.
        if fresh {
            std::fs::rename(ask, places.file(id, "taken")).ok();
        } else {
            std::fs::remove_file(ask).ok();
        }
    }
}

/// One delivery pass over the taken requests, oldest first. A ledger that
/// cannot be read or saved stops the pass before any turn.
pub(super) fn pass(
    places: &Places,
    now: u64,
    registry: Option<&[Value]>,
    deliver: &mut dyn FnMut(&str) -> DeliveryState,
) {
    let Some(mut ledger) = load_ledger(&places.ledger) else {
        eprintln!("mail-handover: ledger unreadable, nothing delivered");
        return;
    };
    let Some(rows) = bus_rows(&places.bus) else {
        return;
    };
    // A request that still waits keeps its entry, with the typing mark in it.
    ledger
        .asks
        .retain(|id, a| now < a.asked_at + 2 * HOUR_S || places.file(id, "taken").exists());
    ledger.wakes.retain(|_, times| {
        times.retain(|t| now < *t + HOUR_S);
        !times.is_empty()
    });
    let mut queue: Vec<(u64, String)> = taken_ids(&places.folder())
        .into_iter()
        .map(|id| {
            let ask = ledger.asks.entry(id.clone()).or_insert_with(|| Ask {
                asked_at: now,
                ..Ask::default()
            });
            (ask.asked_at, id)
        })
        .collect();
    queue.sort();
    // Recipient -> when its earliest waiting message is tried again.
    let mut waiting: HashMap<String, u64> = HashMap::new();
    for (_, id) in queue {
        let to = send_row(&rows, &id)
            .map_or("", |r| text(r, "to"))
            .to_string();
        let mut ask = ledger.asks.get(&id).cloned().unwrap_or_default();
        let finished = match step(places, &rows, registry, &ledger, &id, &ask, now) {
            Step::Forget => true,
            Step::Drop(why) => {
                say_dropped(places, &rows, &id, why);
                true
            }
            // A later message never passes an earlier one that still waits.
            Step::Deliver(_) if waiting.contains_key(&to) || now < ask.next_at => {
                ask.next_at = *waiting.entry(to.clone()).or_insert(ask.next_at);
                false
            }
            Step::Deliver(pair) => {
                ask.typing = true;
                ledger.asks.insert(id.clone(), ask.clone());
                if let Err(e) = save_ledger(&places.ledger, &ledger) {
                    eprintln!("mail-handover: ledger not saved, nothing delivered: {e}");
                    return;
                }
                let state = deliver(&id);
                ask.typing = false;
                if state.reached() {
                    ledger.wakes.entry(pair).or_default().push(now);
                    true
                } else if state.reason().is_some_and(retry_later) {
                    ask.attempts += 1;
                    let wait = crate::mail_arm::retry_backoff(ask.attempts);
                    ask.next_at = now + wait.as_secs();
                    waiting.insert(to.clone(), ask.next_at);
                    false
                } else {
                    let reason = state.reason().unwrap_or("not delivered");
                    if reason.contains("not-confirmed") {
                        ledger.wakes.entry(pair).or_default().push(now);
                    }
                    say_dropped(places, &rows, &id, reason);
                    true
                }
            }
        };
        ask.done = finished;
        ledger.asks.insert(id.clone(), ask);
        if let Err(e) = save_ledger(&places.ledger, &ledger) {
            eprintln!("mail-handover: ledger not saved: {e}");
            return;
        }
        if finished {
            std::fs::remove_file(places.file(&id, "taken")).ok();
        }
    }
}

#[derive(Default)]
pub(crate) struct Arm {
    in_flight: Arc<AtomicBool>,
}

/// Whether a taken request is ready for a try, so an idle tick never reads
/// the bus. An unreadable ledger is not ready.
fn due(places: &Places, now: u64) -> bool {
    let ids = taken_ids(&places.folder());
    !ids.is_empty()
        && load_ledger(&places.ledger).is_some_and(|ledger| {
            ids.iter()
                .any(|id| ledger.asks.get(id).is_none_or(|a| now >= a.next_at))
        })
}

/// One daemon tick: take every request now, so a sender never waits on a slow
/// delivery, then deliver off the loop, one pass at a time.
pub(crate) fn maybe_tick(arm: &Arm) {
    let Some(places) = Places::here() else {
        return;
    };
    take(&places);
    if !due(&places, now_secs()) || arm.in_flight.swap(true, Ordering::SeqCst) {
        return;
    }
    let flag = Arc::clone(&arm.in_flight);
    tokio::task::spawn_blocking(move || {
        let _gate =
            crate::runtime::arm_pass::Gate::new(flag, "mail_handover", Duration::from_secs(5));
        let registry = load_registry_entries(&AgentsHome::shared_registry_json()).ok();
        pass(&places, now_secs(), registry.as_deref(), &mut |id| {
            super::retry::retry_message(id, true).unwrap_or_else(DeliveryState::failed)
        });
    });
}

/// What became of a send the sender offered to the daemon.
enum Offer {
    NotEligible,
    Limited(String),
    Reached(DeliveryState),
    Taken,
    Nobody,
}

/// Poll `done` until it answers or `seconds` run out.
fn wait_for<T>(seconds: f64, mut done: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    loop {
        if let Some(value) = done() {
            return Some(value);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn offer(places: &Places, id: &str) -> Offer {
    let registry = load_registry_entries(&AgentsHome::shared_registry_json()).ok();
    let rows = bus_rows(&places.bus).unwrap_or_default();
    let eligible = send_row(&rows, id).and_then(|send| {
        let pair = wake_target(registry.as_deref()?, send)?;
        Some((pair, text(send, "to").to_string()))
    });
    let Some((pair, to)) = eligible else {
        return Offer::NotEligible;
    };
    let Some(ledger) = load_ledger(&places.ledger) else {
        return Offer::Nobody;
    };
    if recent_wakes(&ledger, &pair, now_secs()) >= WAKES_PER_HOUR {
        return Offer::Limited(to);
    }
    let temp = places.file(id, "tmp");
    let asked = std::fs::create_dir_all(places.folder())
        .and_then(|()| std::fs::write(&temp, b""))
        .and_then(|()| std::fs::rename(&temp, places.file(id, "ask")));
    if asked.is_err() {
        return Offer::Nobody;
    }
    let settle = post_send_settle_seconds();
    let ask = places.file(id, "ask");
    let taken = wait_for(settle * 5.0, || (!ask.exists()).then_some(()));
    // Removing our own request settles the race: only one side owns it.
    if taken.is_none() && std::fs::remove_file(&ask).is_ok() {
        return Offer::Nobody;
    }
    let reached = || -> Option<DeliveryState> {
        let state = newest_state(&bus_rows(&places.bus)?, id);
        state.reached().then_some(state)
    };
    let outcome = wait_for(settle * 10.0, || match reached() {
        Some(state) => Some(Offer::Reached(state)),
        None if places.file(id, "taken").exists() => None,
        None => Some(reached().map_or(Offer::Nobody, Offer::Reached)),
    });
    match outcome {
        // It left the daemon because the recipient read it, so do not resend.
        Some(Offer::Nobody)
            if bus_rows(&places.bus).is_some_and(|r| !still_unread(&places.bus, &r, id, &to)) =>
        {
            Offer::Taken
        }
        Some(outcome) => outcome,
        None => Offer::Taken,
    }
}

/// How a stranded send goes on.
pub(super) enum Handed {
    /// A receipt is printed and the send is done.
    Done,
    /// Nobody will deliver it.
    No,
    /// Nobody will deliver it, and this line says why.
    Limited(String),
}

/// Hand a send that this session cannot deliver to the daemon.
pub(super) fn hand_over(msg_id: &str, subject: Option<&str>, target: &str) -> Handed {
    let Some(places) = Places::here() else {
        return Handed::No;
    };
    let line = |status: &str| {
        println!(
            "{}",
            crate::mail_receipt::json_line(msg_id, subject, target, status)
        );
    };
    match offer(&places, msg_id) {
        Offer::Reached(state) => {
            line(&fno_mail::state::receipt(&state, " [by the fno daemon]"));
            Handed::Done
        }
        Offer::Taken => {
            line("queued (durable) [handed to the fno daemon]");
            println!("{}", crate::mail_receipt::daemon_took_it(msg_id, target));
            Handed::Done
        }
        Offer::Limited(to) => Handed::Limited(format!(
            "fno woke {to} for this worker {WAKES_PER_HOUR} times in the past hour and does not wake it again yet."
        )),
        Offer::NotEligible | Offer::Nobody => Handed::No,
    }
}

#[cfg(test)]
#[path = "handover_tests.rs"]
mod tests;
