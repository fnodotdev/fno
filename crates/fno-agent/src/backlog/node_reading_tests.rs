use super::*;
use serde_json::json;

fn full_row() -> Value {
    json!({
        "id": "x-aaaa",
        "details": "the fix path is cli/src/fno/pr/_sync_canonical.py",
        "plan_path": "plans/20260917-reading.md",
        "current_state": {
            "body": "work moved to the rust merge-close path",
            "revision": 2,
            "updated_at": "2026-09-17T22:41",
        },
    })
}

#[test]
fn a_full_row_reads_state_then_plan_then_stale_details() {
    let reading = reading_for(&full_row()).expect("reading");
    assert_eq!(
        reading,
        "current_state (rev 2, 2026-09-17T22:41) is the live reading; \
             plan_path is authoritative for the file list; \
             details is the original filing and may be stale"
    );
}

#[test]
fn attach_puts_the_marker_first_and_touches_nothing_when_absent() {
    let mut rows = vec![full_row(), json!({"id": "x-bbbb", "details": "plain"})];
    let plain_before = rows[1].clone();
    attach_reading(&mut rows);
    assert_eq!(
        rows[0]
            .as_object()
            .unwrap()
            .keys()
            .next()
            .map(String::as_str),
        Some(READING_KEY)
    );
    assert!(rows[0][READING_KEY]
        .as_str()
        .unwrap()
        .ends_with("details is the original filing and may be stale"));
    assert_eq!(
        rows[1], plain_before,
        "a row with no reading is byte-for-byte unchanged"
    );
}
