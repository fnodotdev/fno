//! The `evals` reading: the latest bank verdict as one check-in line, read
//! from the same native fold triage health prints. The verdict used to live
//! only in `fno doctor evals trend`, so a user who never ran that command
//! never learned the bank existed; the lead beat now names it.

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::lead_checkin::Reading;

/// The regression-bank row count off the evals payload. Deserialized typed so
/// `lines()` adds no `.get("...")` read: the value-reads ratchet (R1) counts
/// those, and a typed field is the sanctioned read past the boundary.
#[derive(serde::Deserialize, Default)]
struct RegressionRows {
    #[serde(default)]
    regression_rows: Option<i64>,
}

pub(crate) fn reading(events_paths: &[PathBuf]) -> Result<Value, String> {
    let Some(mut payload) = crate::backlog::triage_health::evals_summary() else {
        return Ok(unmeasured_json("no bank rows in the eval history"));
    };
    let behind = payload.get("stale").and_then(Value::as_bool) == Some(true)
        || payload.get("never_ran").and_then(Value::as_bool) == Some(true);
    if behind {
        payload["scheduled"] = json!(scheduled_outcome(events_paths));
    }
    Ok(payload)
}

/// How far back the scheduled leg's newest row is read. The daemon schedule
/// runs every minute, so a quiet window this long means the leg is down.
const SCHEDULED_LOOKBACK_MS: i64 = 86_400_000;

/// Why a behind bank did not run, from the newest scheduled-leg row: the
/// daemon evals arm row (a skip token, or a launch) or the run's
/// `evals_stale` row (the failure the launch ended in).
fn scheduled_outcome(events_paths: &[PathBuf]) -> String {
    let since = chrono::Utc::now().timestamp_millis() - SCHEDULED_LOOKBACK_MS;
    let query = crate::event_store::EventQuery {
        types: vec!["control_plane_tick".into(), "evals_stale".into()],
        since_ms: Some(since),
        ..Default::default()
    };
    let mut newest: Option<(i64, String)> = None;
    for path in events_paths {
        for row in crate::event_store::query_events(path, &query).unwrap_or_default() {
            let Ok(line) = serde_json::from_str::<Value>(&row.line) else {
                continue;
            };
            let data = &line["data"];
            let text = |a: &str, b: &str| {
                let detail: String = data[b].as_str().unwrap_or("").chars().take(120).collect();
                format!("{}: {detail}", data[a].as_str().unwrap_or("?"))
            };
            let outcome = if row.r#type == "evals_stale" {
                text("reason", "detail")
            } else if data["arm"] != "evals" {
                continue;
            } else if data["skip_reason"].is_string() {
                text("skip_reason", "detail")
            } else {
                format!("launched: {}", data["detail"].as_str().unwrap_or(""))
            };
            if newest.as_ref().map_or(true, |(ts, _)| row.ts_ms >= *ts) {
                newest = Some((row.ts_ms, outcome));
            }
        }
    }
    newest.map_or_else(
        || "no scheduled-leg row in 24h; is the daemon evals schedule running?".to_string(),
        |(_, outcome)| outcome,
    )
}

fn unmeasured_json(reason: &str) -> Value {
    json!({ "unmeasured": reason })
}

/// Exactly one line: the verdict a lead can act on. A stale window, an
/// alarm and a regressed set each earn a token; a silent `ok` is what the
/// bank already died of.
pub(crate) fn lines(readings: &[Reading]) -> Vec<String> {
    let Some(reading) = readings.iter().find(|r| r.name == "evals") else {
        return Vec::new();
    };
    if !reading.ok {
        return vec![format!("READER FAILED evals: {}", reading.error)];
    }
    if let Some(reason) = reading.value.get("unmeasured").and_then(Value::as_str) {
        return vec![format!("evals: unmeasured ({reason})")];
    }
    let scheduled = reading
        .value
        .get("scheduled")
        .and_then(Value::as_str)
        .map(|s| format!(" (scheduled run: {s})"))
        .unwrap_or_default();
    if reading.value.get("never_ran").and_then(Value::as_bool) == Some(true) {
        return vec![format!("evals: regression bank never ran{scheduled}")];
    }
    // Typed read of the bank's row count (R1): no new `.get("...")` here.
    let regression_rows: Option<i64> =
        serde_json::from_value::<RegressionRows>(reading.value.clone())
            .ok()
            .and_then(|v| v.regression_rows);
    let mut line = String::from("evals:");
    if let Some(rate) = reading
        .value
        .get("regression_pass_rate")
        .and_then(Value::as_f64)
    {
        let rows = match regression_rows {
            Some(n) if n > 0 => format!(" ({n} rows)"),
            _ => String::new(),
        };
        line.push_str(&format!(" regression pass {:.0}%{rows},", rate * 100.0));
    }
    line.push_str(&format!(
        " flakes {},",
        reading
            .value
            .get("flake_count")
            .and_then(Value::as_i64)
            .unwrap_or(0)
    ));
    // "last run" measures the weekly regression bank only; gate-main runs on
    // its own daily cadence (a separate segment below). Name the series so a
    // stale bank does not read as "all evals idle".
    match reading.value.get("age_days").and_then(Value::as_f64) {
        Some(age) => line.push_str(&format!(
            " regression bank last run {age:.0}d ago (weekly),"
        )),
        // Rows exist but carry no readable timestamp: that is unmeasured,
        // never a clean "never" - the bank may be stale past every window
        // and the line must not hide it.
        None => line.push_str(" regression bank last run unmeasured,"),
    }
    if let Some(gate) = reading.value.get("gate_main").filter(|g| g.is_object()) {
        let lanes = gate["lanes"].as_i64().unwrap_or(0);
        line.push_str(&format!(
            " gate-main {} rows {:.0}% pass {lanes} lane{} {:.0}d ago,",
            gate["rows"].as_i64().unwrap_or(0),
            gate["pass_rate"].as_f64().unwrap_or(0.0) * 100.0,
            if lanes == 1 { "" } else { "s" },
            gate["age_days"].as_f64().unwrap_or(0.0),
        ));
    }
    if let Some(window) = reading.value.get("window_days").and_then(Value::as_i64) {
        line.push_str(&format!(" window {window}d,"));
    }
    if reading.value.get("stale").and_then(Value::as_bool) == Some(true) {
        line.push_str(" STALE");
        line.push_str(&scheduled);
    }
    if let Some(alarm) = reading
        .value
        .get("regression_alarm")
        .and_then(Value::as_array)
    {
        if !alarm.is_empty() {
            line.push_str(&format!(" ALARM {}", alarm.len()));
        }
    }
    if let Some(regressed) = reading.value.get("regressed").and_then(Value::as_array) {
        if !regressed.is_empty() {
            line.push_str(&format!(" REGRESSED {}", regressed.len()));
        }
    }
    // The trailing comma the segments above accumulated never reaches the
    // lead: trim it once, after every optional token had its chance.
    while line.ends_with(',') || line.ends_with(' ') {
        line.pop();
    }
    vec![line]
}

#[cfg(test)]
#[path = "lead_checkin_evals_tests.rs"]
mod tests;
