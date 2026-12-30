use super::*;
use crate::spawn::spawn_schedule::{RowState, Trigger};
use chrono::TimeZone;

fn now_utc() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 22, 12, 0, 0).unwrap()
}

fn sample_row(trigger: Trigger) -> sched::ScheduledSpawn {
    sched::ScheduledSpawn {
        id: "ss-test".into(),
        fire_at_utc: None,
        trigger,
        grace_secs: 3600,
        force: false,
        node: None,
        argv: vec!["w1".into(), "say hi".into()],
        cwd: std::path::PathBuf::from("/tmp"),
        scheduler_session: String::new(),
        state: RowState::Pending,
        last_gate_reading: None,
        created_at_utc: now_utc(),
        last_attempt_utc: None,
    }
}

#[test]
fn a_timed_row_due_now_decides_fire() {
    let mut row = sample_row(Trigger::At);
    row.fire_at_utc = Some(now_utc() - chrono::Duration::minutes(1));
    assert!(matches!(decide(&row, now_utc()), FireDecision::Fire));
}

#[test]
fn a_row_past_grace_decides_missed() {
    let mut row = sample_row(Trigger::At);
    row.fire_at_utc = Some(now_utc() - chrono::Duration::hours(2));
    assert!(matches!(decide(&row, now_utc()), FireDecision::Missed));
}

#[test]
fn a_future_row_waits() {
    let mut row = sample_row(Trigger::At);
    row.fire_at_utc = Some(now_utc() + chrono::Duration::hours(1));
    assert!(matches!(decide(&row, now_utc()), FireDecision::Retry));
}

#[test]
fn an_on_row_counts_its_grace_from_creation() {
    let mut row = sample_row(Trigger::On {
        command: "true".into(),
    });
    row.created_at_utc = now_utc() - chrono::Duration::hours(2);
    assert!(matches!(decide(&row, now_utc()), FireDecision::Missed));
    row.created_at_utc = now_utc();
    assert!(matches!(decide(&row, now_utc()), FireDecision::Retry));
}

#[test]
fn the_fire_argv_reenters_with_force_and_scheduler() {
    let mut row = sample_row(Trigger::At);
    row.force = true;
    row.scheduler_session = "t-sched".into();
    let argv = fire_argv(&row);
    assert!(argv.contains(&"--force".to_string()));
    assert!(argv.contains(&"--spawned-by".to_string()));
    assert!(argv.contains(&"t-sched".to_string()));
    assert!(argv
        .windows(2)
        .any(|w| w == ["agent".to_string(), "spawn".to_string()]));
    // The spawn door reads the line again and must take it as it stands.
    let words = argv
        .iter()
        .position(|t| t == "spawn")
        .and_then(|at| argv.get(at + 1..))
        .unwrap_or_default();
    let read = crate::spawn_bare::boundary_rewrite(words);
    assert!(
        matches!(read, crate::spawn_bare::Boundary::Keep),
        "{argv:?}"
    );
}

#[test]
fn a_caller_relative_row_fires_as_an_unshown_thread() {
    let words = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
    for (argv, relative) in [
        ("w1 hi --from current", true),
        ("w1 hi --from=current", true),
        ("w1 hi -x right", true),
        ("w1 hi --split=down --portal new", true),
        ("w1 hi -x right --portal 2", false),
        ("w1 hi -x right --tab 3", false),
        ("w1 hi -x right --from w2", false),
        ("w1 hi --portal 2", false),
        ("w1 hi -- --from current", false),
    ] {
        assert_eq!(
            sched::relative_placement(&words(argv)).is_some(),
            relative,
            "{argv}"
        );
    }
    assert_eq!(
        sched::unshown_thread_argv(&words(
            "--as pane w1 hi -x right --tab=3 --machine m2 -- -x up"
        )),
        words("--as thread w1 hi --machine m2 -- -x up")
    );
    let mut row = sample_row(Trigger::Every { interval_secs: 60 });
    row.argv = words("w1 hi --from current -x left");
    let argv = fire_argv(&row);
    assert!(argv.windows(2).any(|w| w == ["--as", "thread"]));
    assert!(!argv.iter().any(|t| t == "--from" || t == "-x"));
}
