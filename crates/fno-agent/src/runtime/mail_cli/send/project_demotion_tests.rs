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

/// The one relay lookup key every call site shares: a session-shaped
/// token's canonical handle, or a plain name verbatim. `dispatch_send_to_project`
/// reuses this for its resolved project peer, the same key
/// `name_lane_send`'s token and recipient branches already stamped.
#[test]
fn relay_lookup_key_handles_a_session_token_and_a_plain_name() {
    assert_eq!(
        relay_lookup_key("ed2495bd"),
        crate::identity::canonical_handle("ed2495bd"),
        "a session-shaped short id resolves to its canonical handle"
    );
    assert_eq!(
        relay_lookup_key("fno/scarlett"),
        "fno/scarlett",
        "a plain name rides verbatim"
    );
    // The lead's live test found a real bug on the probe ladder's non-codex
    // rung: it named the harness it injected through as "claude" outright,
    // even when the token resolved to an opencode agent, so the receipt's
    // to_harness field lied about the lane that actually carried the mail.
    assert_eq!(probe_rung_harness(Some("opencode")), "opencode");
    assert_eq!(
        probe_rung_harness(None),
        "claude",
        "no agent named by the ladder still falls back to claude"
    );
}
