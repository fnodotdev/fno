//! `fno inbox decisions restore <decision-id>`: re-record a retracted law under a
//! fresh id that supersedes it, so every reader sees a live successor. The
//! row passed the validator and evidence gate once; the copy runs neither.

use serde_json::{json, Value};

use crate::decision_index;
use crate::law_match::{
    all_decision_rows, append_decision, autonomy_ask_gate, chat_may_retire, door_refuse,
    is_decision_id, is_retraction_row, now_iso, project_events_journal, queue_ruling,
    resolve_caller, row_id, row_subject, scope_filtered_rows, wide_scope_refusal, Caller,
};

const RESTORE_USAGE: &str =
    "usage: fno inbox decisions restore <decision-id> [--quote <the user's words>]";

/// A restore names its row by the hash or by the display number (`D3478`);
/// anything else is a typo'd subject and refuses at the gate.
fn takes_decision_token(s: &str) -> bool {
    is_decision_id(s) || crate::numbers::reads_as_number(s)
}

/// What a re-recorded law carries from the old row: every field that says
/// what the law is. Authority, authors, the quote, ids and signatures belong
/// to the new recording and never carry. Restore and renew share this list.
const COPIED: &[&str] = &[
    "decision",
    "subject",
    "subject_kind",
    "scope",
    "audience",
    "why",
    "job",
    "options",
    "rationale",
    "reads",
    "expiry_ref",
    "guard",
    "filters",
    "at_skill",
    "at_command",
    "at_door",
    "delivery",
    "paths",
    "strength",
    "when",
    "until",
    "graduation",
    "graduation_ref",
];

/// Copy the law onto the new row's `data`. The reach is the effective one:
/// a rescope rewrote the old row's stamp, and a row without one reads as the
/// fallback, which the copy then states.
pub(crate) fn copy_law(old: &Value, data: &mut Value) {
    let Some(map) = data.as_object_mut() else {
        return;
    };
    for key in COPIED {
        if let Some(value) = old.get(*key).filter(|v| !v.is_null()) {
            map.insert((*key).to_string(), value.clone());
        }
    }
    map.insert("reach".into(), json!(decision_index::row_scope(old)));
}

/// The record door's user gate on a copy: a wide law signs like a new one.
/// The stored audience is checked for rows that kept their reach there. A
/// fleet subject at `global` needs no certificate, as at the record door.
pub(crate) fn copy_refusal(data: &Value) -> Option<String> {
    let audience = crate::backlog::audience::stored_audience(data)
        .and_then(Value::as_str)
        .and_then(wide_scope_refusal);
    audience.or_else(|| {
        let reach = decision_index::row_scope(data);
        if reach == "global" && decision_index::is_fleet_subject(row_subject(data)) {
            None
        } else {
            wide_scope_refusal(reach)
        }
    })
}

/// The copy's envelope. A minted id signs now; a queued row signs at the
/// drain. One ts for the signature and the envelope.
pub(crate) fn copy_envelope(mut data: Value, minted: Option<&str>) -> Value {
    let ts = now_iso();
    if let (Some(map), Some(id)) = (data.as_object_mut(), minted) {
        map.insert("decision_id".into(), json!(id));
        crate::identity::sign_law_row(map, "operator_decision", &ts);
    }
    json!({"ts": ts, "type": "operator_decision", "source": "target", "data": data})
}

