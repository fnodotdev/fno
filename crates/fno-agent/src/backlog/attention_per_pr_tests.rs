use super::*;
use chrono::TimeZone;

fn ts(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
}

fn q(node: &str, asked: DateTime<Utc>, answered: Option<DateTime<Utc>>) -> QuestionRow {
    QuestionRow {
        node: node.to_string(),
        title: "ask".to_string(),
        asked,
        answered,
    }
}

fn m(node: &str, pr: Option<i64>, completed: DateTime<Utc>) -> MergedNode {
    MergedNode {
        created: ts(2026, 11, 10, 8),
        completed,
        node: node.to_string(),
        pr,
        sessions: Vec::new(),
        cwd: String::new(),
    }
}

/// AC1-HP: rows attribute per node, wait reads the page stamps (answered
/// minus asked, median), an open question carries its age as a floor,
/// and an unattributed question lands on no row.
#[test]
fn fold_per_pr_attributes_and_measures_wait() {
    let now = ts(2026, 11, 20, 12);
    let questions = vec![
        q("x-1", ts(2026, 11, 15, 9), Some(ts(2026, 11, 15, 10))),
        q("x-1", ts(2026, 11, 16, 9), Some(ts(2026, 11, 16, 12))),
        q("x-1", ts(2026, 11, 17, 9), None),
        q("x-2", ts(2026, 11, 15, 9), None),
        q("", ts(2026, 11, 15, 9), None),
    ];
    let merged = vec![
        m("x-1", Some(157), ts(2026, 11, 19, 15)),
        m("x-9", Some(158), ts(2026, 11, 14, 9)),
        m("x-old", None, ts(2026, 11, 10, 15)),
    ];
    let mut turns = BTreeMap::new();
    turns.insert("x-1".to_string(), Some(12usize));
    let rows = fold_per_pr_inputs(now, ts(2026, 11, 13, 0), &merged, &questions, &turns);
    assert_eq!(rows.len(), 2);
    // A node merged before the window prints no row: the row list is
    // this window's merges, not all history.
    assert!(rows.iter().all(|r| r.node != "x-old"));
    let x1 = rows.iter().find(|r| r.node == "x-1").unwrap();
    assert_eq!(x1.pr, Some(157));
    assert_eq!(x1.user_turns, Some(12));
    assert_eq!(x1.questions_asked, 3);
    assert_eq!(x1.questions_open, 1);
    assert_eq!(x1.wait_hours_median, Some(2.0));
    assert_eq!(x1.wait_open_age_hours, Some(75.0));
    let x9 = rows.iter().find(|r| r.node == "x-9").unwrap();
    assert_eq!(x9.questions_asked, 0);
    assert_eq!(x9.wait_hours_median, None);
}

/// Red spans: a failure's completion until the next success's completion
/// lands on the failure's day; a span crossing midnight splits per day.
#[test]
fn red_span_hours_splits_at_midnight() {
    let runs = vec![
        MainRun {
            conclusion: "success".into(),
            created_at: String::new(),
            updated_at: "2026-11-10T09:00:00Z".into(),
        },
        MainRun {
            conclusion: "failure".into(),
            created_at: String::new(),
            updated_at: "2026-11-10T10:00:00Z".into(),
        },
        MainRun {
            conclusion: "success".into(),
            created_at: String::new(),
            updated_at: "2026-11-11T01:30:00Z".into(),
        },
    ];
    let red = red_span_hours(&runs);
    assert_eq!(red.len(), 2);
    assert_eq!(red.first(), Some(&("2026-11-10".to_string(), 14.0)));
    assert_eq!(red.get(1), Some(&("2026-11-11".to_string(), 1.5)));
}

/// AC1-EDGE: a failed gh read degrades to a note with the guardrail
/// still printed day by day, and the report carries no invented hours.
#[test]
fn compose_degrades_gh_failure_to_a_note() {
    let now = ts(2026, 11, 20, 12);
    let merged = vec![m("x-1", Some(157), ts(2026, 11, 19, 15))];
    let report = compose_per_pr(
        now,
        2,
        &[],
        &merged,
        &BTreeMap::new(),
        &[],
        Err(RunsError::Gh("rate limited".to_string())),
    );
    assert_eq!(report.rows.len(), 1);
    assert_eq!(report.guardrail.len(), 3);
    assert!(report
        .notes
        .iter()
        .any(|n| n.contains("main runs unreadable: rate limited")));
    assert!(report.guardrail.iter().all(|d| d.red_main_hours == 0.0));
}
