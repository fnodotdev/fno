use super::*;
use serde_json::json;

/// A reader past the beat budget is skipped with the named reason, and
/// every skipped reader lands in the readings the payload reports.
#[test]
fn the_beat_budget_marks_unrun_readings_failed() {
    let mut readings: Vec<Reading> = Vec::new();
    let started = std::time::Instant::now();
    let zero = std::time::Duration::ZERO;
    take_reading_within(&mut readings, started, zero, "board", || {
        Ok(json!({"ok": 1}))
    });
    take_reading_within(&mut readings, started, zero, "team", || {
        Ok(json!({"ok": 2}))
    });
    assert_eq!(
        readings.len(),
        2,
        "both readers must be skipped: {readings:?}"
    );
    for reading in &readings {
        assert!(!reading.ok, "the skip must read as failed: {reading:?}");
        assert!(
            reading.error.contains("beat budget exceeded"),
            "the skip reason must be named: {}",
            reading.error
        );
    }
}

/// One blocked reader costs its own deadline, not the beat's: the
/// others still land, and the failure names the reader.
#[test]
fn a_held_reader_times_out_alone_and_the_others_print() {
    let mut readings: Vec<Reading> = Vec::new();
    let started = std::time::Instant::now();
    let hour = std::time::Duration::from_secs(3600);
    let deadline = std::time::Duration::from_millis(300);
    take_reading_bounded(
        &mut readings,
        started,
        hour,
        deadline,
        hour,
        "first",
        || Ok(json!({"ok": 1})),
    );
    take_reading_bounded(&mut readings, started, hour, deadline, hour, "held", || {
        std::thread::sleep(std::time::Duration::from_secs(30));
        Ok(json!({"ok": 2}))
    });
    take_reading_bounded(&mut readings, started, hour, deadline, hour, "last", || {
        Ok(json!({"ok": 3}))
    });
    let [first, held, last] = readings.as_slice() else {
        panic!("three readings expected: {readings:?}");
    };
    assert!(first.ok && last.ok, "{readings:?}");
    assert!(!held.ok);
    assert_eq!(held.error, "reader held timed out after 0s");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(
        stream_line(held, deadline),
        "lead-checkin: reader held timed out after 0s"
    );
    assert!(stream_line(first, deadline).starts_with("lead-checkin: reader first ok in"));
}
