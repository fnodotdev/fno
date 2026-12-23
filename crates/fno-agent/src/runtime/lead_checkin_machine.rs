//! The lead check-in's machine reading: the newest machine_sample row,
//! folded to one line every beat prints.

use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(serde::Deserialize, Default)]
struct CpuAlarm {
    daemon_cpu_alarm: Option<String>,
}

/// The newest machine_sample row across the check-in's event journals.
/// Absent or stale-beyond-an-hour reads `unmeasured`, never an old number
/// dressed as current.
pub(crate) fn newest_reading(events_paths: &[PathBuf]) -> Result<Value, String> {
    let mut newest: Option<(String, Value)> = None;
    for path in events_paths {
        if let Some((id, data)) = crate::machine_sample::newest(path) {
            let ts = data.get("_ts").and_then(Value::as_str).unwrap_or("");
            let best = newest
                .as_ref()
                .map(|(_, d)| d.get("_ts").and_then(Value::as_str).unwrap_or(""))
                .unwrap_or("");
            if newest.is_none() || ts > best {
                newest = Some((id, data));
            }
        }
    }
    let Some((_, data)) = newest else {
        return Ok(json!({"state": "unmeasured"}));
    };
    let age = data
        .get("_ts")
        .and_then(Value::as_str)
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
        .map(|then| (chrono::Utc::now() - then.with_timezone(&chrono::Utc)).num_seconds())
        .unwrap_or(i64::MAX);
    if age > 3600 {
        return Ok(json!({"state": "unmeasured", "age_s": age}));
    }
    Ok(json!({
        "daemon_cpu_alarm": serde_json::from_value::<CpuAlarm>(data.clone()).unwrap_or_default().daemon_cpu_alarm,
        "state": "measured",
        "processes": data.get("processes"),
        "swap_used_gb": data.get("swap_used_gb"),
        "swap_total_gb": data.get("swap_total_gb"),
        "age_s": age,
    }))
}

/// The one render line for a machine reading.
pub(crate) fn beat_line(reading: &Value) -> String {
    let state = reading
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unmeasured");
    if state != "measured" {
        return "machine: unmeasured".into();
    }
    let num = |key: &str| {
        reading
            .get(key)
            .and_then(Value::as_f64)
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "unmeasured".into())
    };
    let count = reading
        .get("processes")
        .and_then(Value::as_u64)
        .map(|v| v.to_string())
        .unwrap_or_else(|| "unmeasured".into());
    let age = reading.get("age_s").and_then(Value::as_i64).unwrap_or(0);
    let alarm = serde_json::from_value::<CpuAlarm>(reading.clone())
        .unwrap_or_default()
        .daemon_cpu_alarm
        .map(|text| format!("; {text}"))
        .unwrap_or_default();
    format!(
        "machine: {count} processes, swap {} of {} GB ({age}s old){alarm}",
        num("swap_used_gb"),
        num("swap_total_gb"),
    )
}

#[cfg(test)]
#[path = "lead_checkin_machine_tests.rs"]
mod tests;
