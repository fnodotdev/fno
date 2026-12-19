use super::*;
use crate::census::test_proc_row as row;

#[test]
fn flags_name_who_set_the_band_and_an_unread_pid_is_never_clean() {
    assert_eq!(Band::from_flags(0x414010), Band::Outside);
    assert_eq!(Band::from_flags(0x40c010), Band::Itself);
    assert_eq!(Band::from_flags(0x404030), Band::Clean);
    #[cfg(target_os = "macos")]
    assert_eq!(Band::read(u32::MAX), Band::Unreadable);
}

fn lowered(pid: u32, birth: u64, action: Action, ok: bool) -> PriorityChange {
    PriorityChange {
        pid,
        birth,
        action,
        reason: "runaway tick".into(),
        ok,
    }
}

/// The report names each low fleet process with its recorded cause, says so
/// when no record exists, and counts what it could not read.
#[test]
fn report_names_the_process_the_cause_and_the_unread_count() {
    let table = vec![
        row(10, 1, "codex app-server"),
        row(11, 10, "born-low"),
        row(12, 10, "born-after-the-lift"),
        row(20, 1, "claude"),
        row(21, 20, "self-lowered"),
        row(22, 20, "unreadable"),
        row(90, 1, "not-fleet"),
    ];
    let kinds = fleet_kinds(
        &table,
        &BTreeMap::from([(10, "codex app server")]),
        &HashSet::from([20]),
    );
    // Start times are epoch microseconds, journal times milliseconds.
    let birth = |pid: u32| match pid {
        10 => Some(100_000_000),
        11 => Some(200_000_000),
        12 => Some(400_000_000),
        pid => Some(u64::from(pid) * 1_000_000),
    };
    let changes = Some(HashMap::from([
        (
            (10, 100_000_000),
            (300_000, lowered(10, 100_000_000, Action::Lift, true)),
        ),
        (
            (20, 20_000_000),
            (30_000, lowered(20, 20_000_000, Action::Lower, true)),
        ),
    ]));
    let band = |pid: u32| match pid {
        10 => Band::Clean,
        21 => Band::Itself,
        22 => Band::Unreadable,
        _ => Band::Outside,
    };
    let seen = report(&table, &kinds, &changes, band, |_| false, birth);
    let causes: Vec<(u32, &str, &str)> = seen
        .rows
        .iter()
        .map(|row| (row.pid, row.kind.as_str(), row.cause.as_str()))
        .collect();
    assert_eq!(
        causes,
        vec![
            (
                11,
                "child",
                "inherited from pid 10, which fno lifted (runaway tick)"
            ),
            (12, "child", "set by another process, no fno record"),
            (20, "worker", "fno lowered it (runaway tick)"),
            (
                21,
                "child",
                "set by itself, or inherited from a parent that set its own"
            ),
        ]
    );
    assert_eq!(seen.unreadable, 1);
    let remedy = seen.rows.first().map(|row| row.remedy.as_str());
    assert_eq!(remedy, Some("taskpolicy -B -p 11"));

    let blind = report(&table, &kinds, &None, band, |_| true, birth);
    assert_eq!(blind.unreadable, 0, "an exited process is not unreadable");
    assert!(blind
        .rows
        .first()
        .is_some_and(|row| row.cause.starts_with("unknown: ")));
}
