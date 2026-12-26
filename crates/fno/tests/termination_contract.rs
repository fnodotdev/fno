//! The contract pins for the termination vocabulary.
//!
//! A consumer that pins `fno` with `default-features = false` can only rely
//! on what these tests compile against: the nameable path and the exact
//! wire string the loop spec names.

use fno::termination::TerminationReason;

/// Nameable through the contract crate: this test compiles only if the
/// re-exported path resolves.
#[test]
fn done_awaiting_ruling_is_nameable_through_the_contract_crate() {
    // Compiling this line is the contract: the path resolves through the
    // pinned crate.
    assert!(matches!(
        TerminationReason::DoneAwaitingRuling,
        TerminationReason::DoneAwaitingRuling
    ));
}

/// The wire string is exactly the one the spec names, both directions.
#[test]
fn done_awaiting_ruling_round_trips_the_wire_string() {
    let reason = TerminationReason::DoneAwaitingRuling;
    assert_eq!(
        serde_json::to_string(&reason).unwrap(),
        "\"DoneAwaitingRuling\""
    );
    let back: TerminationReason = serde_json::from_str("\"DoneAwaitingRuling\"").unwrap();
    assert_eq!(back, reason);
}

/// The generated schema mirror still carries the wire string (drift alarm).
#[test]
fn events_schema_mirror_still_carries_the_wire_string() {
    let schema = include_str!("../src/event_store/events_schema.json");
    assert!(schema.contains("DoneAwaitingRuling"));
}
