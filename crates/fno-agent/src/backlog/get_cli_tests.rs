use super::*;
use crate::backlog::node_ref::resolve_tiers;
use serde_json::json;

fn fixture_entries() -> Vec<Value> {
    vec![
        json!({"id": "ab-aaaaaaaa", "slug": "alpha-node", "title": "Alpha node"}),
        json!({"id": "ab-bbbbbbbb", "slug": "beta-node", "title": "Beta node"}),
    ]
}

#[test]
fn tiers_exact_id_slug_and_bare_hex() {
    // The `ab-` fixture keeps the bare-hex tier hermetic: the legacy
    // prefix is always tried second, whatever the machine's config says.
    let entries = fixture_entries();
    assert!(resolve_tiers(&entries, "ab-bbbbbbbb").is_some());
    assert!(resolve_tiers(&entries, "ALPHA-NODE").is_some());
    assert!(resolve_tiers(&entries, "aaaaaaaa").is_some());
    assert!(resolve_tiers(&entries, "AAAAAAAA").is_none());
    assert!(resolve_tiers(&entries, "ab-zzzzzzzz").is_none());
}

#[test]
fn strict_flags_a_hash_width_token_that_only_the_number_tier_hit() {
    let row = json!({"id": "ab-bbbbbbbb"});
    assert!(number_tier_only(&row, "ab-bbbbbbbb", "ab-2844"));
    assert!(!number_tier_only(&row, "ab-bbbbbbbb", "ab-bbbbbbbb"));
    assert!(!number_tier_only(&row, "ab-bbbbbbbb", "ab-15"));
    let aliased = json!({"id": "ab-bbbbbbbb", "aliases": ["ab-2844"]});
    assert!(!number_tier_only(&aliased, "ab-bbbbbbbb", "ab-2844"));
}
