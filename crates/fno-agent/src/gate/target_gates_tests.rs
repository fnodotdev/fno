//! Unit coverage for the pure decisions of target_gates whose contracts the
//! golden family cannot reach: the request-self-review PR form resolves its
//! target through a live authorized-merge door, so no golden replays it. The
//! foreign-pair predicate is the one decision that relaxes the stale-HEAD
//! guard, and it must relax ONLY for a foreign repo pin.

use super::foreign_pair;
use std::collections::BTreeMap;

fn aliases(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(from, to)| (from.to_string(), to.to_string()))
        .collect()
}

#[test]
fn foreign_pair_only_when_the_pin_names_another_repo() {
    let none: BTreeMap<String, String> = BTreeMap::new();
    // A docs twin: the node rows pin the docs repo while the checkout is fno.
    assert!(foreign_pair(
        Some("footnote-sh/fno-web"),
        Some("fnodotdev/fno"),
        &none
    ));
    // The checkout's own PR keeps the stale-HEAD guard, case-insensitively.
    assert!(!foreign_pair(
        Some("fnodotdev/fno"),
        Some("FNODOTDEV/FNO"),
        &none
    ));
    // A renamed repo is still its own: the aliases map applies.
    let renamed = aliases(&[("bllshttng/fno", "fnodotdev/fno")]);
    assert!(!foreign_pair(
        Some("bllshttng/fno"),
        Some("fnodotdev/fno"),
        &renamed
    ));
    // An unpinnable side relaxes nothing: the guard stands on missing data.
    assert!(!foreign_pair(None, Some("fnodotdev/fno"), &none));
    assert!(!foreign_pair(Some("footnote-sh/fno-web"), None, &none));
    assert!(!foreign_pair(None, None, &none));
}