pub fn run_restore(argv: &[String]) -> i32 {
    let (token, quote) = match argv {
        [one] if takes_decision_token(one.trim()) => (one.trim().to_string(), None),
        [one, flag, quote] if flag == "--quote" && takes_decision_token(one.trim()) => {
            (one.trim().to_string(), Some(quote.as_str()))
        }
        _ => {
            eprintln!(
                "fno inbox decisions restore: restore takes one decision id\n{RESTORE_USAGE}"
            );
            return 2;
        }
    };
    // Dual read: the display number names its hash through the table; a
    // hash passes through lowercased. A number nothing holds refuses
    // before any read, naming the hash form to type instead.
    let resolved = crate::numbers::resolve('d', &token);
    let token = match resolved {
        Some(id) => id,
        None => {
            eprintln!(
                "fno inbox decisions restore: {}\n{RESTORE_USAGE}",
                crate::numbers::unresolved(&token)
            );
            return 2;
        }
    };
    let caller = match resolve_caller() {
        Ok(c) => c,
        Err(message) => return door_refuse(&message),
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    if let Err(message) = autonomy_ask_gate(&caller, quote, &cwd) {
        return door_refuse(&message);
    }
    let (rows, damaged) = match all_decision_rows() {
        Ok(pair) => pair,
        Err(reason) => {
            return door_refuse(&format!(
                "the decision index could not be read ({reason}); nothing restored"
            ))
        }
    };
    if damaged > 0 {
        eprintln!(
            "fno inbox decisions restore: {damaged} index row(s) could not be parsed; \
             the answer may be incomplete."
        );
    }
    let rows = scope_filtered_rows(rows);
    let data = match restored_data(&token, &rows, &caller) {
        Ok(d) => d,
        Err(message) => return door_refuse(&message),
    };
    if let Some(refusal) = copy_refusal(&data) {
        return door_refuse(&refusal);
    }
    let minted = match crate::numbers::mint::mint_key() {
        Ok(key) => key,
        Err(error) => return door_refuse(&error.to_string()),
    };
    let ended = has_ended(&data);
    let envelope = copy_envelope(data, minted.as_deref());
    let Some(new_id) = minted else {
        let after = crate::numbers::mint::After::Nothing;
        return queue_ruling(envelope, project_events_journal(), true, after);
    };
    if let Err(code) = append_decision(&envelope, &new_id) {
        return code;
    }
    println!("{new_id}");
    eprintln!("fno inbox decisions restore: restored {token} as {new_id}");
    if ended {
        eprintln!(
            "fno inbox decisions restore: its end date has passed, so it binds nothing. \
             Run `fno inbox decisions renew {new_id} --until <date>`."
        );
    }
    0
}

/// Whether the law's own end already passed: `until` names its last day.
fn has_ended(data: &Value) -> bool {
    let today = chrono::Utc::now().date_naive().to_string();
    let until = data.pointer("/until").and_then(Value::as_str);
    until.is_some_and(|day| day < today.as_str())
        || decision_index::date_guard_fired(data, &now_iso())
}

/// The new row's data, pure over the rows so every refusal is testable
/// without env surgery. `Err` carries the refusal text.
pub(crate) fn restored_data(token: &str, rows: &[Value], caller: &Caller) -> Result<Value, String> {
    let want = token.to_lowercase();
    let old = rows
        .iter()
        .filter(|r| !is_retraction_row(r))
        .find(|r| row_id(r).to_lowercase() == want)
        .ok_or_else(|| format!("decision {token} is not recoverable from the decision index"))?;
    let retired = decision_index::retirement_map(rows);
    match retired.get(&want) {
        Some((_, "retracted")) => {}
        Some((_, "superseded")) => {
            let successor = newest(rows, |r| {
                field(r, "supersedes").eq_ignore_ascii_case(token) && !is_retraction_row(r)
            });
            let successor_id = successor.map(row_id).unwrap_or("");
            return Err(match successor {
                Some(s) if s.get("restores").is_some() => {
                    format!("{token} was already restored as {successor_id}")
                }
                _ => format!("{token} is superseded by {successor_id}; nothing to restore"),
            });
        }
        _ => return Err(format!("{token} is live; nothing to restore")),
    }
    if !decision_index::is_law(old) {
        return Err(format!(
            "{token} is not a standing decision; restore re-records standing decisions only"
        ));
    }
    if caller.authority != "operator"
        && (caller.authority != "chat_attested" || !chat_may_retire(old))
    {
        return Err(format!(
            "restoring {token} needs superuser authority (got {}; it was recorded as {}); \
             only the user restores it, so ask them with `fno inbox outstanding ask`",
            caller.authority,
            field(old, "authority_source"),
        ));
    }
    // A second live law under one subject breaks the auto-supersede rule,
    // so a subject that gained a new law since the retraction refuses.
    if let Some(rival) = rows.iter().find(|r| {
        !is_retraction_row(r)
            && decision_index::is_law(r)
            && !retired.contains_key(&row_id(r).to_lowercase())
            && row_subject(r)
                .trim()
                .eq_ignore_ascii_case(row_subject(old).trim())
            && audience_of(r) == audience_of(old)
    }) {
        return Err(format!(
            "{} is live under the subject {:?}; retract or supersede it instead of \
             restoring {token}",
            row_id(rival),
            row_subject(old).trim()
        ));
    }
    let retraction = newest(rows, |r| {
        is_retraction_row(r) && field(r, "target_decision_id").eq_ignore_ascii_case(token)
    });
    let mut data = json!({
        "authority_source": caller.authority,
        "decided_by": caller.decided_by,
        "supersedes": row_id(old),
        "restores": retraction.map(|r| field(r, "retraction_id")).unwrap_or(""),
    });
    copy_law(old, &mut data);
    if let Some(a) = &caller.attested_by {
        data["attested_by"] = json!(a);
    }
    if let Some(r) = &caller.relayed_by {
        data["relayed_by"] = json!(r);
    }
    if let Some(map) = data.as_object_mut() {
        crate::identity::stamp_person(map);
    }
    Ok(data)
}

fn field<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Stored rows predate the audience rename; both spellings read as the same
/// field.
fn audience_of(row: &Value) -> &str {
    let a = field(row, "audience");
    if a.is_empty() {
        field(row, "scope")
    } else {
        a
    }
}

fn newest<'a>(rows: &'a [Value], keep: impl Fn(&Value) -> bool) -> Option<&'a Value> {
    rows.iter()
        .filter(|r| keep(r))
        .max_by(|a, b| field(a, "ts").cmp(field(b, "ts")))
}

#[cfg(test)]
#[path = "law_restore_tests.rs"]
mod tests;
