use super::*;
use serde_json::json;

const KNOWN: &[&str] = &["claude", "codex", "opencode"];

fn leg_with(rows: Value, extra: Value) -> Value {
    let mut payload = json!({
        "inventory": {"rows": rows},
        "known_harnesses": KNOWN,
    });
    for (k, v) in extra.as_object().unwrap() {
        payload
            .as_object_mut()
            .unwrap()
            .insert(k.clone(), v.clone());
    }
    inventory_leg(&payload)
}

#[test]
fn verdicts_follow_the_ported_order_and_sort_by_name_ac6() {
    let out = leg_with(
        json!([
            {"name": "mystery", "harness": "claude", "model": "m", "band": "", "effort": ""},
            {"name": "b-x", "harness": "codex", "model": "gpt-6-luna", "band": "high", "effort": "high"},
            {"name": "ghost-x", "harness": "ghostharness", "model": "g", "band": "high", "effort": ""},
            {"name": "a-x", "harness": "claude", "model": "", "band": "high", "effort": ""},
        ]),
        json!({}),
    );
    let rows = out["rows"].as_array().unwrap();
    let names: Vec<&str> = rows.iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["a-x", "b-x", "ghost-x", "mystery"]);
    let verdicts: Vec<&str> = rows
        .iter()
        .map(|r| r["verdict"].as_str().unwrap())
        .collect();
    assert_eq!(
        verdicts,
        vec!["incomplete", "ok", "not-installed", "unbanded"]
    );
    // An unbanded row renders the unbanded band word, never "".
    assert_eq!(rows[3]["band"], "unbanded");
    let refusals: Vec<String> = out["refusals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        refusals,
        vec!["ghost-x: harness 'ghostharness' is not installed (known: claude, codex, opencode)"]
    );
}

#[test]
fn pinned_below_newest_carries_the_drift_line_ac4() {
    let out = leg_with(
        json!([
            {"name": "codex-luna", "harness": "codex", "model": "gpt-5.6-luna",
             "band": "high", "effort": ""},
        ]),
        json!({"codex_catalog": {"fetched_at": "t", "slugs": ["gpt-5.6-luna", "gpt-6-luna"]}}),
    );
    assert_eq!(
            out["drift"],
            json!(["drift codex-luna pins gpt-5.6-luna; newest luna in codex models_cache.json is gpt-6-luna"])
        );
}

#[test]
fn rows_carry_model_id_and_route_beside_the_display_cell() {
    // The composer's agent list needs the raw model id
    // (before the family rewrite) and the row's route. The existing
    // display cell keeps its shape, so every current reader is unchanged.
    let out = leg_with(
        json!([
            {"name": "zai-flash", "harness": "claude", "model": "glm-5.3-flash[1m]",
             "route": "zai/glm-5.3-flash[1m]", "band": "high", "effort": ""},
            {"name": "luna", "harness": "codex", "model": "gpt-6-luna",
             "band": "high", "family": "luna", "effort": ""},
        ]),
        json!({}),
    );
    let rows = out["rows"].as_array().unwrap();
    // Rows sort by name: luna first, zai-flash second.
    assert_eq!(rows[1]["model"], "glm-5.3-flash[1m]");
    assert_eq!(rows[1]["model_id"], "glm-5.3-flash[1m]");
    assert_eq!(rows[1]["route"], "zai/glm-5.3-flash[1m]");
    // The family rewrite touches only the display cell, never model_id.
    assert_eq!(rows[0]["model"], "luna -> gpt-6-luna");
    assert_eq!(rows[0]["model_id"], "gpt-6-luna");
    assert_eq!(rows[0]["route"], "");
    // Old keys byte-identical: name, harness, model cell, band,
    // percentile, effort, verdict all still there.
    for key in [
        "name",
        "harness",
        "model",
        "band",
        "percentile",
        "effort",
        "verdict",
    ] {
        assert!(rows[0].get(key).is_some(), "old key {key} still present");
    }
}
