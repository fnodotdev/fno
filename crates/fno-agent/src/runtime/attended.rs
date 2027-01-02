//! The attended-session guard: a typed user turn inside the
//! window holds a session against every reap and stop. The age instrument
//! can read a live transcript quiet (an account store the probe misses, a
//! resumed session id); the turn record itself is the witness that cannot
//! miss, classified by the same provenance rules `fno-agent intel` folds
//! with. Retirement itself is the origin rule in `gc.rs`: an fno-started
//! row retires after one idle hour and a user-started row never does;
//! these reads are the stop command's and the sweep's short-window witnesses.

use crate::provenance::{
    classify_turn, is_user_turn, turn_text, turn_ts_epoch, BusIndex, HarnessKind, Provenance,
};
use crate::state::RegistryEntry;
use serde_json::Value;
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// How recent a typed turn must be to hold a session: 15 minutes.
pub(crate) const WINDOW_SECS: i64 = 15 * 60;

/// A person spoke: the witnessed operator turn, the unbound typed turn,
/// and a hand-run slash command (the operator acting) all count; keepalive
/// pings, mail and relay envelopes, and every synthetic harness shape do
/// not.
fn typed(p: Provenance) -> bool {
    matches!(
        p,
        Provenance::Operator
            | Provenance::Unknown
            | Provenance::Harness(HarnessKind::CommandInvocation)
    )
}

/// First `open`..`close` block body in `text`, trimmed.
pub(crate) fn xml_block<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let rest = &text[start..];
    let body = match rest.find(close) {
        Some(end) => &rest[..end],
        None => rest,
    };
    Some(body.trim())
}

/// True when a typed turn's text is the row's recorded spawn payload: the
/// machine's seed, never a person's turn. Two shapes on the wire - the raw
/// payload (harnesses that log the prompt verbatim) and claude's rendering
/// of a seeded slash command, where the payload's first token becomes
/// `<command-name>` and the remainder lands inside `<command-args>`.
/// Compared on the reminder-stripped text the classifier reads; anything
/// subtler fails open, keeping today's hold rather than exempting a turn a
/// person typed.
pub(crate) fn is_spawn_seed_turn(text: &str, seed: &str) -> bool {
    let text = crate::provenance::system_reminder_re()
        .replace_all(text, "")
        .to_string();
    let text = text.trim();
    let seed = seed.trim();
    if text.is_empty() || seed.is_empty() {
        return false;
    }
    if text == seed {
        return true;
    }
    let Some(name) = xml_block(text, "<command-name>", "</command-name>") else {
        return false;
    };
    let args = xml_block(text, "<command-args>", "</command-args>").unwrap_or("");
    let mut seed_parts = seed.splitn(2, char::is_whitespace);
    let command = seed_parts.next().unwrap_or("");
    let rest = seed_parts.next().unwrap_or("").trim();
    bare_command(name) == bare_command(command) && args == rest
}

/// A command token without its slash or `fno:` namespace: the pane door
/// delivers `/target` and claude renders `/fno:target`, one command.
fn bare_command(token: &str) -> &str {
    let token = token.trim_start_matches(['/', '$']);
    token.strip_prefix("fno:").unwrap_or(token)
}

/// The bus index both arms classify with, read off the state root the way
/// `liveness_sweep` reads it.
fn bus_for(home: &crate::paths::AgentsHome) -> BusIndex {
    BusIndex::load(&crate::mail_paths::bus_log_path(
        home.root().parent().unwrap_or(home.root()),
    ))
}

/// True when the mux witnessed a human Enter for `session` within the bind
/// window of the turn at `turn_epoch`: an `operator_submit` row from
/// `SUBMIT_WINDOW_AFTER_MS` before the turn to `SUBMIT_WINDOW_BEFORE_MS`
/// after it. The same window the intel fold binds a turn to its submit with.
pub(crate) fn witnessed_submit(journal: &Path, session: &str, turn_epoch: f64) -> bool {
    let turn_ms = (turn_epoch * 1000.0) as i64;
    crate::operator_witness::submitted_since(
        journal,
        session,
        turn_ms - crate::operator_witness::SUBMIT_WINDOW_AFTER_MS,
        turn_ms,
    )
}

/// The newest typed turn in ONE transcript, as an age in seconds; `None`
/// when the file holds none. A row without a parseable timestamp cannot
/// testify; a future stamp reads as now. This is the RECENCY read the
/// 15-minute window hold and the stop refusal use: a person spoke a
/// moment ago, whatever machine turn followed.
fn typed_age_in_file(
    path: &PathBuf,
    bus: &BusIndex,
    session: &str,
    now: i64,
    spawn_payload: Option<&str>,
    witness: Option<&Path>,
) -> Option<i64> {
    let Ok(file) = std::fs::File::open(path) else {
        return None;
    };
    let mut newest: Option<i64> = None;
    for line in std::io::BufReader::new(file).split(b'\n') {
        let Ok(line) = line else { continue };
        let Ok(obj) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if !is_user_turn(&obj) {
            continue;
        }
        let prov = classify_turn(&obj, bus, session);
        if !typed(prov) {
            continue;
        }
        // The recorded seed exempts the machine's own turn on every typed
        // shape: a prose brief classifies Unknown, not CommandInvocation, and
        // the exact match below is what proves it the machine's, so the
        // classified kind never gates the comparison.
        if spawn_payload.is_some_and(|seed| is_spawn_seed_turn(&turn_text(&obj), seed)) {
            continue;
        }
        let Some(ts) = turn_ts_epoch(&obj) else {
            continue;
        };
        // A row footnote minted counts only turns the mux witnessed. Its
        // first turn is a spawn payload no recorded seed need match (enriched
        // after the row was written, or a lead's own wording), and a person
        // typing into a worker pane always leaves an operator_submit row.
        if witness.is_some_and(|journal| !witnessed_submit(journal, session, ts)) {
            continue;
        }
        let age = (now - ts as i64).max(0);
        newest = Some(newest.map_or(age, |n: i64| n.min(age)));
    }
    newest
}

