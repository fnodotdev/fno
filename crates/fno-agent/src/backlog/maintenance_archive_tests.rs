use super::*;
use chrono::TimeZone;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 7, 8, 0, 0, 0).unwrap()
}

fn old(days: i64) -> String {
    (now() - chrono::Duration::days(days)).to_rfc3339()
}

fn ids(rows: &[Value], idx: &[usize]) -> Vec<String> {
    idx.iter()
        .map(|i| rows[*i]["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn hard_edges_hold_their_targets_and_soft_edges_do_not() {
    for edge in ["blocked_by", "parent", "supersedes"] {
        let open = match edge {
            "parent" => json!({"id": "x-open", "plan_path": "p", "parent": "x-hard"}),
            key => json!({"id": "x-open", "plan_path": "p", key: ["x-hard"]}),
        };
        let rows = vec![json!({"id": "x-hard", "completed_at": old(40)}), open];
        let split = partition(&rows, 30, now());
        assert!(split.to_archive.is_empty(), "{edge} must guard its target");
        assert_eq!(split.skipped, [(0, "referenced-by-open-node")]);
    }
    let rows = vec![
        json!({"id": "x-softrel", "completed_at": old(40)}),
        json!({"id": "x-softorg", "completed_at": old(40)}),
        json!({"id": "x-open", "plan_path": "p", "related": ["x-softrel"], "source_node_id": "x-softorg"}),
    ];
    let split = partition(&rows, 30, now());
    assert_eq!(ids(&rows, &split.to_archive), ["x-softrel", "x-softorg"]);
    assert!(split.skipped.is_empty());
}

#[test]
fn a_superseded_row_sweeps_at_any_age_unless_an_open_node_names_it() {
    let rows = vec![
        json!({"id": "x-sup", "status": "superseded", "superseded_by": "x-done", "updated": old(1)}),
        json!({"id": "x-done", "status": "done", "completed_at": old(1)}),
        json!({"id": "x-held", "status": "superseded", "updated": old(1)}),
        json!({"id": "x-open", "plan_path": "p", "supersedes": ["x-held"]}),
    ];
    let split = partition(&rows, 30, now());
    assert_eq!(ids(&rows, &split.to_archive), ["x-sup"]);
    assert_eq!(
        split.skipped,
        [(1, "too-recent"), (2, "referenced-by-open-node")]
    );
}
