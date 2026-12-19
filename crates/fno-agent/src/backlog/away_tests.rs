use super::*;

#[test]
fn report_keeps_window_rows_and_the_exact_ask() {
    let at = |raw: &str| DateTime::parse_from_rfc3339(raw).unwrap();
    let entries = vec![
        json!({"id":"x-1","title":"in","completed_at":"2026-11-26T03:00:00Z","pr_number":7,"pr_url":"u","merge_status":"merged"}),
        json!({"id":"x-2","title":"old","completed_at":"2026-11-20T03:00:00Z","pr_number":6}),
        json!({"id":"x-3","title":"begun","status":"in_progress","sessions":[{"started_at":"2026-11-26T04:00:00Z"}]}),
    ];
    let ask = Question {
        id: "q-1".into(),
        ask: Some("run fno do pr merge 9".into()),
        ..Question::default()
    };
    let decisions = r#"{"type":"operator_decision","ts":"2026-11-26T05:00:00Z","data":{"decision_id":"D1","subject":"x-1","decision":"ship"}}"#;
    let out = fold_away(
        &entries,
        decisions,
        &[ask],
        at("2026-11-26T00:00:00Z"),
        at("2026-11-26T09:00:00Z"),
    );
    assert_eq!(
        out.pointer("/merged")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(out.pointer("/closed/0/node"), Some(&json!("x-1")));
    assert_eq!(out.pointer("/started/0/node"), Some(&json!("x-3")));
    assert_eq!(out.pointer("/rulings/0/id"), Some(&json!("D1")));
    assert_eq!(
        out.pointer("/waiting/0/action"),
        Some(&json!("run fno do pr merge 9"))
    );
}

#[test]
fn lead_territory_scopes_by_project_and_epic_descendants() {
    let members = HashSet::from(["x-epic".to_string(), "fnh".to_string()]);
    let entries = vec![
        json!({"id":"x-epic","children":["x-child1","x-child2"]}),
        json!({"id":"x-child1","project":"fno","children":["x-grand"]}),
        json!({"id":"x-grand","project":"fno"}),
        json!({"id":"x-out","project":"fno"}),
        json!({"id":"x-p","project":"fnh"}),
    ];
    let territory = lead_territory(&members, &entries);
    assert!(territory.holds_row(&entries[0]));
    assert!(territory.holds_row(&entries[1]));
    assert!(territory.holds_row(&entries[2]));
    assert!(!territory.holds_row(&entries[3]));
    assert!(territory.holds_row(&entries[4]));
}

#[test]
fn scope_away_inputs_keeps_member_rows_and_passes_unresolvable_refs() {
    let members = HashSet::from(["fnh".to_string()]);
    let mut entries = vec![
        json!({"id":"x-1","project":"fnh","children":[]}),
        json!({"id":"x-2","project":"fno"}),
    ];
    let mut asks = vec![
        Question {
            id: "q-in".into(),
            node: Some("x-1".into()),
            ..Question::default()
        },
        Question {
            id: "q-out".into(),
            node: Some("x-2".into()),
            ..Question::default()
        },
        Question {
            id: "q-none".into(),
            node: None,
            ..Question::default()
        },
    ];
    let mut decisions =
        "{\"subject\":\"x-1\"}\n{\"subject\":\"x-2\"}\n{\"subject\":\"release:crate-restart\"}"
            .to_string();
    let territory = lead_territory(&members, &entries);
    scope_away_inputs(&mut entries, &mut asks, &mut decisions, &territory);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["id"], json!("x-1"));
    assert_eq!(asks.len(), 2);
    assert_eq!(asks[1].id, "q-none");
    assert_eq!(decisions.lines().count(), 2);
    assert!(decisions.contains("release:crate-restart"));
}

#[test]
fn render_names_the_lead_in_the_header_and_stays_byte_identical_without() {
    let with = render(&json!({"window":{"from":"F","to":"T"},"away":{"lead":"rebecca"}}));
    assert!(with.starts_with("# Away report for rebecca: F to T"));
    let without = render(&json!({"window":{"from":"F","to":"T"},"away":{}}));
    assert!(without.starts_with("# Away report: F to T"));
}

#[test]
fn lead_territory_of_no_members_holds_nothing() {
    let territory = lead_territory(&HashSet::new(), &[]);
    assert!(!territory.holds_row(&json!({"id":"x-1","project":"fnh"})));
    assert!(territory.holds_ref(&HashMap::new(), Some("x-1")));
}
