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

/// A note that one machine alone held reaches the others late, so it stands
/// after newer notes in the list.
#[test]
fn the_live_reading_is_the_newest_note_by_time_not_by_position() {
    let note = |ts: &str| json!({"kind": "progress", "text": "t", "ts": ts});
    let row = json!({"id": "x-aaaa", "progress_notes": [
        note("2026-12-24T08:00:00Z"),
        note("2026-12-25T08:00:00.5+00:00"),
        note("2026-10-23T08:00:00Z"),
    ]});
    let reading = reading_for(&row).expect("reading");
    assert!(reading.contains("2026-12-25T08:00:00.5"), "{reading}");
}
