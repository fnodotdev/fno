use super::*;

fn fm(pairs: &[(&str, Value)]) -> Map<String, Value> {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v.clone());
    }
    m
}

#[test]
fn the_difficulty_gate_refuses_only_post_gate_bandless_plans() {
    let mut base = fm(&[
        ("node", json!("x-1234abcd")),
        ("status", json!("ready")),
        ("created", json!("2026-08-26")),
    ]);
    assert_eq!(difficulty_gate_error(&base, true), None);
    *base.get_mut("created").unwrap() = json!("2026-08-27");
    let err = difficulty_gate_error(&base, true).unwrap();
    assert!(err.starts_with("difficulty is required for plans created after 2026-08-26"));
    base.insert("difficulty".into(), json!("Medium"));
    assert_eq!(difficulty_gate_error(&base, true), None);
    // The authoring scope defers an undatable plan; minting refuses it.
    let mut undatable = base.clone();
    undatable.remove("created");
    assert!(difficulty_gate_error(&undatable, false).is_none());
    assert!(difficulty_gate_error(&undatable, true)
        .unwrap()
        .starts_with("cannot read created: absent"));
    // An impossible calendar date is an undatable one: the minting
    // scope refuses it instead of honoring a pre-gate reading.
    let mut impossible = base.clone();
    impossible.insert("created".into(), json!("2026-02-31"));
    assert!(difficulty_gate_error(&impossible, true)
        .unwrap()
        .starts_with("cannot read created: '2026-02-31'"));
    assert_eq!(difficulty_gate_error(&impossible, false), None);
}

#[test]
fn the_model_refuses_the_missing_core_and_a_bare_number_created() {
    let errors = validate_frontmatter(&Map::new());
    let fields: Vec<&str> = errors
        .iter()
        .map(|e| e["field"].as_str().unwrap())
        .collect();
    assert!(fields.contains(&"node"));
    assert!(fields.contains(&"status"));
    assert!(fields.contains(&"created"));
    let errors = validate_frontmatter(&fm(&[
        ("node", json!("x-1234abcd")),
        ("status", json!("ready")),
        ("created", json!(20260827)),
    ]));
    assert!(errors
        .iter()
        .any(|e| e["message"]
            == "Value error, created must be a date (YYYY-MM-DD), not a bare number"));
    // A garbage time tail refuses: pydantic parsed the datetime, so a
    // value like this was never a valid created.
    let errors = validate_frontmatter(&fm(&[
        ("node", json!("x-1234abcd")),
        ("status", json!("ready")),
        ("created", json!("2026-08-20Tnot-a-time")),
    ]));
    assert!(errors
        .iter()
        .any(|e| e["field"] == "created" && e["message"] == "Input should be a valid date"));
}
