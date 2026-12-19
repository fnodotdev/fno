use super::*;

/// Python test_cli_send_to_project_carries_the_lock_timeout_reason: the
/// anycast lane reaches the same demotion door as the by-name lane, so a
/// cause pinned on one path only is pinned on neither - the reason the
/// dispatch reports must reach the receipt, verbatim.
#[test]
fn the_lock_timeout_reason_rides_the_demotion_door() {
    let result = DispatchSendResult {
        msg_id: "msg-lock01".to_string(),
        delivery: "durable".to_string(),
        reason: Some(LOCK_TIMEOUT_REASON.to_string()),
        durable_owner: None,
        to: Some("alpha".to_string()),
        to_harness: None,
        to_session: None,
        state: DeliveryState::Queued,
        fallback_receipt: None,
    };
    let door = demotion_door_args(&result, "projA", None);
    let pos = door
        .iter()
        .position(|a| a == "--reason")
        .expect("the reason rides the door");
    assert_eq!(door[pos + 1], LOCK_TIMEOUT_REASON);
    let target = door
        .iter()
        .position(|a| a == "--target")
        .map(|p| door[p + 1].clone())
        .expect("the peer names the receipt");
    assert_eq!(target, "alpha");
}
