use super::*;

#[test]
fn an_old_row_splits_and_a_stamped_row_keeps_its_kind() {
    let mut old = json!({"subject": "fnodotdev/fno#4414"});
    split_into(&mut old);
    assert_eq!(old["subject_pr"], "#4414");
    assert_eq!(old["subject_node"], "");
    let mut stamped = json!({"subject": "x-aaaa", "subject_kind": "topic"});
    split_into(&mut stamped);
    assert_eq!(stamped["subject_text"], "x-aaaa");
}

#[test]
fn cross_fill_fills_both_sides_from_graph_rows() {
    let entries = vec![json!({"id": "x-cccc", "pr_number": 4414})];
    let mut pr_row = json!({"subject": "PR 4414"});
    split_into(&mut pr_row);
    CrossFillIndex::new(&entries).cross_fill(&mut pr_row);
    assert_eq!(pr_row["subject_pr"], "#4414");
    assert_eq!(pr_row["subject_node"], "x-cccc");

    let mut node_row = json!({"subject": "x-cccc"});
    split_into(&mut node_row);
    CrossFillIndex::new(&entries).cross_fill(&mut node_row);
    assert_eq!(node_row["subject_node"], "x-cccc");
    assert_eq!(node_row["subject_pr"], "#4414");
}

#[test]
fn cross_fill_prefers_the_primary_pr_on_a_reverse_lookup() {
    let entries = vec![
        json!({"id": "x-addl", "additional_prs": [{"number": 4414}]}),
        json!({"id": "x-primary", "pr_number": 4414}),
    ];
    let mut row = json!({"subject": "PR 4414"});
    split_into(&mut row);
    CrossFillIndex::new(&entries).cross_fill(&mut row);
    assert_eq!(row["subject_node"], "x-primary");
}

#[test]
fn cross_fill_touches_nothing_it_cannot_resolve() {
    let mut row = json!({"subject": "PR 4414"});
    split_into(&mut row);
    CrossFillIndex::new(&[]).cross_fill(&mut row);
    assert_eq!(row["subject_node"], "");
    assert_eq!(row["subject_pr"], "#4414");

    let entries = vec![json!({"id": "x-cccc", "pr_number": 4414})];
    let mut filled = json!({"subject": "x-cccc"});
    split_into(&mut filled);
    filled["subject_pr"] = json!("#9999");
    CrossFillIndex::new(&entries).cross_fill(&mut filled);
    assert_eq!(filled["subject_pr"], "#9999");
}

#[test]
fn cross_fill_indexed_fill_matches_the_scan_fill() {
    // The scan the index replaced, verbatim as a test-local oracle.
    fn scan_fill(row: &mut Value, entries: &[Value]) {
        let node = row
            .get("subject_node")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let pr = row
            .get("subject_pr")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        match (node.is_empty(), pr.is_empty()) {
            (false, true) => {
                let entry = entries
                    .iter()
                    .find(|e| e.get("id").and_then(Value::as_str) == Some(node.as_str()));
                let number = entry
                    .and_then(|e| e.get("pr_number").and_then(Value::as_i64))
                    .or_else(|| {
                        entry.and_then(|e| e.get("additional_prs")).and_then(|a| {
                            a.as_array().and_then(|rows| {
                                rows.iter()
                                    .find_map(|p| p.get("number").and_then(Value::as_i64))
                            })
                        })
                    });
                if let Some(n) = number {
                    row["subject_pr"] = json!(format!("#{n}"));
                }
            }
            (true, false) => {
                let Ok(n) = pr.trim_start_matches('#').parse::<i64>() else {
                    return;
                };
                let primary = entries
                    .iter()
                    .find(|e| e.get("pr_number").and_then(Value::as_i64) == Some(n));
                let hit = primary.or_else(|| {
                    entries.iter().find(|e| {
                        e.get("additional_prs")
                            .and_then(Value::as_array)
                            .is_some_and(|rows| {
                                rows.iter()
                                    .any(|p| p.get("number").and_then(Value::as_i64) == Some(n))
                            })
                    })
                });
                if let Some(id) = hit.and_then(|e| e.get("id")).and_then(Value::as_str) {
                    row["subject_node"] = json!(id);
                }
            }
            _ => {}
        }
    }
    let entries = vec![
        json!({"id": "x-n1", "pr_number": 10}),
        json!({"id": "x-n2", "additional_prs": [{"number": 11}]}),
        json!({"id": "x-n3", "pr_number": 12, "additional_prs": [{"number": 13}]}),
        json!({"id": "x-n4", "additional_prs": [{"number": 12}]}),
        json!({"id": "x-n5"}),
    ];
    let index = CrossFillIndex::new(&entries);
    for subject in [
        "x-n1", "x-n3", "x-n5", "PR 10", "PR 11", "PR 12", "PR 13", "PR 99", "PR abc", "",
    ] {
        let mut a = json!({"subject": subject});
        split_into(&mut a);
        index.cross_fill(&mut a);
        let mut b = json!({"subject": subject});
        split_into(&mut b);
        scan_fill(&mut b, &entries);
        assert_eq!(a, b, "subject {subject:?}");
    }
}
