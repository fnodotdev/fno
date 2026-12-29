//! The check-in's pick: the one action the beat offers the lead to start,
//! and the journal keys that say whether the next beat found it taken.
//! The beat never decides; it names a command. A beat that offered a pick
//! and finds it still offered, with no `--pick` answer, reads `reactive`.
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// The journal key that carries the rendered pick line.
const PICK_LINE: &str = "pick_line";

/// The journal key that carries the starts a `--pick` answer already settled.
const PICK_ANSWERED: &str = "pick_answered";

/// How long an answer keeps a start off the pick. A decline that never ended
/// hid startable nodes for good.
const ANSWER_HOLD_S: i64 = 24 * 60 * 60;

/// The beat keys that carry the spawn gate's verdict and its refused axis.
const GATE: &str = "capacity_gate";
const GATE_AXIS: &str = "capacity_gate_axis";

/// One `--pick` answer. It settles the start command, not the node: a node
/// that moves from a blueprint to a build is a new offer. A row of the older
/// shape, a bare node id with no time, does not parse and so reads expired.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Answer {
    node: String,
    pub(crate) command: String,
    ts: i64,
}

/// The pick the previous beat offered: its node and command.
fn last_pick(previous: Option<&Value>) -> Option<(String, String)> {
    let p = previous?;
    let node = p["pick_node"].as_str()?;
    let command = p["pick_offered"].as_str()?;
    Some((node.to_string(), command.to_string()))
}

/// The answers that still hold at `now` (epoch seconds): the previous beat's,
/// plus this beat's `--pick` against the last offer. An answer ends after a
/// day. It also ends once `taken` says a worker has the node, so a worker that
/// dies returns its node to the offers.
pub(crate) fn settled(
    previous: Option<&Value>,
    pick: Option<&str>,
    now: i64,
    taken: impl Fn(&str) -> bool,
) -> Vec<Answer> {
    let mut answers: Vec<Answer> = previous
        .and_then(|p| p[PICK_ANSWERED].as_array())
        .into_iter()
        .flatten()
        .filter_map(|a| Answer::deserialize(a).ok())
        .collect();
    if pick.is_some_and(|t| !t.trim().is_empty()) {
        if let Some((node, command)) = last_pick(previous) {
            answers.retain(|a| a.command != command);
            answers.push(Answer {
                node,
                command,
                ts: now,
            });
        }
    }
    answers.retain(|a| now - a.ts < ANSWER_HOLD_S && !taken(&a.node));
    answers
}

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

/// Every node id the beat still names as startable, in offer order, with the
/// command that starts it: a blueprint start, then target-ready, then
/// plan-ready, then a batch's contain command. An idle child offers nothing:
/// its owner is usually the lead's own epic. The outside offers come last.
/// They print only when the scope is drained, and then the first one is the
/// pick: a lead with nothing due takes the next work nobody leads closely.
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
            crate::lead_checkin_blueprint::seat_command(&s.scope),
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
    out.extend(crate::lead_checkin_blueprint::offer_starts(bp));
    out
}

/// Why a beat offers no pick: the gate refused, every start was answered, or
/// the reading's own reason for an empty list.
fn none_why(bp: &Value, refused_axis: Option<String>, offered: &[(String, String)]) -> String {
    if let Some(axis) = refused_axis {
        return format!("at capacity: {axis}");
    }
    if !offered.is_empty() {
        let ids: Vec<&str> = offered.iter().map(|(id, _)| id.as_str()).collect();
        return format!("answered in the last day: {}", ids.join(", "));
    }
    bp["skips"]
        .as_array()
        .and_then(|skips| skips.first())
        .and_then(|skip| skip["reason"].as_str())
        .unwrap_or("nothing startable in scope")
        .to_string()
}

