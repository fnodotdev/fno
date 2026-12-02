use super::*;
use serde_json::json;

fn run(row: Value, facts: &[(&str, &str)]) -> bool {
    let mut fact = |k: &str| {
        let have: Vec<String> = facts
            .iter()
            .filter(|(key, _)| *key == k)
            .map(|(_, v)| v.to_string())
            .collect();
        (!have.is_empty()).then_some(have)
    };
    filters_match_with(&row, &mut fact)
}

#[test]
fn every_filter_must_match_and_the_not_form_excludes() {
    let row =
        json!({"filters": {"harness": "codex", "not_model": "glm-5.3-flash", "priority": "p0,p1"}});
    let ok = [
        ("harness", "codex"),
        ("model", "gpt-6.1-sol"),
        ("priority", "p1"),
    ];
    assert!(run(row.clone(), &ok));
    assert!(!run(
        row.clone(),
        &[
            ("harness", "claude"),
            ("model", "gpt-6.1-sol"),
            ("priority", "p1")
        ]
    ));
    assert!(!run(
        row.clone(),
        &[
            ("harness", "codex"),
            ("model", "glm-5.3-flash"),
            ("priority", "p1")
        ]
    ));
    assert!(!run(
        row,
        &[
            ("harness", "codex"),
            ("model", "gpt-6.1-sol"),
            ("priority", "p2")
        ]
    ));
    let names = json!({"filters": {"role": "lead", "not_lead": "rowan"}});
    assert!(run(
        names.clone(),
        &[("role", "lead"), ("role", "ab12cd34"), ("lead", "mina")]
    ));
    assert!(!run(
        names.clone(),
        &[("role", "worker"), ("role", "ab12cd34")]
    ));
    assert!(!run(
        names,
        &[("role", "lead"), ("lead", "rowan"), ("lead", "ef56ab78")]
    ));
    let branch = json!({"filters": {"branch": "release/*"}});
    assert!(run(branch.clone(), &[("branch", "release/0.4.5")]));
    assert!(!run(branch, &[("branch", "feature/x")]));
}

#[test]
fn a_missing_fact_and_a_missing_filter_both_pass() {
    let row = json!({"filters": {"epic": "x-aaaa", "not_provider": "zai"}});
    assert!(run(row, &[]));
    assert!(run(json!({}), &[("epic", "x-bbbb")]));
}

// The doc hand-enumerates SOURCED_KEYS and drifted once (type shipped 2026-11-14,
// the list missed it until 2026-11-26). This is the parity guard.
#[test]
fn the_decision_doc_names_every_sourced_filter_key() {
    let doc = include_str!("../../../../docs/architecture/decision-record.md");
    for (key, _) in SOURCED_KEYS {
        assert!(
            doc.contains(&format!("`{key}`")),
            "docs/architecture/decision-record.md is missing the `{key}` filter key"
        );
    }
}
