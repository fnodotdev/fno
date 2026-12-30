//! The hold front commands: `hold` and `hold-release`.
//!
//! Both read and write the session's hold record in the fno-mail hold
//! store. The receipt and help name do-not-disturb (DND); the command
//! is `hold`.

use super::send::engine::deliver_live_guarded;
use crate::mail_header::{render_held_release, HeldMessage, HeldRelease};
use crate::mail_hold::{clock_description, hold_store, live_hold, max_hold, put_hold};
use crate::mail_notify_self::read_bus;
use crate::paths::AgentsHome;
use crate::spawn_context::{resolve_self_identity, OwnedDisposition};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::{Duration, Instant};

use fno_mail::hold::SetBy;
use fno_mail::session::SessionId;
use fno_mail::state::{DeliveryState, Parked};
use fno_mail::turn::TurnText;

/// The identity refusal shared by both commands: hold writes a record for one
/// session, so an unprovable self is a hard stop, not a default.
/// The ambiguous case prints its own detail; the generic line is the
/// missing-identity message only, matching the Python leg's per-case output.
fn self_identity_or_exit() -> Option<(String, String)> {
    let home = AgentsHome::from_env();
    let ident = resolve_self_identity(&|name| std::env::var(name).ok(), None, None, &home);
    if matches!(ident.disposition, OwnedDisposition::Ambiguous) {
        eprintln!("cannot decide which session is 'self': multiple harness markers present (inherited env?)");
        eprintln!("a hold on the wrong session holds another agent's mail");
        return None;
    }
    match (ident.session_id.clone(), ident.harness.clone()) {
        (Some(session_id), Some(harness)) => Some((session_id, harness)),
        _ => {
            eprintln!("no provable harness identity - there is no session to hold mail for");
            None
        }
    }
}

/// The hold command's `mail_hold_stamped` writer value, as the event schema
/// names it.
const HOLD_WRITER: &str = "hold_verb"; // verb-wording: allow (event writer enum value)

const HOLD_USAGE: &str =
    "usage: fno mail admin hold (--on | --for <minutes> | --minutes <minutes> | --off | --status)
  --on         do-not-disturb until the hold ceiling (mail.hold.max_minutes)
  --for N      do-not-disturb for N wall-clock minutes
  --minutes N  do-not-disturb until N quiet minutes pass
  --off        lift do-not-disturb and deliver what it held
  --status     say whether do-not-disturb is on";

