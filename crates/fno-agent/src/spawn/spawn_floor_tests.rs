use super::*;
use serde_json::json;

fn rows() -> Value {
    json!({
        "claude-opus-5-5": {"model": "claude-opus-5-5", "band": "high"},
        "zai-flash": {"model": "glm-5.3-flash[1m]", "route": "zai/glm-5.3-flash[1m]", "band": "medium"},
    })
}

fn verdict(floor: &str, route: Option<&str>, model: Option<&str>) -> Option<String> {
    let floor = toml::Value::String(floor.to_string());
    let (tiers, reach) = crate::route_gather::load_model_tiers();
    check(&Ask {
        command: "blueprint",
        floor: &floor,
        route,
        model,
        vendor: None,
        rows: &rows(),
        tiers: &tiers,
        reach: &reach,
    })
}

#[test]
fn a_typed_route_below_the_floor_refuses_with_the_named_line() {
    let line = verdict("high", Some("zai/glm-5.3-flash[1m]"), None).unwrap();
    assert!(line.contains("blueprint may not run on zai/glm-5.3-flash[1m]"));
    assert!(line.contains("zai-flash, band medium"));
    assert!(line.contains("agents.profiles.blueprint.min_band is high"));
    assert!(line.ends_with("no worker launched"));
}

#[test]
fn a_model_at_or_above_the_floor_permits() {
    assert!(verdict("high", None, Some("claude-opus-5-5")).is_none());
    assert!(verdict("medium", Some("zai/glm-5.3-flash[1m]"), None).is_none());
    assert!(verdict("high", None, Some("claude-opus-5-9")).is_none());
    assert!(verdict("high", None, Some("opus")).is_none());
    assert!(verdict("high", None, Some("haiku")).is_some());
}

#[test]
fn an_unbandable_model_and_a_bad_key_both_refuse() {
    let unknown = verdict("low", None, Some("mystery-1")).unwrap();
    assert!(unknown.contains("declare a routing.models row with a band"));
    let bad = verdict("huge", None, Some("claude-opus-5-5")).unwrap();
    assert!(bad.contains("low|medium|high|max"));
}
