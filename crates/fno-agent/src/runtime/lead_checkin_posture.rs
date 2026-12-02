//! The lead-posture reading: the permission mode and sandbox the lead was
//! teamed with, the posture its reports now observe, and whether the two
//! disagree. The codex Kestrel's sandbox flipped mid-lead and nothing
//! showed it (lead comparison 2026-10-03), so the check-in now prints both
//! on every beat and names a drift as what it is: a change only the user
//! may make. The teamed record itself is stamped at spawn (`RegistryEntry`
//! v19/v35 posture columns); this reading never writes one.

use serde_json::{json, Value};

use crate::lead_checkin::Reading;

pub(super) fn reading() -> Result<Value, String> {
    let (session_id, _) = crate::claims::resolve_identity();
    let session_id = session_id
        .ok_or_else(|| "no session id resolved from the ambient environment".to_string())?;
    let registry =
        crate::state::load_registry(&crate::paths::AgentsHome::from_env().registry_json())
            .map_err(|e| format!("registry unreadable: {e}"))?;
    let mine: Vec<&crate::state::RegistryEntry> = registry
        .entries
        .iter()
        .filter(|row| row.harness_session_id.as_deref() == Some(session_id.as_str()))
        .collect();
    if mine.is_empty() {
        return Err(format!("no registry row for session {session_id}"));
    }
    let teamed: Vec<&&crate::state::RegistryEntry> =
        mine.iter().filter(|row| row.role_level.is_some()).collect();
    match teamed.len() {
        0 => Err("this session's registry row holds no team".into()),
        1 => fold(teamed[0]),
        _ => Err("multiple teamed rows carry this session id".into()),
    }
}

/// The server's camel policy-type spelling (`/result/sandbox/type`) in the
/// CLI snake spelling the observed reports carry. `None` on anything else,
/// so an unreadable resolved name falls back to the recorded request.
fn policy_type_sandbox(raw: &str) -> Option<&'static str> {
    match raw {
        "readOnly" => Some("read-only"),
        "workspaceWrite" => Some("workspace-write"),
        "dangerFullAccess" => Some("danger-full-access"),
        _ => None,
    }
}

/// The drift baseline: the sandbox the lead actually ran under, the
/// server-resolved name when the row carries one, else the spawn's recorded
/// request. Comparing the observation against a `danger-full-access`
/// REQUEST that resolved as `workspaceWrite` would report a drift that
/// never happened.
fn baseline_sandbox(row: &crate::state::RegistryEntry) -> Option<String> {
    row.resolved_sandbox
        .as_deref()
        .and_then(policy_type_sandbox)
        .map(str::to_string)
        .or_else(|| row.sandbox_posture.clone())
}

/// The posture facts off one teamed row, pure so tests can drive it.
/// `drifted` is provable only when BOTH the baseline and an observed
/// sandbox exist and differ: a missing baseline or a missing observation
/// reads unproven, never drifted.
fn fold(row: &crate::state::RegistryEntry) -> Result<Value, String> {
    let observed = row
        .inside_leg
        .as_ref()
        .and_then(|report| report.posture.as_ref());
    let observed_sandbox = observed.map(|p| p.sandbox.as_str());
    let baseline = baseline_sandbox(row);
    let drifted = matches! {
        (baseline.as_deref(), observed_sandbox),
        (Some(teamed), Some(seen)) if teamed != seen
    };
    Ok(json!({
        "mode": row.requested_permission_mode,
        "sandbox": row.sandbox_posture,
        "resolved_sandbox": row.resolved_sandbox,
        "baseline_sandbox": baseline,
        "observed": observed.map(|p| format!("{}:{}", p.sandbox, p.approval)),
        "observed_sandbox": observed_sandbox,
        "drifted": drifted,
    }))
}

pub(super) fn lines(readings: &[Reading]) -> Vec<String> {
    let reading = readings.iter().find(|r| r.name == "posture");
    let Some(reading) = reading else {
        return Vec::new();
    };
    if !reading.ok {
        return vec![format!("READER FAILED posture: {}", reading.error)];
    }
    let v = &reading.value;
    let part = |key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("-")
    };
    if v.get("drifted").and_then(Value::as_bool) == Some(true) {
        return vec![format!(
            "POSTURE DRIFT: teamed sandbox {}, observed {} - a lead's posture \
             is fixed for its lead, and only the user can re-pin or restore it",
            part("baseline_sandbox"),
            part("observed_sandbox"),
        )];
    }
    vec![format!(
        "posture: mode {}, sandbox {}, observed {}",
        part("mode"),
        part("sandbox"),
        part("observed"),
    )]
}

#[cfg(test)]
#[path = "lead_checkin_posture_tests.rs"]
mod tests;
