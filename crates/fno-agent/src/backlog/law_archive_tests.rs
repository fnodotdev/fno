use super::*;

fn dec(id: &str, supersedes: Option<&str>) -> Value {
    let mut row = json!({
        "_event_type": "operator_decision",
        "decision_id": id,
        "subject": "s",
        "decision": "text",
        "ts": "2026-09-01T00:00:00Z",
    });
    if let Some(s) = supersedes {
        if let Some(map) = row.as_object_mut() {
            map.insert("supersedes".into(), json!(s));
        }
    }
    row
}

#[test]
fn the_envelope_round_trips_through_flatten() {
    let row = json!({
        "_event_type": "operator_decision",
        "decision_id": "d-aaaa0001",
        "decision": "text",
        "ts": "2026-09-01T00:00:00Z",
    });
    let env = envelope_of(&row);
    assert_eq!(env.get(de::TYPE), Some(&json!("operator_decision")));
    let data = env
        .get(de::DATA)
        .and_then(Value::as_object)
        .expect("data object");
    assert_eq!(data.get(de::DECISION_ID), Some(&json!("d-aaaa0001")));
    assert!(!data.contains_key("_event_type"));
}

#[test]
fn the_partition_keeps_live_rows_and_moves_the_rest() {
    let live: std::collections::BTreeSet<String> =
        ["d-aaaa0001"].into_iter().map(str::to_string).collect();
    let existing: std::collections::BTreeSet<(String, String)> = Default::default();
    let amend = |target: &str| {
        json!({
            "_event_type": SCOPE_AMEND_EVENT,
            "amendment_id": "d-cccc0003",
            "target_decision_id": target,
            "reach": "global",
            "ts": "2026-09-03T00:00:00Z",
        })
    };
    let raw = vec![
        dec("d-aaaa0001", None), // live: stays
        dec("d-bbbb0002", None), // retired: moves
        json!({
            "_event_type": "decision_retracted",
            "target_decision_id": "d-dddd0004",
            "retraction_id": "d-eeee0005",
            "ts": "2026-09-02T00:00:00Z",
        }), // retraction: moves
        amend("d-aaaa0001"),     // live target: stays
        amend("d-bbbb0002"),     // dead target: moves
        json!({
            "_event_type": "law_trigger",
            "decision_id": "d-ffff0006",
            "ts": "2026-09-04T00:00:00Z",
        }), // unknown type: moves
    ];
    let (to_move, kept) = partition(&raw, &live, &existing);
    assert_eq!(kept, 2, "the live law and the live-target amendment stay");
    assert_eq!(
        to_move.len(),
        4,
        "dead law, retraction, dead-target amend, law_trigger"
    );
    // An envelope can carry its id under any of the four id fields, so
    // the retraction contributes both its retraction_id and its target.
    let id_keys = [
        de::DECISION_ID,
        de::RETRACTION_ID,
        de::AMENDMENT_ID,
        de::TARGET,
    ];
    let mut ids: Vec<String> = Vec::new();
    for e in &to_move {
        let data = match e.get(de::DATA).and_then(Value::as_object) {
            Some(d) => d,
            None => continue,
        };
        for k in &id_keys {
            if let Some(v) = data.get(*k).and_then(Value::as_str) {
                ids.push(v.to_lowercase());
            }
        }
    }
    assert!(ids.contains(&"d-bbbb0002".to_string()));
    assert!(ids.contains(&"d-eeee0005".to_string()));
    assert!(
        ids.contains(&"d-cccc0003".to_string()),
        "dead-target amend moves"
    );
    assert!(ids.contains(&"d-ffff0006".to_string()));
}

#[test]
fn the_partition_skips_rows_already_in_the_archive() {
    let live: std::collections::BTreeSet<String> =
        ["d-aaaa0001"].into_iter().map(str::to_string).collect();
    let existing: std::collections::BTreeSet<(String, String)> =
        [("operator_decision".to_string(), "d-bbbb0002".to_string())]
            .into_iter()
            .collect();
    let raw = vec![dec("d-aaaa0001", None), dec("d-bbbb0002", None)];
    let (to_move, kept) = partition(&raw, &live, &existing);
    assert_eq!(
        (to_move.len(), kept),
        (0, 2),
        "the archived key counts as kept and moves nothing"
    );
}
