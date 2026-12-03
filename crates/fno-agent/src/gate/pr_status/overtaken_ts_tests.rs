use super::*;

#[test]
fn parsed_timestamps_compare_by_instant_not_string() {
    // Both sides parseable: the instant wins, so 09:00 on the 2nd
    // sorts after 23:00 on the 1st even though the string sorts first.
    let base = crate::event_store::parse_rfc3339_ms("2026-10-01T23:00:00Z");
    assert!(ts_after(
        "2026-10-02T09:00:00Z",
        "2026-10-01T23:00:00Z",
        base
    ));
    assert!(!ts_after(
        "2026-10-01T10:00:00Z",
        "2026-10-01T23:00:00Z",
        base
    ));
}
