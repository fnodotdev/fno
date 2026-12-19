use super::*;
use serde_json::json;

fn end(cut: &[&str], ran: &[&str]) -> EndRec {
    let phase_s: serde_json::Map<String, Value> = ran
        .iter()
        .map(|arm| (arm.to_string(), json!(4.0)))
        .collect();
    EndRec::from_value(None, &json!({ "cut": cut, "phase_s": phase_s }))
}

#[test]
fn a_fleet_tail_streak_counts_only_runs_that_ended_cut() {
    let ends = vec![
        end(&["watchdog"], &[]),
        end(&[], &[]),
        end(&["watchdog"], &[]),
        end(&["watchdog"], &[]),
    ];
    assert_eq!(
        cut_streak(&ends, "watchdog"),
        3,
        "the off-cadence tick is no run, so it neither counts nor breaks the streak"
    );
    let ends = vec![
        end(&["watchdog"], &[]),
        end(&[], &["watchdog"]),
        end(&["watchdog"], &[]),
    ];
    assert_eq!(
        cut_streak(&ends, "watchdog"),
        1,
        "a run that finished resets the count"
    );
    assert_eq!(cut_streak(&ends, "stranded"), 0);
}
