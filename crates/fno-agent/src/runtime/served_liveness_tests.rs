use super::*;

const NOW: u64 = 1_800_000_000;

#[test]
fn the_vendored_rule_matches_the_fno_crate_module_by_contract() {
    // The parity guard that lets this mirror exist: the constants and
    // the observable rule must match the fno crate's module exactly.
    // Dev-only link (see Cargo.toml); when the real dependency lands,
    // delete this file and read the rule from fno directly.
    assert_eq!(
        SERVED_LIVENESS_CADENCE,
        fno::served_liveness::SERVED_LIVENESS_CADENCE
    );
    assert_eq!(
        SERVED_LIVENESS_MAX_AGE_SECS,
        fno::served_liveness::SERVED_LIVENESS_MAX_AGE_SECS
    );
    let word = Some("alive");
    for measured in [Some(NOW - 90), Some(NOW - 121), None] {
        assert_eq!(
            served_liveness_word(word, measured, NOW),
            fno::served_liveness::served_liveness_word(word, measured, NOW),
            "word gate disagrees at {measured:?}"
        );
        assert_eq!(
            served_liveness_basis(word, measured, NOW),
            fno::served_liveness::served_liveness_basis(word, measured, NOW),
            "basis disagrees at {measured:?}"
        );
    }
    // No measured input, however broken, reads null or
    // the stale verdict - both mirrors answer `unknown`.
    for (word, measured) in [
        (Some("alive"), Some(NOW - 121)),
        (Some("dead"), Some(NOW - 121)),
        (Some("alive"), None),
        (None, Some(NOW - 10)),
        (None, None),
    ] {
        assert_eq!(
            served_liveness_word(word, measured, NOW),
            "unknown",
            "word={word:?} measured={measured:?}"
        );
    }
}
