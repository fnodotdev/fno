use super::*;

#[test]
fn record_advances_the_baseline_across_unjournalled_beats() {
    let dir = tempfile::tempdir().unwrap();
    let trend = dir.path();
    // An absent or torn store reads empty: unmeasured is the fail-safe
    // direction for a handoff signal.
    assert_eq!(priors(trend, "x-bbbb"), (None, None));
    std::fs::write(scope_path(trend, "x-bbbb"), "{not json").unwrap();
    assert_eq!(priors(trend, "x-bbbb"), (None, None));
    record(trend, "x-bbbb", "2026-09-15T10:00:00Z", 0.175, false);
    // One prior alone is not a pair: the reader holds at unmeasured.
    assert_eq!(priors(trend, "x-bbbb"), (Some((0.175, false)), None));
    record(trend, "x-bbbb", "2026-09-15T10:05:00Z", 0.165, false);
    record(trend, "x-bbbb", "2026-09-15T10:10:00Z", 0.150, false);
    assert_eq!(
        priors(trend, "x-bbbb"),
        (Some((0.150, false)), Some((0.165, false)))
    );
    // The ring keeps three: the fourth pushes the oldest off.
    record(trend, "x-bbbb", "2026-09-15T10:15:00Z", 0.120, false);
    assert_eq!(
        priors(trend, "x-bbbb"),
        (Some((0.120, false)), Some((0.150, false)))
    );
    // Scopes are independent files: one scope's ring never touches
    // another's, so no concurrent write can erase it.
    record(trend, "x-aaaa", "2026-09-15T10:16:00Z", 0.10, false);
    assert_eq!(priors(trend, "x-aaaa"), (Some((0.10, false)), None));
    // The flag rides the ring so the trend reader can refuse a
    // comparison that mixes a discounted beat with full-rate beats.
    record(trend, "x-bbbb", "2026-09-15T10:17:00Z", 0.05, true);
    assert_eq!(
        priors(trend, "x-bbbb"),
        (Some((0.05, true)), Some((0.120, false)))
    );
}
