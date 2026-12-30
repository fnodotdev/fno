//! `fno inbox decisions renew <subject-or-id> --until <date>`: move a live law's
//! end date by re-recording it under a fresh id that supersedes it. Like
//! restore, the copy passed the validator and evidence gate once and runs
//! neither. It copies, gates and signs through restore's own functions.

use serde_json::{json, Value};

use crate::decision_index;
use crate::law_match::{
    all_decision_rows, append_decision, autonomy_ask_gate, chat_may_retire, door_refuse,
    is_decision_id, is_retraction_row, project_events_journal, queue_ruling, resolve_caller,
    row_id, row_subject, scope_filtered_rows, Caller,
};
use crate::law_restore::{copy_envelope, copy_law, copy_refusal};

const RENEW_USAGE: &str =
    "usage: fno inbox decisions renew <subject-or-id> --until YYYY-MM-DD [--quote <the user's words>]";

/// `--until YYYY-MM-DD`: the last day the law binds.
pub fn parse_until(spec: &str) -> Result<String, String> {
    chrono::NaiveDate::parse_from_str(spec.trim(), "%Y-%m-%d")
        .map(|d| d.to_string())
        .map_err(|_| format!("--until wants YYYY-MM-DD, got {spec:?}"))
}

pub fn run_renew(argv: &[String]) -> i32 {
    let mut token = None;
    let mut until = None;
    let mut quote = None;
    let mut it = argv.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--until" => until = it.next().cloned(),
            "--quote" => quote = it.next().cloned(),
            a if a.starts_with('-') => {
                eprintln!("fno inbox decisions renew: no such option: {a}\n{RENEW_USAGE}");
                return 2;
            }
            a if token.is_none() => token = Some(a.trim().to_string()),
            _ => {
                eprintln!("fno inbox decisions renew: too many arguments\n{RENEW_USAGE}");
                return 2;
            }
        }
    }
    let (Some(token), Some(until)) = (token, until) else {
        eprintln!(
            "fno inbox decisions renew: a decision id and --until are required\n{RENEW_USAGE}"
        );
        return 2;
    };
    let until = match parse_until(&until) {
        Ok(d) => d,
        Err(message) => {
            eprintln!("fno inbox decisions renew: {message}\n{RENEW_USAGE}");
            return 2;
        }
    };
    // Dual read: the display number names its hash through the table; a
    // hash lowercases; a subject passes through as typed. A number nothing
    // holds refuses before any read.
    let resolved = crate::numbers::resolve('d', token.trim());
    let token = match resolved {
        Some(id) => id,
        None => {
            eprintln!(
                "fno inbox decisions renew: {}\n{RENEW_USAGE}",
                crate::numbers::unresolved(token.trim())
            );
            return 2;
        }
    };
    let caller = match resolve_caller() {
        Ok(c) => c,
        Err(message) => return door_refuse(&message),
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    if let Err(message) = autonomy_ask_gate(&caller, quote.as_deref(), &cwd) {
        return door_refuse(&message);
    }
    let (rows, _damaged) = match all_decision_rows() {
        Ok(pair) => pair,
        Err(reason) => {
            return door_refuse(&format!(
                "the decision index could not be read ({reason}); nothing renewed"
            ))
        }
    };
    let rows = scope_filtered_rows(rows);
    let data = match renewed_data(&token, &until, &rows, &caller) {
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
    let envelope = copy_envelope(data, minted.as_deref());
    let Some(new_id) = minted else {
        let after = crate::numbers::mint::After::Nothing;
        return queue_ruling(envelope, project_events_journal(), true, after);
    };
    if let Err(code) = append_decision(&envelope, &new_id) {
        return code;
    }
    println!("{new_id}");
    eprintln!("fno inbox decisions renew: {token} now ends {until} as {new_id}");
    0
}

/// The new row's data, pure over the rows so every refusal is testable.
pub(crate) fn renewed_data(
    token: &str,
    until: &str,
    rows: &[Value],
    caller: &Caller,
) -> Result<Value, String> {
    let retired = decision_index::retirement_map(rows);
    let live: Vec<&Value> = rows
        .iter()
        .filter(|r| {
            !is_retraction_row(r)
                && decision_index::is_law(r)
                && !retired.contains_key(&row_id(r).to_lowercase())
        })
        .collect();
    let hits: Vec<&Value> = if is_decision_id(token) {
        live.into_iter()
            .filter(|r| row_id(r).eq_ignore_ascii_case(token))
            .collect()
    } else {
        live.into_iter()
            .filter(|r| row_subject(r).trim().eq_ignore_ascii_case(token))
            .collect()
    };
    let old = match hits.as_slice() {
        [one] => *one,
        [] => {
            return Err(format!(
                "no live decision matches {token:?}; nothing to renew"
            ))
        }
        many => {
            let ids: Vec<&str> = many.iter().map(|r| row_id(r)).collect();
            return Err(format!(
                "{} live decisions match {token:?} ({}); renew one by id",
                many.len(),
                ids.join(", ")
            ));
        }
    };
    if caller.authority != "operator"
        && (caller.authority != "chat_attested" || !chat_may_retire(old))
    {
        return Err(format!(
            "renewing {} needs superuser authority (got {}; it was recorded as {}); \
             only the user renews it, so ask them with `fno inbox outstanding ask`",
            row_id(old),
            caller.authority,
            old.get("authority_source")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ));
    }
    let mut data = json!({
        "authority_source": caller.authority,
        "decided_by": caller.decided_by,
        "supersedes": row_id(old),
    });
    copy_law(old, &mut data);
    if let Some(map) = data.as_object_mut() {
        // `--until` replaces a date end; the other end conditions stay.
        for key in ["guard", "expiry_ref"] {
            let kind = map.get(key).and_then(|v| v.pointer("/kind"));
            if kind.and_then(Value::as_str) == Some("date") {
                map.remove(key);
            }
        }
        map.insert("until".into(), json!(until));
    }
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

#[cfg(test)]
#[path = "law_renew_tests.rs"]
mod tests;
