use super::*;

fn record(source_kind: Option<&str>, channel: Option<&str>, evidence: Option<&str>) -> BirthRecord {
    BirthRecord {
        request_origin: None,
        source_kind: source_kind.map(str::to_string),
        birth_channel: channel.map(str::to_string),
        origin_evidence: evidence.map(str::to_string),
    }
}

/// AC1-HP: the same recorder context, two births, two origins. The
/// recorder fields are identical and never consulted; only the explicit
/// declaration and evidence separate the two.
#[test]
fn explicit_request_and_evidenced_discovery_diverge_under_one_recorder() {
    let requested = record(Some("operator_request"), Some("idea"), None);
    let discovered = record(
        Some("from_observation"),
        Some("idea"),
        Some("mail-inject:fu-k3j2d1"),
    );
    let live = Ok(crate::operator_turns::TurnEvidence { seen: 1 });
    assert_eq!(
        resolve(&requested, &live).origin,
        RequestOrigin::OperatorRequest
    );
    assert_eq!(
        resolve(&discovered, &live).origin,
        RequestOrigin::AgentDiscovery
    );
    assert_eq!(
        resolve(&discovered, &live).evidence.as_deref(),
        Some("mail-inject:fu-k3j2d1")
    );
}

/// The acked-out case, measured live: a lead's session had already
/// acked every user turn, the unacked depth read 0, and operator standing
/// died with the ack. Standing keys on a recorded turn, never on the
/// unacked depth.
#[test]
fn an_acked_queue_still_grants_operator_standing() {
    let requested = record(Some("operator_request"), Some("idea"), None);
    let acked_out = Ok(crate::operator_turns::TurnEvidence { seen: 2 });
    assert_eq!(
        resolve(&requested, &acked_out).origin,
        RequestOrigin::OperatorRequest
    );
}

#[test]
fn operator_request_refuses_a_turnless_session() {
    let requested = record(Some("operator_request"), Some("idea"), None);
    let empty = Ok(crate::operator_turns::TurnEvidence::default());
    let refused = resolve(&requested, &empty)
        .refused
        .expect("turnless refuses");
    assert!(refused.contains("operator turn on record"), "{refused}");
    assert!(refused.contains("acked turn still counts"), "{refused}");
}

#[test]
fn operator_request_refuses_an_unreadable_queue() {
    let requested = record(Some("operator_request"), Some("idea"), None);
    let unreadable = resolve(
        &requested,
        &Err("transcript /fixture/missing unreadable".into()),
    );
    assert!(unreadable.refused.unwrap().contains("/fixture/missing"));
    let json = serde_json::to_value(resolve(
        &record(Some("organic"), Some("idea"), None),
        &Ok(crate::operator_turns::TurnEvidence::default()),
    ))
    .unwrap();
    assert!(json.get("refused").is_none());
}
