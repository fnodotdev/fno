use super::*;

fn rows_from_jsonl(lines: &[Value]) -> Vec<Row> {
    let mut f = tempfile::NamedTempFile::new().unwrap();
    for v in lines {
        use std::io::Write as _;
        writeln!(f, "{v}").unwrap();
    }
    crate::evals_trend::read_rows(f.path().to_str().unwrap(), None, None)
}

#[test]
fn an_aa_with_under_five_paired_tasks_reads_preregistered() {
    // Four tasks, each graded once at repeats 0 and 1: one pairing
    // short of the floor, so the block must fall back and say so.
    let mut lines = Vec::new();
    for i in 0..4 {
        for rep in 0..2 {
            lines.push(json!({
                "task_id": format!("t{i}"), "tier": "capability", "pass": i % 2 == 0,
                "status": "graded", "experiment_id": "aa", "repeat_index": rep,
            }));
        }
    }
    let rows = rows_from_jsonl(&lines);
    let refs: Vec<&Row> = rows.iter().collect();
    let tasks: BTreeSet<String> = (0..4).map(|i| format!("t{i}")).collect();
    assert!(matches!(
        aa_floor(&refs, &tasks, 3),
        Err(AaSkip::TooFewTasks)
    ));
    let mut a = BTreeMap::new();
    let mut b = BTreeMap::new();
    for i in 0..4 {
        let (g, p) = if i % 2 == 0 { (3, 3) } else { (3, 1) };
        a.insert(format!("t{i}"), (g, p));
        b.insert(format!("t{i}"), (g, if i % 2 == 0 { 3 } else { 2 }));
    }
    let p = paired(&a, &b);
    let block = power_block(&p, &mut Rng(SEED), None, Some(AaSkip::TooFewTasks));
    assert_eq!(block["noise_source"], "preregistered", "{block}");
    assert_eq!(block["aa"], Value::Null, "{block}");
    assert_eq!(block["aa_skipped"], "too_few_tasks", "{block}");
}