/// `hold`: write this session's hold record. A bare call
/// prints usage and writes nothing: an arm is always a choice the caller
/// names, never a default a stray call falls into. Every hold has an end:
/// `--on` asks for the ceiling, and a longer ask is capped there.
pub fn run_hold(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("{HOLD_USAGE}");
        return 2;
    }
    let mut minutes: Option<i64> = None;
    let mut for_minutes: Option<i64> = None;
    let mut on = false;
    let mut status = false;
    let mut off = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--minutes" => match it.next().and_then(|v| v.parse::<i64>().ok()) {
                Some(v) => minutes = Some(v),
                None => {
                    eprintln!("error: --minutes wants an integer");
                    return 2;
                }
            },
            "--for" => match it.next().and_then(|v| v.parse::<i64>().ok()) {
                Some(v) => for_minutes = Some(v),
                None => {
                    eprintln!("error: --for wants an integer");
                    return 2;
                }
            },
            "-h" | "--help" => {
                println!("{HOLD_USAGE}");
                return 0;
            }
            "--on" => on = true,
            "--status" => status = true,
            "--off" => off = true,
            other => {
                eprintln!("hold: unknown argument {other:?}");
                return 2;
            }
        }
    }
    if [minutes.is_some(), for_minutes.is_some(), on]
        .iter()
        .filter(|x| **x)
        .count()
        > 1
    {
        eprintln!("error: --on, --minutes and --for are mutually exclusive");
        return 2;
    }
    let Some((session_id, harness)) = self_identity_or_exit() else {
        return 3;
    };
    let handle = crate::identity::canonical_handle(&session_id);

    if status {
        println!("{}", status_line(&session_id, &handle, chrono::Utc::now()));
        return 0;
    }

    if off {
        let was_on = live_hold(&session_id, chrono::Utc::now()).is_some();
        // A miss stays on the bus, and the arm's release timer retries it.
        let (result, _) = release(&session_id, 0, true);
        emit_release_marker(&result);
        if result.get("hold_cleared").and_then(Value::as_bool) != Some(true) {
            eprintln!("hold NOT off: the hold record could not be removed, so {handle} still holds mail. Retry, or check the mail-hold store.");
            return 1;
        }
        let held = result
            .get("held_count")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if held > 0 {
            println!(
                "hold off: delivered {held} held message(s) ({} deduped) - {}",
                result
                    .get("deduped_count")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                result.get("outcome").and_then(Value::as_str).unwrap_or(""),
            );
        } else if was_on {
            println!("hold off: do-not-disturb cleared for {handle}; no mail was waiting");
        } else {
            println!("hold off: do-not-disturb was not on for {handle}; nothing to clear");
        }
        return 0;
    }

    let idle = minutes.is_some();
    let length = match for_minutes.or(minutes) {
        Some(window) if window < 1 => {
            eprintln!(
                "error: {} must be at least 1",
                if idle { "--minutes" } else { "--for" }
            );
            return 2;
        }
        // The clamp keeps a huge ask from overflowing the duration; the
        // record caps it at the ceiling anyway.
        Some(window) => chrono::Duration::minutes(window.min(7 * 24 * 60)),
        None if on => max_hold(),
        None => {
            eprintln!("{HOLD_USAGE}");
            return 2;
        }
    };
    // The gate finds a session by its registry row, so the row exists
    // before the hold does.
    if let Err(exc) = register_existing_session(&harness, &session_id) {
        eprintln!("hold: {exc}");
        return 1;
    }
    let hold = match put_hold(&session_id, length, idle, SetBy::User, HOLD_WRITER) {
        Ok(hold) => hold,
        Err(exc) => {
            eprintln!("hold: {exc}");
            return 1;
        }
    };
    crate::mail_hold::spawn_release_timer(&session_id);
    let minutes = (hold.until() - chrono::Utc::now())
        .num_seconds()
        .div_euclid(60)
        .max(0)
        + 1;
    println!(
        "do-not-disturb on for {handle}: {}, holds until {} ({minutes}m), then delivers itself.",
        clock_description(&hold),
        hold.until().format("%H:%M:%S UTC"),
    );
    0
}

/// The `--status` line. A hold is live with an end, or there is none; a
/// mail-only row says so, because it holds typed text but is not a hold.
pub(crate) fn status_line(
    session_id: &str,
    handle: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> String {
    if let Some(hold) = live_hold(session_id, now) {
        if hold.set_by() == SetBy::Conversation {
            return format!(
                "{handle}: holding mail, machine-armed while you talk ({}), lifts about 2 min after your answer",
                clock_description(&hold)
            );
        }
        let ms = (hold.until() - now).num_milliseconds();
        let label = if ms < 60_000 {
            format!("~{}s", ms / 1000)
        } else {
            format!("~{}m", (ms + 59_999) / 60_000)
        };
        return format!(
            "{handle}: holding mail, {}, lifts in {label}",
            clock_description(&hold)
        );
    }
    let mail_only = entry_for(session_id)
        .and_then(|e| e.delivery_policy)
        .as_deref()
        == Some(crate::mail_hold::MAIL_ONLY);
    if mail_only {
        format!("{handle}: no hold - this session takes mail only, never typed text")
    } else {
        format!("{handle}: no hold - mail delivers normally")
    }
}

/// `hold-release`: wait out the hold on `--handle` (a full session id),
/// then drain what it held. A record that is gone, ended, or removed by
/// `--off` all mean the wait is over.
pub fn run_hold_release(args: &[String]) -> i32 {
    let mut handle: Option<String> = None;
    let mut poll_s: f64 = 15.0;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            // A flag-shaped value is a typo'd invocation; a quiet exit
            // would hide the miss.
            "--handle" => match it.next() {
                Some(v) if !v.starts_with("--") => handle = Some(v.clone()),
                _ => {
                    eprintln!("error: --handle is required");
                    return 2;
                }
            },
            "--poll-s" => match it.next().and_then(|v| v.parse::<f64>().ok()) {
                Some(v) => poll_s = v,
                None => {
                    eprintln!("error: --poll-s wants a number");
                    return 2;
                }
            },
            other => {
                eprintln!("hold-release: unknown argument {other:?}");
                return 2;
            }
        }
    }
    let Some(handle) = handle else {
        eprintln!("error: --handle is required");
        return 2;
    };
    let Ok(session) = SessionId::parse(&handle) else {
        eprintln!("error: --handle wants a full session id, got {handle:?}");
        return 2;
    };
    let store = hold_store();
    let started = Instant::now();
    loop {
        let Some(hold) = store.get(&session) else {
            break;
        };
        // Milliseconds, not whole seconds: a 0.4 s remainder read as 0 and
        // released before the deadline.
        let remaining_ms = (hold.until() - chrono::Utc::now()).num_milliseconds();
        if remaining_ms <= 0 {
            break;
        }
        let nap = Duration::from_millis(remaining_ms as u64)
            .min(Duration::from_secs_f64(poll_s.max(1.0)));
        std::thread::sleep(nap);
    }
    let held_for_s = started.elapsed().as_secs() as i64;
    let (mut result, mut more) = release(session.as_str(), held_for_s, true);
    emit_release_marker(&result);
    let mut said = verdict(&result);
    let mut nap = RETRY_FIRST;
    while retry_due(&result, more) && started.elapsed() < RETRY_BOUND {
        std::thread::sleep(nap);
        nap = (nap * 2).min(RETRY_CAP);
        // A newer hold has its own timer, and that one owns the mail.
        if live_hold(session.as_str(), chrono::Utc::now()).is_some() {
            break;
        }
        (result, more) = release(session.as_str(), held_for_s, false);
        let now_said = verdict(&result);
        if now_said != said {
            emit_release_marker(&result);
            said = now_said;
        }
    }
    println!("{}", serde_json::to_string(&result).unwrap_or_default());
    0
}

