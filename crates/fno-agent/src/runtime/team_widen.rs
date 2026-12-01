//! `team-widen`: may this session edit its own epic-set team? One
//! payload kind on the existing `spawn-overlay` command, the shape
//! `team-settle` set: graph rows in as JSON, one answer out. The
//! decision lives here, not in Python, so `cli/src/fno` stays call glue.
//!
//! The rule answers exactly one question and refuses everything else. A
//! live agent teamed over a set of epics may add an epic whose
//! `source_session_id` is the agent's own session, and may drop a held
//! epic whose graph row reads terminal (done or superseded). Every other
//! grant still needs a containing team. A row's
//! `source_session_id` is a birth record the patch door refuses to
//! rewrite, so the answer is verifiable by an external reader - the claim
//! the self-team refusal guards.

use serde_json::{json, Value};

/// Split a comma-separated team scope into trimmed, non-blank members,
/// order preserved.
fn split_scope(raw: &str) -> Vec<&str> {
    raw.split(',')
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .collect()
}

/// May this session edit its own epic-set team (an add it created, a
/// drop of a closed epic)? See the module doc for the request and answer
/// shapes.
pub fn resolve(payload: &Value) -> Result<Value, String> {
    let requested = payload
        .get("requested")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "team-widen: payload needs a non-empty requested scope".to_string())?;
    let members = payload
        .get("members")
        .and_then(Value::as_array)
        .ok_or_else(|| "team-widen: payload needs a members array".to_string())?;
    let caller = payload.get("caller").cloned().unwrap_or(Value::Null);
    let name = caller.get("name").and_then(Value::as_str).unwrap_or("");
    let held = caller
        .get("role_scope")
        .and_then(Value::as_str)
        .map(split_scope)
        .unwrap_or_default();
    let requested_members = split_scope(requested);
    let target = payload
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let grantor_held = caller
        .get("role_grantor")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let sessions: Vec<&str> = ["harness_session_id", "cc_session_id"]
        .iter()
        .filter_map(|f| caller.get(*f).and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .collect();

    let refused = |hint: Option<&str>| {
        json!({
            "widen": false,
            "added": [],
            "dropped": [],
            "hint": match hint {
                Some(h) => json!(h),
                None => Value::Null,
            },
        })
    };

    // A blank name, an empty held set, no session left, or a terminal
    // caller: today's refusal stands alone, with no hint to add.
    if name.is_empty()
        || held.is_empty()
        || sessions.is_empty()
        || crate::row_verdict::finished_json(&caller)
    {
        return Ok(refused(None));
    }

    // Graph rows by id, one lookup for every rule below.
    let row_for = |id: &str| -> Option<&Value> {
        members
            .iter()
            .filter(|row| row.is_object())
            .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
    };
    let created_by = |id: &str| -> bool {
        row_for(id)
            .and_then(|row| row.get("source_session_id").and_then(Value::as_str))
            .map(|sid| !sid.trim().is_empty() && sessions.contains(&sid))
            .unwrap_or(false)
    };
    let terminal = |id: &str| -> bool {
        row_for(id)
            .map(crate::graph_store::is_terminal_entry)
            .unwrap_or(false)
    };

    // Rule: only a team over epics widens itself. This runs before the
    // created-set check below, because a member with NO row is not an epic
    // either: leave it later and an unknown id falls into the hintless
    // ordinary-grant refusal, naming nothing the caller can act on.
    for member in &requested_members {
        let is_epic = row_for(member)
            .map(|row| row.get("type").and_then(Value::as_str) == Some("epic"))
            .unwrap_or(false);
        if !is_epic {
            return Ok(refused(Some(&format!(
                "{member} is not an epic in the graph. Only a team over epics widens itself."
            ))));
        }
    }

    let added: Vec<&str> = requested_members
        .iter()
        .copied()
        .filter(|m| !held.contains(m))
        .collect();
    let dropped: Vec<&str> = held
        .iter()
        .copied()
        .filter(|m| !requested_members.contains(m))
        .collect();
    let created: Vec<&str> = added.iter().copied().filter(|m| created_by(m)).collect();

    // Rule: this answer belongs to the caller's own team. When the
    // resolved target names another row, the request is an ordinary grant
    // question the caller's containment check already answered.
    if target != name {
        return Ok(refused(None));
    }

    // Self re-scope from here on. A team is stamped by a grantor, never
    // self-declared: an edit that neither adds nor drops anything is the
    // succession shape, and succession runs through `spawn --promote`.
    if added.is_empty() && dropped.is_empty() {
        return Ok(refused(Some(&format!(
            "refusing to team {name:?}: that is this session, and a team is stamped by a \
             grantor, never self-declared. The row would record itself as its own grantor, \
             which is exactly the claim an external reader cannot verify. Ask a lead whose \
             scope contains {requested:?}, or team a different row."
        ))));
    }

    if !added.is_empty() && created.is_empty() {
        // The caller named no epic it created, so the request is an
        // ordinary grant question today's refusal already answers.
        return Ok(refused(None));
    }

    // Rule: a held epic the request drops must already be closed. A live
    // member (or one with no row to prove it closed) is territory the lead
    // still rules, so the refusal names it and prints the command that
    // would succeed: every held member not provably closed, plus the adds.
    if let Some(missing) = dropped.iter().find(|m| !terminal(m)) {
        let mut keep: Vec<&str> = held.iter().copied().filter(|m| !terminal(m)).collect();
        keep.extend(created.iter().copied());
        keep.sort_unstable();
        keep.dedup();
        let command = keep
            .iter()
            .map(|m| format!("--scope {m}"))
            .collect::<Vec<_>>()
            .join(" ");
        let lead = if created.is_empty() {
            format!(
                "the request drops '{}', which is not done: a team edit drops an epic \
                 only once it reads done or superseded",
                missing
            )
        } else {
            format!(
                "to add {} to this session's own team, name every epic it holds as well: \
                 the request drops '{}'",
                created.join(", "),
                missing
            )
        };
        return Ok(refused(Some(&format!(
            "{lead}, so the command is fno agent hq promote <own handle> {command}"
        ))));
    }

    // Rule: only an epic this session created joins its own team.
    if let Some(foreign) = added.iter().find(|m| !created.contains(m)) {
        return Ok(refused(Some(&format!(
            "{foreign} was not created by this session. Only an epic this session created \
             joins its own team. A team that contains both grants the rest: ask \
             that lead."
        ))));
    }

    // The grantor survives the self edit: echo the recorded one so the
    // Python stamp keeps the upstream grant instead of self-declaring.
    let grantor = if grantor_held.is_empty() {
        name
    } else {
        grantor_held
    };
    Ok(json!({
        "widen": true,
        "added": added,
        "dropped": dropped,
        "grantor": grantor,
        "hint": Value::Null,
    }))
}

#[cfg(test)]
#[path = "team_widen_tests.rs"]
mod tests;
