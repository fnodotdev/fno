//! The check-in's pick: the one action the beat offers the lead to start,
//! and the journal keys that say whether the next beat found it taken.
//! The beat never decides; it names a command. A beat that offered a pick
//! and finds it still offered, with no `--pick` answer, reads `reactive`.
use serde_json::{json, Map, Value};

/// The journal key that carries the rendered pick line.
const PICK_LINE: &str = "pick_line";

/// The journal key that carries the nodes a `--pick` answer already settled.
const PICK_ANSWERED: &str = "pick_answered";

/// The most answered nodes a beat remembers.
const ANSWERED_CAP: usize = 8;

fn ids(bp: &Value, key: &str) -> Vec<String> {
    bp.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Every node id the beat still names as startable in this scope, in offer
/// order, with the command that starts it: a blueprint start, then
/// target-ready, then plan-ready, then a batch's contain command. An idle
/// child offers nothing: its owner is usually the lead's own epic. An
/// adjacent `offer:` row sits outside the scope, so it prints its own line
/// and is never the pick: an untaken pick blocks the lead's stop, and the
/// lead must not take work outside its scope.
fn offers(bp: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    // Seat entries are typed on read (the blueprint's own SeatScope shape):
    // the offer rides the scope and its command is the seat line.
    let seats: Vec<crate::lead_checkin_blueprint::SeatScope> = bp["seat_leads"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| serde_json::from_value(s.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    for s in &seats {
        out.push((
            s.scope.clone(),
            format!(
                "fno agent spawn --as thread --promote {} \"/fno:lead\"",
                s.scope
            ),
        ));
    }
    for id in ids(bp, "starts") {
        out.push((
            id.clone(),
            crate::lead_checkin_blueprint::start_command("/blueprint", &id, true),
        ));
    }
    for key in ["target_ready", "plan_ready"] {
        for id in ids(bp, key) {
            out.push((
                id.clone(),
                crate::lead_checkin_blueprint::start_command("/target", &id, false),
            ));
        }
    }
    for g in bp["batch"].as_array().into_iter().flatten() {
        if let (Some(owner), Some(command)) = (g["owner"].as_str(), g["command"].as_str()) {
            out.push((owner.to_string(), command.to_string()));
        }
    }
    out
}

/// Add the pick keys to the beat's data: `pick_offered` (the command or
/// null), `pick_node`, `pick` (the lead's `--pick` text or null), `pick_line`
/// (the rendered line), and `reactive` (only when the previous beat offered
/// a pick: true when it is still offered and no `--pick` answered it). With
/// no blueprint reading the beat measured nothing, so no key claims it.
pub(crate) fn annotate(
    data: &mut Map<String, Value>,
    bp: Option<&Value>,
    previous: Option<&Value>,
    pick: Option<&str>,
    blueprint_error: Option<&str>,
) {
    let Some(bp) = bp else {
        // A failed blueprint reading measured nothing, but the pick line
        // must still print: a silent drop read as "nothing to start" and
        // the lead started no work (measured 2026-11-28). The beat never
        // decides, so the line names the failure and offers nothing. With
        // no blueprint reading at all (a drained beat) no key claims it,
        // as before.
        let Some(error) = blueprint_error else {
            return;
        };
        data.insert("pick_offered".into(), Value::Null);
        data.insert("pick_node".into(), Value::Null);
        data.insert("pick".into(), json!(pick));
        data.insert(
            PICK_LINE.into(),
            json!(format!("pick: blueprint reader failed ({error})")),
        );
        return;
    };
    let answer = pick.map(str::trim).filter(|t| !t.is_empty());
    let last = previous.and_then(|p| {
        let node = p["pick_node"].as_str()?;
        let command = p["pick_offered"].as_str()?;
        Some((node.to_string(), command.to_string()))
    });
    // A node the lead answered with `--pick` stays answered: a declined pick
    // that is still startable must not read as untaken on every later beat.
    let mut answered: Vec<String> = previous.map(|p| ids(p, PICK_ANSWERED)).unwrap_or_default();
    if let (Some(_), Some((node, _))) = (answer, last.as_ref()) {
        answered.retain(|n| n != node);
        answered.push(node.clone());
    }
    let mut now = offers(bp);
    // An answered node that left the offers was started or closed: it is
    // forgotten, so a worker that dies and returns the node re-offers it.
    answered.retain(|n| now.iter().any(|(id, _)| id == n));
    answered = answered.split_off(answered.len().saturating_sub(ANSWERED_CAP));
    now.retain(|(id, _)| !answered.contains(id));
    let reactive = last
        .as_ref()
        .map(|(node, _)| answer.is_none() && now.iter().any(|(id, _)| id == node));
    let first = now.first();
    let mut line = match first {
        Some((_, command)) => {
            format!("pick: {command} (answer with --pick \"<what you started>\")")
        }
        None => {
            let why = bp["skips"]
                .as_array()
                .and_then(|skips| skips.first())
                .and_then(|skip| skip["reason"].as_str())
                .unwrap_or("nothing startable in scope");
            format!("pick: none offered ({why})")
        }
    };
    if let (Some(true), Some((_, command))) = (reactive, last.as_ref()) {
        line = format!("pick: the last offer ({command}) went untaken. {line}");
    }
    data.insert("pick_offered".into(), json!(first.map(|(_, c)| c)));
    data.insert("pick_node".into(), json!(first.map(|(n, _)| n)));
    data.insert("pick".into(), json!(answer));
    data.insert(PICK_ANSWERED.into(), json!(answered));
    data.insert(PICK_LINE.into(), json!(line));
    if let Some(reactive) = reactive {
        data.insert("reactive".into(), json!(reactive));
    }
}

/// The beat's `pick:` line, empty when the beat measured no blueprint reading.
pub(crate) fn lines(data: &Map<String, Value>) -> Vec<String> {
    data.get(PICK_LINE)
        .and_then(Value::as_str)
        .map(|l| vec![l.to_string()])
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "lead_checkin_pick_tests.rs"]
mod tests;