/// The first wait after a missed release, doubled up to [`RETRY_CAP`].
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_CAP: Duration = Duration::from_secs(60);
/// The timer gives up here; the mail stays on the bus for the prompt drain.
const RETRY_BOUND: Duration = Duration::from_secs(24 * 3600);

fn outcome_of(result: &Value) -> (&str, &str) {
    let field = |k| result.get(k).and_then(Value::as_str).unwrap_or("");
    (field("outcome"), field("miss_reason"))
}

fn verdict(result: &Value) -> (String, String) {
    let (outcome, reason) = outcome_of(result);
    (outcome.to_string(), reason.to_string())
}

/// True while held mail is still owed: a miss, or rows behind another
/// sender's in-flight one. A session with no row can take nothing.
fn retry_due(result: &Value, more: bool) -> bool {
    let (outcome, reason) = outcome_of(result);
    reason != "no-registry-row" && (outcome == "inject-missed" || more)
}

/// Drain the held bus for `session_id`. `clear` removes its hold record
/// first, so the lanes the drain hands over to read no hold; a retry passes
/// false so it can never remove a newer hold. The second value is true when
/// rows were left behind an in-flight one.
pub(crate) fn release(session_id: &str, held_for_s: i64, clear: bool) -> (Value, bool) {
    let session = SessionId::parse(session_id).ok();
    let clock_text = session
        .as_ref()
        .and_then(|s| hold_store().get(s))
        .map(|h| clock_description(&h))
        .unwrap_or_else(|| "no hold".to_string());
    let hold_cleared = match &session {
        Some(s) if clear => hold_store().clear(s).is_ok(),
        _ => true,
    };

    let home = AgentsHome::from_env();
    let entry = entry_for(session_id);
    let sid = entry.as_ref().and_then(|e| e.harness_session_id.clone());
    let drain_id = sid.clone().unwrap_or_else(|| session_id.to_string());
    let forms = [crate::spawn_context::session_identity_key(&drain_id)];
    let handle = session_id;

    // One releaser per session: `--off`, the timer and a re-armed timer
    // would otherwise each type the same rows.
    let lock = crate::agent_lock::AgentLock::acquire(
        &home,
        &format!("mail-release-{}", crate::mail_hold::identity_key(&drain_id)),
        Duration::from_secs(5),
    );
    let bus = crate::mail_paths::state_bus_dir(&home);
    let msgs = read_bus(&bus);
    let mut merged: Vec<Value> = Vec::new();
    for form in &forms {
        for m in crate::mail_control_drain::unread_messages(&bus, &msgs, form) {
            merged.push(m.clone());
        }
    }
    let mut merged = dedupe_keep_order_by_id(merged);
    if let Some(present) = crate::mail_control_drain::model_present_mail_ids(
        &crate::claude_drive::claude_projects_dir(),
        &drain_id,
    ) {
        merged.retain(|m| !present.contains(&str_field(m, "id", "?")));
    }
    let rows: Vec<&Value> = merged.iter().collect();
    let cut = crate::mail_inflight::first_marked(&rows, &drain_id);
    let waits_on_flight = cut == Some(0);
    merged.truncate(cut.unwrap_or(merged.len()));
    // Rows an unconfirmed try typed: ack what the transcript now shows.
    let (landed, unseen) = match (&lock, &sid) {
        (Ok(_), Some(sid)) => ack_landed(sid, handle, &bus, &msgs),
        _ => (0, 0),
    };
    let more = cut.is_some() || unseen > 0;
    let held_count = merged.len();

    let mut miss_reason: Option<String> = None;
    let mut outcome = if landed > 0 { "delivered" } else { "empty" }.to_string();
    if lock.is_err() || waits_on_flight {
        outcome = "inject-missed".to_string();
        miss_reason = Some("release-busy".to_string());
    } else if held_count > 0 {
        match (&entry, &sid) {
            (Some(entry), Some(sid)) => {
                match deliver_batch(
                    &entry.harness,
                    sid,
                    &merged,
                    held_for_s,
                    handle,
                    &bus,
                    &msgs,
                ) {
                    Ok(()) => outcome = "delivered".to_string(),
                    Err(reason) => {
                        outcome = "inject-missed".to_string();
                        miss_reason = reason;
                    }
                }
            }
            _ => {
                outcome = "inject-missed".to_string();
                miss_reason = Some("no-registry-row".to_string());
            }
        }
    }

    let result = json!({
        "handle": handle,
        "clock": clock_text,
        "held_count": held_count,
        "deduped_count": 0,
        "held_for_s": held_for_s,
        "outcome": outcome,
        "miss_reason": miss_reason,
        "hold_cleared": hold_cleared,
    });
    (result, more)
}

