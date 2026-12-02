use super::*;
use serde_json::json;

fn done_node(id: &str, domain: &str, difficulty: &str, cost: f64) -> Value {
    json!({
        "id": id,
        "title": format!("node {id}"),
        "domain": domain,
        "status": "done",
        "difficulty_history": [{"value": difficulty, "source": "filed", "ts": "2026-01-01T00:00:00Z"}],
        "cost_sessions": [{"session_id": "s1", "cost_usd": cost, "timestamp": "2026-01-01T00:00:00Z"}],
        "created_at": "2026-01-01T00:00:00Z",
        "completed_at": "2026-01-01T02:00:00Z",
    })
}

fn recorder_from(ts: &str) -> Option<i64> {
    crate::event_store::parse_rfc3339_ms(ts)
}

#[test]
fn aggregate_groups_by_domain_difficulty_and_size() {
    let mut sized_s = done_node("x-0000", "code", "medium", 4.0);
    sized_s["size"] = json!("S");
    let mut sized_l = done_node("x-1111", "code", "medium", 6.0);
    sized_l["size"] = json!("L");
    let nodes = [
        sized_s,
        sized_l,
        done_node("x-2222", "code", "medium", 5.0),
        done_node("x-3333", "code", "medium", 7.0),
    ];
    let covered = recorder_from("2025-12-01T00:00:00Z");
    let agg = aggregate(&compute(&nodes, &BTreeMap::new(), covered));
    assert_eq!(agg.len(), 3);
    let no_size = agg
        .iter()
        .find(|a| a.planned_size.is_none())
        .expect("code/medium group with no size present");
    assert_eq!(no_size.node_count, 2);
    assert_eq!((no_size.measured_count, no_size.smooth_count), (2, 2));
    assert!((no_size.avg_cost_usd - 6.0).abs() < 1e-9);
}
