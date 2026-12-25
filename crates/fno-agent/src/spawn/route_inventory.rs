//! The `fno config accounts route inventory` row table, ported from route_cli.py. The Rust
//! answer carries the rows, the refusals and the drift lines; Python prints
//! them. Verdict order matches the loop it replaces exactly.

use serde_json::{json, Value};

/// The `mode: "inventory"` leg: `{"rows": [...], "refusals": [...],
/// "drift": [...]}`. Rows arrive already family-resolved by the pre-pass.
pub fn inventory_leg(payload: &Value) -> Value {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let routing_rows = crate::agents_config::config_lookup(&cwd, &["routing", "models"])
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    inventory_leg_with(payload, &routing_rows)
}

/// Testable body of [`inventory_leg`]: the same answer over handed-in routing
/// rows, so unit tests stay hermetic (no config on disk).
pub fn inventory_leg_with(payload: &Value, routing_rows: &[toml::Value]) -> Value {
    let rows_in: Vec<Value> = payload
        .get("inventory")
        .and_then(|i| i.get("rows"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let known: Vec<String> = payload
        .get("known_harnesses")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut named: Vec<&Value> = rows_in.iter().collect();
    named.sort_by_key(|r| {
        r.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    });
    let mut rows = Vec::new();
    let mut refusals: Vec<String> = Vec::new();
    for row in named {
        let get = |k: &str| {
            row.get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let name = get("name");
        let harness = get("harness");
        let model = get("model");
        let band = get("band");
        let effort = get("effort");
        let percentile = row.get("percentile").and_then(Value::as_f64);
        // The verdict order is the loop route_cli.py used to run: a row that
        // answers nothing is incomplete before it is anything else.
        let verdict = if harness.is_empty() || model.is_empty() {
            "incomplete"
        } else if !known.iter().any(|k| *k == harness) {
            refusals.push(format!(
                "{name}: harness '{harness}' is not installed (known: {})",
                known.join(", ")
            ));
            "not-installed"
        } else if band.is_empty() {
            "unbanded"
        } else {
            "ok"
        };
        let reading = crate::context_window::window_from_rows(&model, routing_rows);
        let window = match reading.measured_at {
            Some(date) => format!("{} (measured {})", reading.tokens, date),
            None => format!("unmeasured, default {}", reading.tokens),
        };
        let model_cell = match row.get("family").and_then(Value::as_str) {
            Some(family) if !family.is_empty() => format!("{family} -> {model}"),
            _ => model.clone(),
        };
        rows.push(json!({
            "name": name,
            "harness": harness,
            "model": model_cell,
            // The raw id before the family display rewrite, and the row's
            // route: the mux composer's agent list needs both to show the
            // launch truth (the launchable model and who resolves it) - the
            // display cell alone collapses them.
            "model_id": model,
            "route": get("route"),
            "band": if band.is_empty() { json!("unbanded") } else { json!(band) },
            // f64 Display prints the shortest round-trip decimal, not `:g`.
            "percentile": percentile.map(|p| format!("{p}")).unwrap_or_default(),
            "effort": effort,
            "window": window,
            "verdict": verdict,
        }));
    }
    let drift = crate::model_family::load_catalog(payload)
        .ok()
        .map(|catalog| crate::model_family::drift_lines(&rows_in, &catalog))
        .unwrap_or_default();
    json!({"rows": rows, "refusals": refusals, "drift": drift})
}

#[cfg(test)]
#[path = "route_inventory_tests.rs"]
mod tests;