/// Type one digest of `merged` into `sid` and, once it reached the recipient,
/// retire its rows. `Err` carries the lane's reason for the miss.
fn deliver_batch(
    harness: &Option<String>,
    sid: &str,
    merged: &[Value],
    held_for_s: i64,
    handle: &str,
    bus: &std::path::Path,
    msgs: &[Value],
) -> Result<(), Option<String>> {
    let messages: Vec<HeldMessage> = merged
        .iter()
        .map(|m| HeldMessage {
            sender: str_field(m, "from", "?"),
            sent_at: str_field(m, "ts", ""),
            id: str_field(m, "id", "?"),
            body: str_field(m, "body", ""),
        })
        .collect();
    let digest = render_held_release(&HeldRelease {
        held_for_s,
        harness: harness.clone(),
        messages,
    });
    let turn = crate::mail_envelope::render_at(
        &json!({"mode": "held-release", "body": digest}),
        &AgentsHome::shared_registry_json(),
    )
    .and_then(|framed| TurnText::held_release(&framed).map_err(|e| e.to_string()))
    .map_err(|e| Some(truncate_160(format!("deliver-raised:ValueError: {e}"))))?;
    let ids: Vec<String> = merged.iter().map(|m| str_field(m, "id", "?")).collect();
    // The prompt drain stops at a marked row, so it never renders what is
    // being typed.
    for id in &ids {
        crate::mail_inflight::mark(sid, id);
    }
    let state = deliver_held(sid, &turn);
    for id in &ids {
        crate::mail_inflight::unmark(sid, id);
    }
    if let Err(reason) = proof_of(&state) {
        settle_miss(sid, merged, reason.as_deref());
        return Err(reason);
    }
    retire(merged, &state, sid, handle, bus, msgs);
    Ok(())
}

/// Ok when the recipient holds the digest: a turn record, or the harness's
/// own queue. Bytes that reached it with neither read as not confirmed.
fn proof_of(state: &DeliveryState) -> Result<(), Option<String>> {
    if state.is_accepted() || state.parked_where() == Some(Parked::HarnessQueue) {
        return Ok(());
    }
    if state.reached() {
        return Err(Some("not-confirmed".to_string()));
    }
    Err(state.reason().map(|r| truncate_160(r.to_string())))
}

