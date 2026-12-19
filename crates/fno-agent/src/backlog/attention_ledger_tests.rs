use super::*;
use chrono::TimeZone;

fn ts(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
}

/// The fixture window: ISO week 46 of 2026, Mon 2026-11-09 00:00 UTC.
fn window() -> Window {
    week_window(ts(2026, 11, 11, 12))
}

fn q(node: &str, title: &str, asked: DateTime<Utc>) -> QuestionRow {
    QuestionRow {
        node: node.to_string(),
        title: title.to_string(),
        asked,
        answered: None,
    }
}

fn m(created: DateTime<Utc>, completed: DateTime<Utc>) -> MergedNode {
    MergedNode {
        created,
        completed,
        node: "x-1".to_string(),
        pr: None,
        sessions: Vec::new(),
        cwd: String::new(),
    }
}

/// AC1: the fold counts windowed questions and merged nodes and states
/// the ratio; a page dated before the window stays out.
#[test]
fn fold_counts_windowed_questions_and_merged_nodes() {
    let w = window();
    let questions = vec![
        q("x-1", "first ask", ts(2026, 11, 10, 9)),
        q("", "node-less ask", ts(2026, 11, 10, 10)),
        q("x-2", "another ask", ts(2026, 11, 10, 11)),
        q("x-1", "last week ask", ts(2026, 11, 5, 9)),
    ];
    let merged = vec![m(ts(2026, 11, 5, 8), ts(2026, 11, 10, 15))];
    let l = fold(&w, &questions, &merged, 2, 1, Some(1));
    assert_eq!(l.questions_filed, 3);
    assert_eq!(l.merged_prs, 1);
    assert_eq!(l.questions_per_merged_pr, Some(3.0));
    // created 11-05 08:00 to completed 11-10 15:00 = 127.0h
    assert_eq!(l.cycle_hours_median, Some(127.0));
    assert_eq!(l.cycle_hours_p90, Some(127.0));
    assert_eq!(l.guard_refusals, 2);
    assert_eq!(l.reverts, 1);
}

/// Zero merged PRs state no ratio and no cycle numbers, never a division
/// artifact.
#[test]
fn fold_zero_merged_states_no_ratio() {
    let w = window();
    let l = fold(&w, &[q("x-1", "ask", ts(2026, 11, 10, 9))], &[], 0, 0, None);
    assert_eq!(l.questions_filed, 1);
    assert_eq!(l.merged_prs, 0);
    assert_eq!(l.questions_per_merged_pr, None);
    assert_eq!(l.cycle_hours_median, None);
    assert_eq!(l.cycle_hours_p90, None);
}

/// AC2: repeated subjects group by node, and node-less questions group
/// by folded title; two asks on one subject count once.
#[test]
fn fold_groups_repeated_subjects_by_node_then_title() {
    let w = window();
    let questions = vec![
        q("x-1", "first ask", ts(2026, 11, 10, 9)),
        q("x-1", "asked again", ts(2026, 11, 10, 10)),
        q("", "Duplicate Subject Here", ts(2026, 11, 10, 11)),
        q("", "duplicate subject here", ts(2026, 11, 10, 12)),
        q("x-3", "single ask", ts(2026, 11, 10, 13)),
        q("x-3", "last week", ts(2026, 11, 4, 9)),
    ];
    let l = fold(&w, &questions, &[], 0, 0, None);
    assert_eq!(l.repeated_subjects, 2);
}

/// AC5+AC6: the report lands at the ISO-week name, names the four
/// metrics, and a second write overwrites the same file.
#[test]
fn report_write_is_idempotent_per_week() {
    let w = window();
    let ledger = fold(
        &w,
        &[q("x-1", "ask", ts(2026, 11, 10, 9))],
        &[],
        1,
        0,
        Some(0),
    );
    let dir = tempfile::tempdir().unwrap();
    let first = write_report_into(dir.path(), &ledger).unwrap();
    assert_eq!(
        first.file_name().unwrap().to_str().unwrap(),
        "attention-ledger-2026-W46.md"
    );
    let second = write_report_into(dir.path(), &ledger).unwrap();
    assert_eq!(first, second);
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_str().unwrap().to_string())
        .collect();
    assert_eq!(names.len(), 1);
    let body = std::fs::read_to_string(&first).unwrap();
    for metric in [
        "questions per merged PR",
        "repeated subjects",
        "reverts",
        "cycle hours",
    ] {
        assert!(body.contains(metric), "report missing: {metric}");
    }
}
