use super::*;
use serde_json::json;
use std::collections::BTreeMap;

fn n(id: &str, parent: Option<&str>, status: &str, type_: &str, blocked_by: Vec<&str>) -> Value {
    json!({
        "id": id, "parent": parent, "status": status, "type": type_,
        "blocked_by": blocked_by,
    })
}

#[test]
fn direct_children_counted_by_status() {
    let entries = vec![
        n("e", None, "ready", "epic", vec![]),
        n("c1", Some("e"), "done", "feature", vec![]),
        n("c2", Some("e"), "claimed", "feature", vec![]),
        n("c3", Some("e"), "blocked", "feature", vec![]),
        n("c4", Some("e"), "ready", "feature", vec![]),
        n("other", Some("x"), "ready", "feature", vec![]),
    ];
    let r = compute_rollup("e", &entries);
    assert_eq!(
        r,
        Rollup {
            total: 4,
            done: 1,
            in_flight: 1,
            blocked: 1,
            progress: "1/4".to_string()
        }
    );
}

#[test]
fn epic_parent_cycle_terminates() {
    let entries = vec![
        n("A", Some("B"), "ready", "epic", vec![]),
        n("B", Some("A"), "ready", "epic", vec![]),
    ];
    let r = compute_rollup("A", &entries);
    assert_eq!(r.progress, "0/0");
}

#[test]
fn waves_derive_from_intra_epic_edges() {
    let entries = vec![
        n("E", None, "ready", "epic", vec![]),
        n("A", Some("E"), "ready", "feature", vec![]),
        n("B", Some("E"), "ready", "feature", vec!["A"]),
        n("C", Some("E"), "ready", "feature", vec!["A"]),
        n("D", Some("E"), "ready", "feature", vec!["B"]),
    ];
    let (wave, max_wave) = compute_waves("E", &entries);
    assert_eq!(
        wave,
        BTreeMap::from([
            ("A".to_string(), 0),
            ("B".to_string(), 1),
            ("C".to_string(), 1),
            ("D".to_string(), 2),
        ])
    );
    assert_eq!(max_wave + 1, 3);
}