/// Ack `rows` as delivered to `sid`.
fn retire(
    rows: &[Value],
    state: &DeliveryState,
    sid: &str,
    handle: &str,
    bus: &std::path::Path,
    msgs: &[Value],
) {
    let form = crate::spawn_context::session_identity_key(sid);
    for m in rows {
        let id = str_field(m, "id", "?");
        crate::mail_notify_self::advance_main_cursor(bus, msgs, &form, &id);
        // Without the state row a sender's retry would type this message a
        // second time.
        crate::mail_receipt::record(&id, state, &str_field(m, "from", "?"), sid);
        crate::mail_notify_self::emit_marker(handle, m, "printed");
    }
}

/// After a missed try: when the bytes may be in, not yet on record, `rows`
/// are parked for good. They stay unread, and the state row keeps a sender's
/// retry off them.
fn settle_miss(sid: &str, rows: &[Value], reason: Option<&str>) {
    // Whole tokens: `session-store-unreadable` refuses before any byte.
    let may_be_in = reason.is_some_and(|r| {
        r.split(';')
            .any(|token| ["not-confirmed", "probe-unavailable", "unreadable"].contains(&token))
    });
    if !may_be_in {
        return;
    }
    for m in rows {
        let id = str_field(m, "id", "?");
        if crate::mail_inflight::park(sid, &id) {
            let from = str_field(m, "from", "?");
            crate::mail_receipt::record(&id, &DeliveryState::Injected, &from, sid);
        }
    }
}

/// Ack the parked rows a digest in `sid`'s transcript shows. Returns how many
/// it acked and how many still wait.
fn ack_landed(sid: &str, handle: &str, bus: &std::path::Path, msgs: &[Value]) -> (usize, usize) {
    let parked = crate::mail_inflight::parked(sid);
    if parked.is_empty() {
        return (0, 0);
    }
    let Some(transcript) = crate::mail_inject::recipient_transcript(sid) else {
        return (0, parked.len());
    };
    let ids: Vec<String> = parked.iter().cloned().collect();
    let typed = typed_in_digest(&transcript, &ids);
    ack_typed(&typed, sid, handle, bus, msgs);
    (typed.len(), parked.len() - typed.len())
}

/// Which of `ids` the digest in `sid`'s transcript shows. None when no
/// transcript can be read: printing twice beats losing a row.
pub(crate) fn typed_ids(sid: &str, ids: &[String]) -> HashSet<String> {
    crate::mail_inject::recipient_transcript(sid)
        .map(|transcript| typed_in_digest(&transcript, ids))
        .unwrap_or_default()
}

/// A digest submitted late is this very prompt, not yet in the transcript:
/// ack the parked rows it names, so they do not print beside it.
pub(crate) fn ack_submitted(bus: &std::path::Path, sid: &str, prompt: &str) {
    let ids: Vec<String> = crate::mail_inflight::parked(sid).into_iter().collect();
    if ids.is_empty() || !prompt.contains(DIGEST_MARK) {
        return;
    }
    let typed = named_in(&[prompt], &ids);
    ack_typed(&typed, sid, sid, bus, &read_bus(bus));
}

/// Ack and unpark the `typed` rows.
fn ack_typed(
    typed: &HashSet<String>,
    sid: &str,
    handle: &str,
    bus: &std::path::Path,
    msgs: &[Value],
) {
    let rows: Vec<Value> = dedupe_keep_order_by_id(
        msgs.iter()
            .filter(|m| typed.contains(&str_field(m, "id", "?")))
            .filter(|m| crate::mail_control_drain::deliverable(m))
            .cloned()
            .collect(),
    );
    retire(&rows, &DeliveryState::Injected, sid, handle, bus, msgs);
    for id in typed {
        crate::mail_inflight::unpark(sid, id);
    }
}

/// The words every held digest's first line carries.
const DIGEST_MARK: &str = " held messages · ";

/// A retry follows its try by minutes, so its digest sits near the end of a
/// transcript that can be hundreds of MB.
const DIGEST_TAIL_BYTES: u64 = 8 * 1024 * 1024;

fn tail_of(path: &std::path::Path, bytes: u64) -> std::io::Result<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(bytes)))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    Ok(String::from_utf8_lossy(&tail).into_owned())
}

