//! `fno agent fleet truth --explain`: the same state, plus each reading it came from.

use super::{evidence, humanize_age, nonempty, py_str};
use serde_json::Value;

/// What the registry, claim store and graph add to the transcript reading.
#[derive(Default)]
pub(super) struct Facts {
    /// `(claim key, claim state)` for every claim this session holds.
    pub claims: Vec<(String, String)>,
    /// The PR number recorded on the node a held claim names.
    pub pr: Option<String>,
    /// `(unread, held)` from the registry row; `None` when no row matched.
    pub mail: Option<(u32, u32)>,
}

/// Read the facts for one resolved payload, from the ambient stores.
pub(super) fn gather(payload: &Value) -> Facts {
    let sid = nonempty(&payload["session_id"]);
    let handle = payload["handle"].as_str().unwrap_or("");
    let row = crate::state::load_registry(&crate::paths::AgentsHome::from_env().registry_json())
        .ok()
        .and_then(|r| {
            let by_session = |e: &&crate::state::RegistryEntry| {
                sid.as_deref().is_some_and(|s| {
                    e.session_id.as_deref() == Some(s) || e.harness_session_id.as_deref() == Some(s)
                })
            };
            let by_name =
                |e: &&crate::state::RegistryEntry| e.name == handle || e.short_id == handle;
            let pick = r
                .entries
                .iter()
                .find(by_session)
                .or_else(|| r.entries.iter().find(by_name))
                .cloned();
            pick
        });
    let mut facts = Facts {
        mail: row
            .as_ref()
            .map(|r| (r.mail_unread.unwrap_or(0), r.mail_held.unwrap_or(0))),
        ..Facts::default()
    };
    let ids: Vec<&str> = [
        sid.as_deref(),
        row.as_ref().and_then(|r| r.session_id.as_deref()),
        row.as_ref().and_then(|r| r.harness_session_id.as_deref()),
    ]
    .into_iter()
    .flatten()
    .collect();
    if ids.is_empty() {
        return facts;
    }
    let held = crate::claims::list(None, None, true).unwrap_or_default();
    for rec in held
        .iter()
        .filter(|c| c.session_id.as_deref().is_some_and(|s| ids.contains(&s)))
    {
        let state = crate::claims::status(&rec.key, None).0.as_str().to_string();
        facts.claims.push((rec.key.clone(), state));
    }
    let node = facts
        .claims
        .iter()
        .find_map(|(k, _)| k.strip_prefix("node:").map(str::to_string));
    if let Some(node) = node {
        let entries = crate::backlog::read_entries(&crate::backlog::settings::graph_path())
            .unwrap_or_default();
        facts.pr = entries
            .iter()
            .find(|e| e["id"].as_str() == Some(node.as_str()))
            .and_then(|e| e["pr_number"].as_u64())
            .map(|n| format!("#{n} on {node}"));
    }
    facts
}

/// The explanation: one line per reading, then the verdict that names them.
pub(super) fn lines(payload: &Value, facts: &Facts) -> Vec<String> {
    let state = payload["state"].as_str().unwrap_or("unknown");
    if state == "unknown" {
        let reason = nonempty(&payload["reason"]).unwrap_or_else(|| "unresolved".to_string());
        return vec![format!(
            "why: unknown, the handle did not resolve ({reason})"
        )];
    }
    let stamp = payload.get("last_event_at").and_then(Value::as_str);
    let age = humanize_age(crate::truth_probe::real_age_from_now(stamp).map(|a| a as i64));
    let by = nonempty(&payload["last_activity_basis"]).unwrap_or_else(|| "no basis".to_string());
    let tag = nonempty(&payload["reason"])
        .map(|r| format!(", reason {r}"))
        .unwrap_or_default();
    let mut out = vec![
        format!("transcript: last activity {} ago by {by}{tag}", age.trim()),
        format!(
            "process: {} via {}",
            py_str(Some(&payload["reachability"])),
            py_str(Some(&payload["basis"]))
        ),
    ];
    out.push(if facts.claims.is_empty() {
        "claim: none held".to_string()
    } else {
        let held: Vec<String> = facts
            .claims
            .iter()
            .map(|(k, s)| format!("{k} ({s})"))
            .collect();
        format!("claim: {}", held.join(", "))
    });
    out.push(format!(
        "pr: {}",
        facts.pr.as_deref().unwrap_or("none recorded")
    ));
    out.push(match facts.mail {
        Some((unread, held)) => format!("mail: {unread} unread, {held} held"),
        None => "mail: no registry row".to_string(),
    });
    out.push(format!(
        "why: {state} ({}) from the transcript tail; claim, pr and mail are context, never the verdict",
        evidence(state)
    ));
    out
}
