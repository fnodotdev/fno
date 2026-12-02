use super::*;

fn law(id: &str, scope: Option<&str>) -> Value {
    let mut row = serde_json::json!({
        "decision_id": id,
        "subject": "topic",
        "decision": "Ruling.",
        "_event_type": "operator_decision",
        "authority_source": "operator",
    });
    if let Some(scope) = scope {
        if let Some(map) = row.as_object_mut() {
            map.insert("scope".into(), serde_json::json!(scope));
        }
    }
    row
}

#[test]
fn a_foreign_project_row_hides_and_the_count_names_it() {
    let mut index = Index {
        rows: vec![
            law("d-1", Some("global")),
            law("d-2", Some("project:demo")),
            law("d-3", Some("project:etl")),
            law("d-4", None),
        ],
        damaged: 0,
    };
    let hidden = retain_in_scope(&mut index, Some("demo"));
    let kept: Vec<&str> = index
        .rows
        .iter()
        .map(|r| r.get("decision_id").and_then(Value::as_str).unwrap_or(""))
        .collect();
    // d-4 carries no scope, so it reads project:fno and hides here too.
    assert_eq!(kept, vec!["d-1", "d-2"]);
    assert_eq!(hidden, 2);
}
