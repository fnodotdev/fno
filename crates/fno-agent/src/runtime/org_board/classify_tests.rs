use super::*;
use serde_json::json;

fn ok_worked(ids: &[&str]) -> crate::org_board::SourceRead {
    crate::org_board::SourceRead::ok(json!(ids
        .iter()
        .map(|id| json!({"id": id}))
        .collect::<Vec<Value>>()))
}

#[test]
fn holder_reading_maps_the_shared_verdict() {
    // x-1111 task 1.3: the board reads the Python predicate's verdict off
    // the wire instead of re-deriving liveness from state+age. Each pole
    // asserts its literal state word: a positive marker.
    let mut probed = crate::truth_probe::TruthProbe {
        state: "working".to_string(),
        provider_refusal: None,
        harness_title: None,
        reachability: Some("reachable".to_string()),
        basis: Some("transcript".to_string()),
        last_activity_age_s: Some(30.0),
        last_activity_basis: None,
        last_event_at: None,
        last_message: None,
        observed_model: Value::Null,
    };
    assert!(matches!(
        holder_reading(Some(&probed)),
        HolderReading::Active
    ));
    probed.reachability = Some("unknown".to_string());
    assert!(matches!(
        holder_reading(Some(&probed)),
        HolderReading::Unmeasured
    ));
    probed.reachability = Some("unreachable".to_string());
    assert!(matches!(
        holder_reading(Some(&probed)),
        HolderReading::Inactive
    ));
    // A probe the batch never answered for is unmeasured, not dead.
    assert!(matches!(holder_reading(None), HolderReading::Unmeasured));
    // A truth build predating the field keeps the legacy mapping.
    let legacy = crate::truth_probe::TruthProbe {
        state: "working".to_string(),
        reachability: None,
        ..probed
    };
    assert!(matches!(
        holder_reading(Some(&legacy)),
        HolderReading::Active
    ));
}

fn probe(state: &str, age_s: f64) -> crate::truth_probe::TruthProbe {
    crate::truth_probe::TruthProbe {
        state: state.to_string(),
        provider_refusal: None,
        harness_title: None,
        reachability: None,
        basis: None,
        last_activity_age_s: Some(age_s),
        last_activity_basis: None,
        last_event_at: None,
        last_message: None,
        observed_model: Value::Null,
    }
}

// ---: stalled asks for progress, never for a lease ---------------
//
// The plan for requires three tests: advancing evidence clears the
// row, no evidence keeps it, and an UNEXPIRED spawn-handover lease under a
// silent holder must never suppress it (the deadlocked worker held
// a fresh lease; keying on the lease would have gone silent about exactly
// that row). Each asserts the literal state word: a positive marker.

fn handover_claim(node_id: &str) -> serde_json::Value {
    let mut claim = json!({
        "key": format!("node:{node_id}"),
        "state": "live",
        "holder": format!("spawn-handover:t-{node_id}-worker"),
    });
    // The lease field the claim scan strips before this layer; carried
    // here to prove the classification reads nothing from it.
    claim["expires_at"] = json!("9999-12-31T23:59:59Z");
    claim
}

#[test]
fn an_advancing_holder_is_never_stalled_whatever_the_lease_says() {
    // Test A: a live handover claim whose holder's row shows
    // transcript-turn progress and a recent age. The claim names no agent
    // row of its own - the probe is the row's answer - and the node must
    // read active, not stalled.
    let node = json!({"id": "x-adv", "priority": "p1"});
    let mut claims = HashMap::new();
    claims.insert("x-adv".to_string(), handover_claim("x-adv"));
    let mut activity = HashMap::new();
    activity.insert("t-x-adv-worker".to_string(), probe("working", 30.0));
    assert_eq!(
        node_driver(&node, &claims, &activity, None, None, None).0,
        "active"
    );
}

// --- x-1111: contained nodes and the no-claim arm ----------------------

#[test]
fn a_failed_roster_read_is_unmeasured_never_none() {
    // Measured in the field: a degraded roster read suppressed a real
    // undriven PR. Coverage must not produce a healthy-looking zero.
    let node = json!({"id": "x-0000", "priority": "p1", "pr_number": 3});
    let claims: HashMap<String, Value> = HashMap::new();
    let activity: HashMap<String, crate::truth_probe::TruthProbe> = HashMap::new();
    let drivers = crate::org_board::SourceRead::err("registry unreadable: boom");
    assert_eq!(
        node_driver(
            &node,
            &claims,
            &activity,
            None,
            Some(&ok_worked(&[])),
            Some(&drivers)
        )
        .0,
        "unmeasured"
    );
}