/// Which of `ids` a held-mail digest in `transcript` names. Only digest rows
/// count, so an id the session merely read elsewhere is still typed.
fn typed_in_digest(transcript: &std::path::Path, ids: &[String]) -> HashSet<String> {
    let text = tail_of(transcript, DIGEST_TAIL_BYTES).unwrap_or_default();
    let mut digests = Vec::new();
    for row in text.lines() {
        // The tail can open mid-row: a row that does not parse holds nothing.
        if let Ok(value) = serde_json::from_str::<Value>(row) {
            digests_in(&value, &mut digests);
        }
    }
    let digests: Vec<&str> = digests.iter().map(String::as_str).collect();
    named_in(&digests, ids)
}

/// Every string of one transcript row that carries a held digest.
fn digests_in(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) if s.contains(DIGEST_MARK) => out.push(s.clone()),
        Value::Array(items) => items.iter().for_each(|v| digests_in(v, out)),
        Value::Object(map) => map.values().for_each(|v| digests_in(v, out)),
        _ => {}
    }
}

/// Which of `ids` the header and fold lines of `digests` name. An id a body
/// cites proves nothing.
fn named_in(digests: &[&str], ids: &[String]) -> HashSet<String> {
    let mut named = HashSet::new();
    for digest in digests {
        // A steered digest is one line, so a header can open anywhere in it.
        let flat = !digest.trim().contains('\n');
        for line in digest.lines().map(str::trim) {
            let ticks: Vec<usize> = if flat {
                line.match_indices('`').map(|(at, _)| at).collect()
            } else {
                vec![0]
            };
            for (n, &at) in ticks.iter().enumerate() {
                named.extend(crate::mail_header::delivered_msg_id(&line[at..]));
                // A word typed right behind the digest lands on its last line.
                let close = if flat {
                    ticks.get(n + 1).copied()
                } else {
                    line.match_indices('`').nth(1).map(|(end, _)| end)
                };
                let span = close.map_or(line, |end| &line[at..=end]);
                named.extend(crate::mail_header::held_release_fold_ids(span));
            }
        }
    }
    ids.iter()
        .filter(|id| named.contains(*id))
        .cloned()
        .collect()
}

/// The release marker, in the hybrid row shape the deleted Python emitter
/// wrote: flat kind-keyed fields beside the envelope keys, committed to the
/// state-root store (`paths.state_dir() / "events.jsonl"`), never the
/// agents-home journal. A failed commit warns to stderr and swallows, as
/// Python's emitter did.
fn emit_release_marker(result: &Value) {
    let pick = |k: &str| result.get(k).cloned().unwrap_or(Value::Null);
    let data = json!({
        "handle": pick("handle"),
        "held_count": pick("held_count"),
        "outcome": pick("outcome"),
        "miss_reason": pick("miss_reason"),
        "held_for_s": pick("held_for_s"),
    });
    let mut row = data.clone();
    row["ts"] = json!(chrono::Utc::now().to_rfc3339());
    row["kind"] = json!("mail_hold_released");
    row["type"] = json!("mail_hold_released");
    row["source"] = json!("agents");
    row["data"] = data;
    let journal = match crate::agents_config::state_dir(std::path::Path::new(".")) {
        Some(root) => root.join("events.jsonl"),
        None => {
            eprintln!("warning: no state dir; mail_hold_released not committed");
            return;
        }
    };
    if let Err(error) = crate::event_store::append_envelope(&journal, &row.to_string(), None) {
        eprintln!("warning: could not commit mail_hold_released: {error}");
    }
}

fn entry_for(session_id: &str) -> Option<crate::state::RegistryEntry> {
    let registry = crate::state::load_registry(&AgentsHome::shared_registry_json()).ok()?;
    crate::mail_hold::sole_row_for_token(&registry, session_id).map(|i| registry.entries[i].clone())
}

/// The register refusals, checked alone so the hold command can refuse before
/// it arms a clock.
fn registrable(harness: &str, session_id: &str) -> Result<(), String> {
    if std::env::var_os("FNO_AGENT_SELF").is_some_and(|v| !v.is_empty()) {
        return Err(
            "refusing to register from inside a session that has FNO_AGENT_SELF set".to_string(),
        );
    }
    if !crate::provider::KNOWN_HARNESSES.contains(&harness) {
        return Err(format!("unknown harness for registration: {harness}"));
    }
    if session_id.is_empty() {
        return Err("no session id to register".to_string());
    }
    Ok(())
}

