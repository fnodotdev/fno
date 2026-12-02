use super::*;

fn ident_of(lines: &[&str]) -> CodeDiffIdentity {
    CodeDiffIdentity {
        hash: lines.join("\n"),
        lines: lines.iter().map(|s| s.to_string()).collect(),
    }
}

fn facts3(reviewed: Option<&str>, head: Option<&str>, tree: Option<&[&str]>) -> FreshnessFacts {
    FreshnessFacts {
        reviewed_identity: reviewed.map(|h| ident_of(&[h])),
        head_identity: head.map(|h| ident_of(&[h])),
        tree_paths: tree.map(|p| p.iter().map(|s| s.to_string()).collect()),
        ..Default::default()
    }
}

// ── the rule and the resolver against REAL git history (moved verbatim
// from loopcheck's tests, which read this module's types) ────────────
//
// The pure tests pin the predicate over synthetic facts (facts3 is the
// moved name for loopcheck's three-arg helper); the git-repo tests drive
// identity computation, base-ref qualification, and the rebase plumbing
// for real. The Python merge gate's twin pair lives in
// cli/tests/unit/test_review_freshness_rebase.py; the two gates must
// agree on the same PR shape.

#[test]
fn fresh_rows() {
    // PR 829's specimen: a 153-file rebase whose PR code diff is identical.
    assert_eq!(
        review_freshness(
            "3f64bc31",
            "83d2b4ce",
            &facts3(
                Some("ident-a"),
                Some("ident-a"),
                Some(&["crates/fno/src/lib.rs"])
            )
        ),
        Freshness::CarriedBaseSync
    );

    // An empty tree diff must not fall through the "all paths are docs"
    // branch, which is vacuously true over an empty list.
    assert_eq!(
        review_freshness("aaa", "bbb", &facts3(Some("i"), Some("i"), Some(&[]))),
        Freshness::CarriedBaseSync
    );

    // PR 830's specimen: one documentation file moved the head.
    assert_eq!(
        review_freshness(
            "e2976abc",
            "1ef60959",
            &facts3(
                Some("i"),
                Some("i"),
                Some(&["docs/architecture/x.md", "README.md"])
            )
        ),
        Freshness::CarriedDocsOnly
    );

    // 20 of the 22 measured transitions are this: genuine code change, and
    // no rule that refuses to guess can absorb them.
    assert_eq!(
        review_freshness(
            "aaa",
            "bbb",
            &facts3(Some("i-old"), Some("i-new"), Some(&["a.rs"]))
        ),
        Freshness::Stale
    );

    // Git failure on either side: fail closed, re-review.
    assert_eq!(
        review_freshness("aaa", "bbb", &facts3(None, Some("i"), Some(&[]))),
        Freshness::Stale
    );
    assert_eq!(
        review_freshness("aaa", "bbb", &facts3(Some("i"), None, Some(&[]))),
        Freshness::Stale
    );

    // THE regression guard. A first measurement pass reported 63%
    // carry-forward and was wrong: merged PRs' three-dot diff against
    // current origin/main is empty, e3b0c442 is the SHA-256 of the empty
    // string, and twelve transitions matched absence against absence. The
    // true figure was 2 of 22. `Carried` requires two Some values that are
    // equal - never two empties, however they arose.
    assert_eq!(
        review_freshness("aaa", "bbb", &facts3(None, None, Some(&[]))),
        Freshness::Stale
    );

    // A github_app review object with no `commit.oid`, or an attestation
    // with no head_sha. An empty sha must never match an empty head.
    assert_eq!(
        review_freshness("", "", &facts3(Some("i"), Some("i"), Some(&[]))),
        Freshness::Stale
    );
    assert_eq!(
        review_freshness("", "bbb", &facts3(Some("i"), Some("i"), Some(&[]))),
        Freshness::Stale
    );

    // Matching identities but no way to name the carry reason: a carry that
    // cannot say why it carried is not auditable.
    assert_eq!(
        review_freshness("aaa", "bbb", &facts3(Some("i"), Some("i"), None)),
        Freshness::Stale
    );

    assert!(Freshness::Fresh.counts());
    assert!(Freshness::CarriedBaseSync.counts());
    assert!(Freshness::CarriedDocsOnly.counts());
    assert!(!Freshness::Stale.counts());
}
