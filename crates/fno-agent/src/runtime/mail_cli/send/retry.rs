//! `fno-agent mail-threads retry <id>`: run the live ladder again for one
//! sent message that never reached the recipient. The retry reuses the
//! staged envelope and its id, so the thread shows one message with a new
//! state, never a second copy.

use super::engine::{
    deliver_live, deliver_live_guarded, load_and_resolve_target, mail_inject_codex,
    registered_family1_state,
};
use crate::harness::{AsHarness, Harness};
use fno_mail::state::{newest_state, DeliveryState};
use serde_json::Value;

/// The retry of message `id`: `Err` names why it did not run at all.
pub(crate) fn retry_message(id: &str) -> Result<DeliveryState, String> {
    retry(id, false)
}

/// [`retry_message`] for the daemon, which types into a pane nobody watches.
pub(super) fn retry_message_guarded(id: &str) -> Result<DeliveryState, String> {
    retry(id, true)
}

fn retry(id: &str, guarded: bool) -> Result<DeliveryState, String> {
    let bus = crate::mail_paths::state_bus_dir_opt().ok_or("no mail bus to read")?;
    let text = std::fs::read_to_string(bus.join("messages.jsonl"))
        .map_err(|e| format!("mail bus unreadable: {e}"))?;
    let rows: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let field = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let row = rows
        .iter()
        .find(|r| field(r, "id") == id && field(r, "kind") == "send")
        .ok_or_else(|| format!("{id} is not a sent message on the bus"))?;
    // A message whose bytes sit with the recipient would arrive twice.
    let current = newest_state(&rows, id);
    if current.reached() {
        return Err(format!(
            "{id} is {}: the recipient already holds it, so a retry would deliver it twice",
            current.word()
        ));
    }
    let (to, from, wrapped) = (field(row, "to"), field(row, "from"), field(row, "body"));
    // A stored body with no header would land headerless, so it is no turn.
    let turn = fno_mail::turn::TurnText::parse(&wrapped)
        .map_err(|e| format!("{id} has no delivered-mail header to retype: {e}"))?;
    // The staged row carries no harness. The queued one does.
    let to_codex = rows
        .iter()
        .any(|r| field(r, "id") == id && field(r, "to_harness").as_harness() == Harness::Codex);
    let mut reasons = Vec::new();
    let (entry, state) = match load_and_resolve_target(&to, &from) {
        Ok((_, entry)) => {
            let state = if guarded {
                deliver_live_guarded(&entry, &turn, &from, &mut reasons)
            } else {
                let family1 = registered_family1_state(&entry);
                deliver_live(&entry, &turn, &from, None, &mut reasons, &family1)
            };
            (entry, state)
        }
        // A codex thread needs no registry row to take its mail.
        Err(_) if to_codex => {
            let entry = serde_json::json!({"harness": "codex", "harness_session_id": to});
            let state = mail_inject_codex(&to, turn.as_str(), Some(&mut reasons), None);
            (entry, state)
        }
        Err((message, _)) => return Err(message),
    };
    // The ladder can stop with a bare reason while its rungs said more.
    let state = match state {
        DeliveryState::Failed { reason }
            if !reasons.is_empty() && !reasons.iter().any(|said| reason.contains(said)) =>
        {
            DeliveryState::failed(format!("{reason}; {}", reasons.join("; ")))
        }
        other => other,
    };
    crate::mail_receipt::record(id, &state, &from, &to);
    if state.reached() {
        let mut hosted = row.clone();
        if let Some(obj) = hosted.as_object_mut() {
            obj.insert("delivery".to_string(), Value::from("hosted"));
        }
        if let Err(e) = super::lanes::record_hosted_delivery(
            &hosted,
            entry.get("harness").and_then(Value::as_str),
            entry.get("harness_session_id").and_then(Value::as_str),
        ) {
            eprintln!("retry: delivered, but the hosted row failed: {e}");
        }
    }
    Ok(state)
}

/// The door: one JSON line, the state the retry reached plus the next step
/// a still-failed message offers. Exit 0 when the bytes reached the
/// recipient, 1 when they did not, 2 when the retry could not run.
pub(crate) fn run(args: &[String]) -> i32 {
    let Some(id) = args.first().filter(|a| !a.starts_with('-')) else {
        eprintln!("usage: fno-agent mail-threads retry <msg-id>");
        return 2;
    };
    match retry_message(id) {
        Ok(state) => {
            let mut out = state.to_json();
            if !state.reached() {
                out["next"] = Value::from(
                    "the retry failed too: press y to copy the message and paste it into the recipient's session",
                );
            }
            println!("{out}");
            if state.reached() {
                0
            } else {
                1
            }
        }
        Err(reason) => {
            println!(
                "{}",
                serde_json::json!({"state": "refused", "reason": reason})
            );
            2
        }
    }
}
