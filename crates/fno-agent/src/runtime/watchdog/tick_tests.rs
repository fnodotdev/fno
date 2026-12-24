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

/// One pass is bounded twice. In time: a roster read that hangs is cut at the
/// lanes' clock, one that fails ends the lanes at once, and too little time for
/// a probe starts no lane; the report keeps its share in each case. In acts:
/// the Codex lane adopts at most the cap, across every root.
#[test]
fn one_pass_leaves_the_report_its_time_and_adopts_at_most_the_cap() {
    let hung = pass(
        &clock(2.0),
        FLOORS,
        |_| {
            std::thread::sleep(Duration::from_secs(30));
            json!({})
        },
        left,
    );
    let (reason, detail) = skip(&hung.sessions);
    assert_eq!(reason, "budget_spent");
    assert!(detail.contains("did not finish"), "{detail}");
    assert!(hung.report > 0.5, "a hung lane left {:.2}s", hung.report);

    let failed = pass(&clock(2.0), FLOORS, |_| panic!("roster read failed"), left);
    assert_eq!(
        skip(&failed.sessions),
        (
            "sweep_failed",
            "the session lanes stopped without an answer"
        )
    );
    assert!(
        failed.report > 1.2,
        "a failed lane left {:.2}s",
        failed.report
    );

    let short = Floors {
        roster: 5.0,
        ..FLOORS
    };
    let starved = pass(&clock(2.0), short, |_| panic!("no lane may start"), left);
    let (reason, detail) = skip(&starved.sessions);
    assert_eq!(reason, "budget_spent");
    assert!(detail.contains("roster probe"), "{detail}");
    assert!(
        starved.report > 1.2,
        "a skipped lane left {:.2}s",
        starved.report
    );

    let allow = adoption_allowance(3);
    let tries: Vec<bool> = (0..5).map(|_| allow()).collect();
    assert_eq!(tries, vec![true, true, true, false, false]);
}
