use super::*;

const MERGE: &str = "Merge pull request #11 from o/feature/x-1";
const NEWER_MERGE: &str = "Merge pull request #12 from o/feature/x-2";

fn stretch(entries: &[(&str, &str)]) -> Vec<(String, String)> {
    entries
        .iter()
        .map(|(sha, subject)| (sha.to_string(), subject.to_string()))
        .collect()
}

fn decide_with(
    entries: &[(&str, &str)],
    terminator: &str,
    failing: &[&str],
    flakes: &[&str],
) -> Decision {
    let failing: Vec<String> = failing.iter().map(|s| s.to_string()).collect();
    let flakes: HashSet<String> = flakes.iter().map(|s| s.to_string()).collect();
    decide(&stretch(entries), terminator, &failing, &flakes)
}

#[test]
fn a_red_merge_over_a_green_parent_is_reverted() {
    assert_eq!(
        decide_with(&[("c2", MERGE)], "pass", &["unit"], &[]),
        Decision::Revert(11)
    );
}

#[test]
fn the_oldest_red_merge_in_a_walked_stretch_is_reverted() {
    // Two merges landed before main's red settled and both runs read
    // red: the culprit is the older one, not the head.
    assert_eq!(
        decide_with(
            &[("c3", NEWER_MERGE), ("c2", MERGE)],
            "pass",
            &["unit"],
            &[]
        ),
        Decision::Revert(11)
    );
}

#[test]
fn the_oldest_red_merge_skips_direct_pushes_on_the_way_down() {
    // The rule names the oldest red MERGE; a red direct push below it is
    // walked past, and the nearest merge above the green ancestor wins.
    assert_eq!(
        decide_with(
            &[("c3", NEWER_MERGE), ("c2", "feat: walk")],
            "pass",
            &["unit"],
            &[]
        ),
        Decision::Revert(12)
    );
}

#[test]
fn what_one_read_cannot_prove_is_refused() {
    // An unsettled walk terminator may hide the first red commit; a red
    // stretch of only direct pushes is no merge to revert.
    let cases = [
        (&[("c2", MERGE)] as &[_], "cancel"),
        (&[("c2", MERGE)], "pending"),
        (&[("c2", MERGE)], "none"),
        (&[("c2", MERGE)], "deeper"),
    ];
    for (entries, terminator) in cases {
        let decision = decide_with(entries, terminator, &["unit"], &[]);
        assert!(
            matches!(decision, Decision::Ambiguous(_)),
            "{terminator} {entries:?}"
        );
    }
    // A red stretch with no merge subject anywhere.
    let no_merge = decide_with(
        &[("c3", "feat: second"), ("c2", "feat: walk")],
        "pass",
        &["unit"],
        &[],
    );
    assert!(matches!(no_merge, Decision::Ambiguous(_)));
    // A red made only of cancelled runs names no failing check.
    let cancelled = decide_with(&[("c2", MERGE)], "pass", &[], &[]);
    assert!(matches!(cancelled, Decision::Ambiguous(_)));
}

#[test]
fn a_red_made_only_of_known_flakes_is_not_reverted() {
    assert_eq!(
        decide_with(&[("c2", MERGE)], "pass", &["e2e"], &["e2e"]),
        Decision::Flaky
    );
    let real = decide_with(&[("c2", MERGE)], "pass", &["e2e", "unit"], &["e2e"]);
    assert_eq!(real, Decision::Revert(11));
}

#[test]
fn the_journal_names_first_sighting_and_closure_per_repo_head() {
    let row = |ts: &str, slug: &str, head: &str, outcome: &str| json!({"ts": ts, "data": {"slug": slug, "head": head, "outcome": outcome}});
    let rows = [
        row("2026-10-26T10:00:00Z", "o/r", "c2", "seen"),
        row("2026-10-26T10:11:00Z", "o/r", "c2", "opened"),
        row("2026-10-26T10:12:00Z", "o/r", "c3", "seen"),
        row("2026-10-26T10:13:00Z", "x/y", "c3", "opened"),
    ];
    let ts = |i: usize| crate::ci_cadence::ts_ms(&rows[i]);
    let (first, closed, opened) = fold(&rows, "o/r", "c2");
    assert_eq!((first, closed), (ts(0), true));
    assert!(opened.is_empty());
    let (first, closed, opened) = fold(&rows, "o/r", "c3");
    assert_eq!((first, closed), (ts(2), false));
    assert!(opened.is_empty());
    assert_eq!(fold(&rows, "o/r", "c4"), (None, false, HashSet::new()));
}

#[test]
fn opened_reverts_dedupe_their_culprit_across_heads() {
    // An opened revert for one culprit is visible to every head of the
    // same slug, so a later red head parked over the same culprit skips
    // a second revert; another repo's opened culprit is not ours.
    let row = |slug: &str, head: &str, pr: u64| json!({"ts": "2026-10-26T10:11:00Z", "data": {"slug": slug, "head": head, "outcome": "opened", "pr": pr}});
    let rows = [
        row("o/r", "c2", 11),
        row("o/r", "c3", 12),
        row("x/y", "c9", 11),
    ];
    let (_, _, opened) = fold(&rows, "o/r", "c4");
    assert_eq!(opened, HashSet::from([11, 12]));
    let (_, _, other) = fold(&rows, "x/y", "c4");
    assert_eq!(other, HashSet::from([11]));
}

#[test]
fn a_deduped_head_closes_like_any_final_outcome() {
    let row = json!({"ts": "2026-10-26T10:11:00Z", "data": {"slug": "o/r", "head": "c3", "outcome": "deduped"}});
    let (_, closed, opened) = fold(&[row], "o/r", "c3");
    assert!(closed);
    assert!(opened.is_empty());
}