/// Age in seconds of the newest typed user turn across `paths`, `None`
/// when no transcript holds one. A row without a parseable timestamp
/// cannot testify; a future stamp reads as now. `spawn_payload` is the
/// row's recorded seed: a typed turn matching it is the machine's spawn
/// payload, never a person, and never holds. `witness` is the events journal
/// a footnote-minted row must find an `operator_submit` in; `None` keeps the
/// unwitnessed read for rows a person started by hand.
pub(crate) fn newest_typed_turn_age_s(
    paths: &[PathBuf],
    bus: &BusIndex,
    session: &str,
    now: i64,
    spawn_payload: Option<&str>,
    witness: Option<&Path>,
) -> Option<i64> {
    newest_typed_turn_within(
        paths,
        bus,
        session,
        now,
        spawn_payload,
        witness,
        WINDOW_SECS,
    )
}

fn newest_typed_turn_within(
    paths: &[PathBuf],
    bus: &BusIndex,
    session: &str,
    now: i64,
    spawn_payload: Option<&str>,
    witness: Option<&Path>,
    window: i64,
) -> Option<i64> {
    let mut newest: Option<i64> = None;
    for path in paths {
        // Transcripts are append-only JSONL: a file quiet past the window
        // cannot hold an in-window typed turn, so the full read is skipped.
        if let Ok(mtime) = std::fs::metadata(path).and_then(|m| m.modified()) {
            let m = mtime
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0) as i64;
            if now - m > window {
                continue;
            }
        }
        if let Some(age) = typed_age_in_file(path, bus, session, now, spawn_payload, witness) {
            newest = Some(newest.map_or(age, |n: i64| n.min(age)));
        }
    }
    newest
}

/// The journal a row's typed turns must be witnessed in: footnote minted a
/// `spawn` row, so only a witnessed human Enter can be a person's turn.
fn witness_journal(home: &crate::paths::AgentsHome, origin: Option<&str>) -> Option<PathBuf> {
    (origin == Some("spawn")).then(|| home.events_jsonl())
}

/// The sweep's one-row gate: `Some(hold)` when the row's transcript
/// carries a typed turn inside the window. A row the age seam already
/// reads fresh (`quiet`) skips the read - `kept_active` holds it.
/// The bus is the sweep's one cell: the log and its rotations run to tens
/// of megabytes, and a parse per row made one pass take minutes.
pub(crate) fn sweep_hold(
    id: &str,
    home: &crate::paths::AgentsHome,
    bus: &std::cell::OnceCell<BusIndex>,
    hits: Option<Vec<PathBuf>>,
    sid: &str,
    quiet: bool,
    now: i64,
    hold_age_s: Option<i64>,
    hold_age_basis: &'static str,
    spawn_payload: Option<&str>,
    origin: Option<&str>,
) -> Option<crate::gc_sweep::Hold> {
    if quiet {
        return None;
    }
    let hits = hits?;
    let bus = bus.get_or_init(|| bus_for(home));
    let typed_age = newest_typed_turn_age_s(
        &hits,
        bus,
        sid,
        now,
        spawn_payload,
        witness_journal(home, origin).as_deref(),
    )?;
    (typed_age <= WINDOW_SECS).then(|| crate::gc_sweep::Hold {
        id: id.to_string(),
        reason: "attended",
        detail: format!("typed user turn {typed_age}s ago"),
        age_s: hold_age_s,
        age_basis: hold_age_basis,
        escalated: false,
    })
}

/// The stop-command refusal: `Some(why)` when the row's store-resolved
/// transcript carries a typed turn inside the window. The bus join keys on
/// the row's harness session id, the same key `fno-agent intel` joins on.
/// The caller names its own error shape.
pub(crate) fn stop_refusal(home: &crate::paths::AgentsHome, e: &RegistryEntry) -> Option<String> {
    typed_within(home, e, WINDOW_SECS).map(|age| format!("typed user turn {age}s ago"))
}

/// The age of the row's newest typed turn, when a person typed it inside `window`.
pub(crate) fn typed_within(
    home: &crate::paths::AgentsHome,
    e: &RegistryEntry,
    window: i64,
) -> Option<i64> {
    let mut index = crate::gc_inventory::HarnessStoreIndex::default();
    let hits = index.matches(e)?;
    let now = crate::daemon::now_epoch_secs();
    let sid = e.harness_session_id.as_deref().unwrap_or("");
    let bus = bus_for(home);
    newest_typed_turn_within(
        &hits,
        &bus,
        sid,
        now,
        e.spawn_payload.as_deref(),
        witness_journal(home, e.origin.as_deref()).as_deref(),
        window,
    )
    .filter(|age| *age <= window)
}

#[cfg(test)]
#[path = "attended_tests.rs"]
mod tests;
