use super::*;
use std::collections::BTreeMap;

#[test]
fn every_legacy_name_maps_exactly_once() {
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for g in GROUPS {
        for (_, legacy) in g.actions {
            assert_eq!(
                seen.insert(legacy, g.name),
                None,
                "{legacy} maps into both {seen:?} and {g:?}"
            );
        }
    }
}
