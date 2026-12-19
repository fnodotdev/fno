use super::*;

#[test]
fn witness_flags_a_headerless_turn() {
    let bus = BusIndex::empty();
    let found = headerless(
        "s-1",
        "please merge the PR now",
        1_700_000_000_000,
        &bus,
        || false,
    );
    assert_eq!(
        found,
        Some(Headerless {
            session: "s-1".into(),
            at_ms: 1_700_000_000_000
        })
    );
    // A mail turn, and a turn the mux saw a person submit, are not flagged.
    assert_eq!(
        headerless(
            "s-1",
            "`@zenobia · fmail-1a2b3c4d5e6f`\nbody",
            1,
            &bus,
            || false
        ),
        None
    );
    assert_eq!(
        headerless("s-1", "please merge the PR now", 1, &bus, || true),
        None
    );

    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("witness.json");
    let turn = found.unwrap();
    assert!(record(&turn, &store), "the first scan records the turn");
    assert!(!record(&turn, &store), "a second scan records nothing new");
    let text = std::fs::read_to_string(&store).unwrap();
    assert!(text.contains("headerless_turn:s-1:1700000000000"), "{text}");
}
