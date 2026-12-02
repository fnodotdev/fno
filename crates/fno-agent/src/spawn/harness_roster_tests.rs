use super::*;

/// Today's Python `SPAWN_HARNESSES` tuple, pinned in roster order: the
/// derived set must equal it name for name, so the port serves the same
/// seam gate the hand list did.
#[test]
fn spawn_equals_the_python_seam_roster() {
    let payload = roster_json();
    let derived = payload["spawn"].as_array().expect("spawn is a list");
    let names: Vec<&str> = derived
        .iter()
        .map(|v| v.as_str().expect("a name"))
        .collect();
    assert_eq!(
        names,
        vec![
            "claude",
            "codex",
            "agy",
            "opencode",
            "pi",
            "cursor-agent",
            "grok",
            "zcode"
        ],
        "the contract's spawn-native set drifted from the seam roster the \
             Python list held; re-pin both sides together"
    );
}

/// The seam gate is DERIVED: flipping one row's spawn claim moves that
/// harness in or out of the set with no other edit (AC1-HP).
#[test]
fn spawn_set_follows_the_row_claim() {
    let native = crate::harness_capabilities::CAPABILITY_TOML.replacen(
        "[harness.footnote.features.spawn]\nstate = \"capable\"",
        "[harness.footnote.features.spawn]\nstate = \"native\"",
        1,
    );
    // The replacen above must have hit its row; a missed anchor would
    // silently pin nothing.
    assert!(native != crate::harness_capabilities::CAPABILITY_TOML);
    let contract = HarnessContract::parse(&native).expect("edited contract parses");
    let derived = spawn_set(&contract);
    assert!(
        derived.contains(&"footnote"),
        "a row flipped to spawn-native must land in the derived set with no other edit"
    );
}

/// The rendered set must match the CONTRACT, row by row: a native row the
/// render drops (or an absent row it adds) is exactly the drift this command
/// exists to prevent on the Python side. Not a self-comparison: the truth
/// comes from the contract, never from the render under test.
#[test]
fn rendered_spawn_matches_the_contract_rows() {
    let contract = HarnessContract::packaged().expect("bundled contract parses");
    let payload = roster_json();
    let rendered: Vec<&str> = payload["spawn"]
        .as_array()
        .expect("spawn is a list")
        .iter()
        .map(|v| v.as_str().expect("a name"))
        .collect();
    for (name, caps) in &contract.harness {
        let native = caps
            .features
            .get("spawn")
            .is_some_and(|claim| claim.state == "native");
        assert_eq!(
            rendered.contains(&name.as_str()),
            native,
            "harness {name} renders/native disagreement"
        );
    }
}