/// Add the pick keys to the beat's data: `pick_offered` (the command or
/// null), `pick_node`, `pick` (the lead's `--pick` text or null), `pick_line`
/// (the rendered line), and `reactive` (only when the previous beat offered
/// a pick: true when it is still offered and no `--pick` answered it).
/// `answers` comes from [`settled`]. A beat whose spawn gate refused offers
/// nothing and names the axis. With no blueprint reading the beat measured
/// nothing, so no key claims it.
pub(crate) fn annotate(
    data: &mut Map<String, Value>,
    bp: Option<&Value>,
    previous: Option<&Value>,
    pick: Option<&str>,
    blueprint_error: Option<&str>,
    answers: &[Answer],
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
    let last = last_pick(previous);
    let refused_axis = (data.get(GATE).and_then(Value::as_str) == Some("refused")).then(|| {
        data.get(GATE_AXIS)
            .and_then(Value::as_str)
            .unwrap_or("the spawn gate refuses")
            .to_string()
    });
    let offered = offers(bp);
    let now: Vec<&(String, String)> = offered
        .iter()
        .filter(|(_, command)| {
            refused_axis.is_none() && !answers.iter().any(|a| a.command == *command)
        })
        .collect();
    let reactive = last
        .as_ref()
        .map(|(_, command)| answer.is_none() && now.iter().any(|(_, c)| c == command));
    let first = now.first();
    let mut line = match first {
        Some((_, command)) => {
            format!("pick: {command} (answer with --pick \"<what you started>\")")
        }
        None => format!(
            "pick: none offered ({})",
            none_why(bp, refused_axis, &offered)
        ),
    };
    if let (Some(true), Some((_, command))) = (reactive, last.as_ref()) {
        line = format!("pick: the last offer ({command}) went untaken. {line}");
    }
    data.insert("pick_offered".into(), json!(first.map(|(_, c)| c)));
    data.insert("pick_node".into(), json!(first.map(|(n, _)| n)));
    data.insert("pick".into(), json!(answer));
    data.insert(PICK_ANSWERED.into(), json!(answers));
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

pub(crate) fn premise_warning(row: &Value, now: i64) -> Option<String> {
    #[derive(Deserialize)]
    struct Evidence {
        created_at: Option<String>,
        pr_number: Option<Value>,
        pr_url: Option<String>,
        #[serde(default)]
        additional_prs: Vec<Value>,
    }
    let evidence = Evidence::deserialize(row).ok()?;
    if evidence.pr_number.is_some()
        || evidence.pr_url.is_some_and(|url| !url.is_empty())
        || !evidence.additional_prs.is_empty()
    {
        return None;
    }
    let created = chrono::DateTime::parse_from_rfc3339(evidence.created_at.as_deref()?).ok()?;
    let days = (now - created.timestamp()) / 86_400;
    (days > 14).then(|| format!("filed {days}d ago; verify the premise before spawn"))
}

pub(crate) fn titled_lines(
    data: &Map<String, Value>,
    graph: Result<&[Value], &str>,
) -> Vec<String> {
    let mut out = lines(data);
    let Some(node) =
        crate::announce::row_str(&Value::Object(data.clone()), "pick_node").map(str::to_owned)
    else {
        return out;
    };
    let rows = match graph {
        Ok(rows) => rows,
        Err(error) => {
            out.push(format!("READER FAILED pick titles: {error}"));
            return out;
        }
    };
    if let Some(warning) = rows
        .iter()
        .find(|row| crate::announce::row_str(row, "id") == Some(node.as_str()))
        .and_then(|row| premise_warning(row, chrono::Utc::now().timestamp()))
    {
        if let Some(line) = out.first_mut() {
            line.push_str(&format!(" ({warning})"));
        }
    }
    let title = rows
        .iter()
        .find(|row| crate::announce::row_str(row, "id") == Some(node.as_str()))
        .and_then(|row| crate::announce::row_str(row, "title"))
        .filter(|title| !title.is_empty())
        .unwrap_or("-");
    out.push("| node | title |".to_string());
    out.push("|---|---|".to_string());
    out.push(format!(
        "| {} | {} |",
        node.replace('|', "\\|"),
        title.replace('|', "\\|")
    ));
    out
}

#[cfg(test)]
#[path = "lead_checkin_pick_tests.rs"]
mod tests;
