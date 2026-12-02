use super::{enrich_spawn_payload, BREVITY_END_MARKER, BREVITY_INSTRUCTION, BREVITY_MARKER};

#[test]
fn empty_and_already_enriched_payloads_are_unchanged() {
    assert_eq!(enrich_spawn_payload(""), "");
    let enriched = enrich_spawn_payload("report");
    assert_eq!(enrich_spawn_payload(&enriched), enriched);
}

#[test]
fn runtime_constants_match_the_shared_cross_language_fixture() {
    const FIXTURE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../schemas/spawn-brevity.json"
    ));
    let fixture: serde_json::Value = serde_json::from_str(FIXTURE).expect("valid fixture");

    assert_eq!(fixture["marker"], BREVITY_MARKER);
    assert_eq!(fixture["end_marker"], BREVITY_END_MARKER);
    assert_eq!(fixture["instruction"], BREVITY_INSTRUCTION);
}
