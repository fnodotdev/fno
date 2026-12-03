//! The wake meter: how much of the lead's own transcript is machine wake
//! against a typed turn, plus the subagent token spend those notifications
//! carried. Same single-read posture as [`crate::refusal_rate`]: the file is
//! read once, and an unreadable transcript is an error, never a silent zero.

use crate::harness::{AsHarness, Harness};
use serde_json::{json, Value};
use std::collections::HashMap;

/// Machine wakes beyond 3 to 1 over typed turns is the attention line the
/// check-in prints OVER at (lead-5317-succeed-g3 ran 6.5 to 1). A named
/// constant, the same stance as `DEFAULT_BLUEPRINT_CEILING`: no config key.
const WAKE_RATIO_CEILING: u64 = 3;

pub(crate) fn wake_class(provenance: crate::provenance::Provenance) -> Option<bool> {
    use crate::provenance::{HarnessKind, Provenance};
    match provenance {
        Provenance::Relay(_)
        | Provenance::Harness(HarnessKind::LoopWakeup)
        | Provenance::Harness(HarnessKind::StopHook)
        | Provenance::Keepalive => Some(true),
        Provenance::Operator | Provenance::Unknown => Some(false),
        Provenance::Harness(_) => None,
    }
}

pub(crate) fn wake_meter_text(
    harness: &str,
    raw: &str,
    since_epoch: Option<f64>,
) -> Result<Value, String> {
    let turns = if harness.as_harness() == Harness::Codex {
        crate::provenance::codex_shaped_turns(raw)
    } else {
        crate::provenance::claude_shaped_turns(raw)
    };
    let mut machine: u64 = 0;
    let mut user: u64 = 0;
    // Per task id, in notify order: latest value overall, latest before the
    // cutoff, latest at or after it. The counts are cumulative per id, so the
    // spend since the last beat is the after-minus-before delta, never a sum.
    // A codex rollout carries no task notifications, so the token fields read
    // their session floor (0) there.
    let mut tokens: HashMap<String, (u64, u64, Option<u64>)> = HashMap::new();
    for turn in turns {
        if turn.text.is_empty() {
            continue;
        }
        let prov =
            crate::provenance::classify_turn(&turn.obj, &crate::provenance::BusIndex::empty(), "");
        // A held-park heartbeat turn is neither machine nor user: the lead
        // re-parked, so the turn measures nothing about the wake balance,
        // and a permanently parked lead must not read OVER on heartbeats
        // alone. Only machine-provenance turns skip, so a typed turn
        // quoting the marker still counts as user. The marker is
        // lead_wake::park_beat_text's own token seam.
        match wake_class(prov) {
            Some(true) if turn.text.contains("daemon (held-park heartbeat") => {}
            Some(true) => machine += 1,
            Some(false) => user += 1,
            None => {}
        }
        if turn.text.contains("<task-notification>") {
            for (id, n) in parse_task_tokens(&turn.text) {
                let before = match (turn.ts_epoch, since_epoch) {
                    (_, None) => true,
                    // a stampless notification cannot be placed in the window
                    (None, Some(_)) => true,
                    (Some(ts), Some(cut)) => ts < cut,
                };
                let slot = tokens.entry(id).or_insert((0, 0, None));
                slot.0 = n;
                if before {
                    slot.1 = n;
                } else {
                    slot.2 = Some(n);
                }
            }
        }
    }
    let tokens_session: u64 = tokens.values().map(|t| t.0).sum();
    let tokens_since = match since_epoch {
        None => tokens_session,
        Some(_) => tokens
            .values()
            .filter_map(|t| t.2.map(|after| after.saturating_sub(t.1)))
            .sum(),
    };
    let ratio = if user == 0 {
        Value::Null
    } else {
        json!(machine as f64 / user as f64)
    };
    let over = machine > WAKE_RATIO_CEILING * user;
    Ok(json!({
        "machine": machine,
        "user": user,
        "ratio": ratio,
        "over": over,
        "tokens_since": tokens_since,
        "tokens_session": tokens_session,
    }))
}

/// Every `<task-id>` / `<subagent_tokens>` pair in the body: a claude wake
/// can batch several `<task-notification>` blocks into one user row.
fn parse_task_tokens(text: &str) -> Vec<(String, u64)> {
    text.split("<task-notification>")
        .skip(1)
        .filter_map(|block| {
            let id = between(block, "<task-id>", "</task-id>")?;
            let n = between(block, "<subagent_tokens>", "</subagent_tokens>")?;
            Some((id.to_string(), n.trim().parse::<u64>().ok()?))
        })
        .collect()
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}

#[cfg(test)]
#[path = "wake_meter_tests.rs"]
mod tests;
