use super::{adoption_allowance, pass, Clock, Floors};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const FLOORS: Floors = Floors {
    roster: 0.05,
    report: 1.0,
    tail: 0.2,
};

fn clock(secs: f64) -> Clock {
    Clock {
        deadline: Instant::now() + Duration::from_secs_f64(secs),
    }
}

/// The report's own time: what its deadline leaves it when it starts.
fn left(deadline: Instant) -> f64 {
    deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f64()
}

fn skip(sessions: &Value) -> (&str, &str) {
    let text = |key: &str| sessions.get(key).and_then(Value::as_str).unwrap_or("");
    (text("skip_reason"), text("detail"))
}

/// A roster read that hangs is cut at the lanes' clock, and the report still
/// gets its floor less the tail.
#[test]
fn a_hung_session_lane_still_leaves_the_report_its_floor() {
    let done = pass(
        &clock(2.0),
        FLOORS,
        |_| {
            std::thread::sleep(Duration::from_secs(30));
            json!({})
        },
        left,
    );
    let (reason, detail) = skip(&done.sessions);
    assert_eq!(reason, "budget_spent");
    assert!(detail.contains("did not finish"), "{detail}");
    assert!(done.report > 0.5, "the report got {:.2}s", done.report);
}

/// A roster read that fails ends the lanes at once: the report gets the rest of
/// the pass, and the row names a fault, not a spent budget.
#[test]
fn a_failed_roster_read_still_leaves_the_report_its_time() {
    let done = pass(
        &clock(2.0),
        FLOORS,
        |_| panic!("the roster read failed"),
        left,
    );
    assert_eq!(
        skip(&done.sessions),
        (
            "sweep_failed",
            "the session lanes stopped without an answer"
        )
    );
    assert!(done.report > 1.2, "the report got {:.2}s", done.report);
}

/// With less than a roster probe left for the lanes, they do not start; only the
/// report runs.
#[test]
fn under_the_roster_floor_only_the_report_runs() {
    let floors = Floors {
        roster: 5.0,
        ..FLOORS
    };
    let done = pass(
        &clock(2.0),
        floors,
        |_| panic!("the lanes must not start"),
        left,
    );
    let (reason, detail) = skip(&done.sessions);
    assert_eq!(reason, "budget_spent");
    assert!(detail.contains("roster probe"), "{detail}");
    assert!(done.report > 1.2, "the report got {:.2}s", done.report);
}

/// One pass adopts at most the cap, across every root.
#[test]
fn a_pass_adopts_at_most_the_cap() {
    let allow = adoption_allowance(3);
    let tries: Vec<bool> = (0..5).map(|_| allow()).collect();
    assert_eq!(tries, vec![true, true, true, false, false]);
}