/// Register this session's row, minting one when absent. Port of the Python
/// register_existing_session: refusal inside a self-spawn, a known-harness
/// check, idempotent refresh on (harness, harness_session_id).
/// A minted row gets `created_at` now.
pub(crate) fn register_existing_session(harness: &str, session_id: &str) -> Result<(), String> {
    registrable(harness, session_id)?;
    let print_run = crate::claude_ask::hand_typed_print_run(Some(harness));
    // A print run exits with its answer, so it takes no pane. The census
    // walk behind the claim runs before the registry lock.
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let claim = (!print_run)
        .then(|| crate::pane_claim::join_claim(harness, session_id, &cwd))
        .flatten();
    register_session_row(harness, session_id, print_run, claim.as_ref())
        .map_err(|e| format!("registry write failed: {e}"))
}

/// The mint and the refresh. A print run typed by hand files as headless, the
/// word the session report gives the same run. The skill hooks adopt a run
/// after its session report, so this mint is the only one that run gets.
fn register_session_row(
    harness: &str,
    session_id: &str,
    print_run: bool,
    claim: Option<&crate::pane_claim::PaneClaim>,
) -> Result<(), crate::state::StateError> {
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let path = AgentsHome::shared_registry_json();
    // Resolved before the registry lock: the census walk reads the whole
    // process table.
    let ambient_pid = crate::spawn_context::session_identity_ambient(std::process::id()).0;
    crate::state::update_registry(&path, |registry| {
        let existing = registry.entries.iter_mut().enumerate().find(|(_, e)| {
            e.harness.as_deref() == Some(harness)
                && e.harness_session_id.as_deref() == Some(session_id)
        });
        if let Some((idx, row)) = existing {
            if row.cwd.is_empty() {
                row.cwd = cwd.clone();
            }
            crate::register::bind_own_pid(row, ambient_pid);
            crate::pane_claim::bind_row(&mut registry.entries, idx, claim);
            return;
        }
        let base = crate::identity::canonical_handle(session_id);
        let mut name = base.clone();
        let mut n = 1;
        while registry.entries.iter().any(|e| e.name == name) {
            n += 1;
            name = format!("{base}-{n}");
        }
        registry.entries.push(crate::state::RegistryEntry {
            name,
            harness: Some(harness.to_string()),
            substrate: print_run.then(|| "headless".to_string()),
            cwd,
            status: crate::AgentStatus::Idle,
            created_at: now,
            ..crate::state::RegistryEntry::new(
                Some(session_id.to_string()),
                crate::state::Lineage::unproven(
                    "mail-hold register: self-registration carries no parent edge",
                ),
            )
        });
        let idx = registry.entries.len() - 1;
        crate::pane_claim::bind_row(&mut registry.entries, idx, claim);
    })
}

/// One delivery attempt over the same lane ladder a send walks: pane, codex
/// thread, keeper, daemon or control socket, by the recipient's row. Guarded,
/// because nobody watches a release.
fn deliver_held(session_id: &str, turn: &TurnText) -> DeliveryState {
    let row = crate::client_commands::load_registry_entries(&AgentsHome::shared_registry_json())
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.get("harness_session_id").and_then(Value::as_str) == Some(session_id));
    let Some(row) = row else {
        return DeliveryState::failed("no-registry-row");
    };
    let mut reasons = Vec::new();
    let state = deliver_live_guarded(&row, turn, "mail-hold", &mut reasons);
    // A codex turn that went out unanswered can be running: typing it again
    // would deliver twice.
    if reasons
        .iter()
        .chain(state.reason().map(str::to_string).iter())
        .any(|r| r.contains(crate::codex_inject::TURN_UNACKED))
    {
        return DeliveryState::Injected;
    }
    state
}

fn str_field(m: &Value, key: &str, blank: &str) -> String {
    m.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(blank)
        .to_string()
}

fn dedupe_keep_order_by_id(messages: Vec<Value>) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for m in messages {
        if seen.insert(str_field(&m, "id", "?")) {
            out.push(m);
        }
    }
    out
}

fn truncate_160(detail: String) -> String {
    detail.chars().take(160).collect()
}

#[cfg(test)]
#[path = "hold_tests.rs"]
mod tests;
