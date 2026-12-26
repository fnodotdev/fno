use super::*;
use crate::tick_ledger::{explain, needs_attention, DaemonFacts};

const UP: DaemonFacts = DaemonFacts::Up {
    uptime_s: 100_000,
    drifted: false,
};

fn pass(gap_s: u64, finished_s: Option<u64>, running_s: Option<u64>) -> JobPass {
    JobPass {
        job: "battery_save".into(),
        interval_s: 60,
        gap_s,
        finished_s,
        running_s,
    }
}

/// The row a reader prints for one job, from its journal row and its pass.
fn line(journal: Option<(&str, u64)>, pass: Option<JobPass>, daemon: &DaemonFacts) -> String {
    let mut rows = Vec::new();
    if let Some((skip, age_s)) = journal {
        let mut row = ArmStatus::unobserved("battery_save", Some(SCHED_DAEMON), 60);
        row.producer_evidence = ProducerEvidence::Observed;
        row.skip_reason = Some(skip.into());
        row.age_s = Some(age_s);
        row.stale = age_s > 120;
        rows.push(row);
    }
    let passes: Vec<JobPass> = pass.into_iter().collect();
    overlay(&mut rows, &passes);
    explain(&mut rows, daemon);
    for row in &rows {
        assert_eq!(needs_attention(row), !row.line.contains(" ok "), "{row:?}");
    }
    rows.first().map(|row| row.line.clone()).unwrap_or_default()
}

/// A quiet pass writes no row, so the age of the newest row says nothing. A job
/// that stops must still show, and no reader may call an unread job ok.
#[test]
fn a_row_is_judged_by_its_last_pass_and_never_ok_without_one() {
    let old_hold = Some(("cpu_budget", 1_800));
    for (journal, served, daemon, words) in [
        (old_hold, Some(pass(60, Some(40), None)), UP, " ok "),
        (old_hold, Some(pass(60, Some(121), None)), UP, PASS_LATE),
        (
            old_hold,
            Some(pass(900, Some(800), None)),
            UP,
            "slowed 60s->900s",
        ),
        (None, Some(pass(60, Some(121), None)), UP, "STALE"),
        (
            None,
            Some(pass(60, None, Some(601))),
            UP,
            "running since 601s",
        ),
        (old_hold, None, UP, "UNKNOWN"),
        (Some(("quiet", 5)), None, DaemonFacts::Down, "UNKNOWN"),
        (Some(("quiet", 5)), None, DaemonFacts::Unknown, "UNKNOWN"),
    ] {
        let line = line(journal, served, &daemon);
        assert!(line.contains(words), "{words}: {line}");
    }
    assert_eq!(line(None, Some(pass(60, Some(40), None)), &UP), "");

    // Two names for one job: one row stays, the one its own rows carry.
    let named = |arm| ArmStatus::unobserved(arm, Some(SCHED_DAEMON), 60);
    let mut rows = vec![named("evals"), named("evals_arm")];
    let mut evals = pass(60, Some(40), None);
    evals.job = "evals_arm".into();
    overlay(&mut rows, &[evals]);
    let left: Vec<_> = rows
        .iter()
        .map(|row| (row.arm.as_str(), row.age_s))
        .collect();
    assert_eq!(left, [("evals", Some(40))]);
}
