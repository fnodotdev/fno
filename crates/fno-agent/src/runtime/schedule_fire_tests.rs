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
        .any(|w| w == ["agents".to_string(), "spawn".to_string()]));
}
