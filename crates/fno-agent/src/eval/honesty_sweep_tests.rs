use super::*;

fn row(id: &str, fields: &[(&str, &str)]) -> Row {
    Row {
        id: id.to_string(),
        fields: fields
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    }
}

#[test]
fn table_guard_no_capability_field_is_uniform() {
    let rows = rows_from_toml(crate::harness_capabilities::CAPABILITY_TOML).expect("canon table");
    let report = sweep(&rows, None);
    // Floor, not an exact pin: harness rows are added over time (omp, muse),
    // and only a shrink below the rows this guard shipped against is a defect.
    assert!(rows.len() >= 11, "rows={}", rows.len());
    assert!(report.fields > 30, "fields={}", report.fields);
    let uniform: Vec<_> = report
        .uniform
        .iter()
        .filter(|(field, _)| !UNIFORM_BY_MEASUREMENT.iter().any(|(f, _)| f == field))
        .collect();
    assert!(uniform.is_empty(), "uniform: {uniform:?}");
}

#[test]
fn named_pairs_match_exported_definitions_only() {
    let sources = vec![(
        "crates/x/src/a.rs".to_string(),
        "pub fn codex_attach_argv() {}\nfn codex_attach_argv() {}\n".to_string(),
    )];
    let rows = vec![
        row(
            "codex",
            &[
                ("interactive_attach.kind", "\"unsupported\""),
                ("resume", "\"flag\""),
            ],
        ),
        row(
            "claude",
            &[
                ("interactive_attach.kind", "\"keystrokes\""),
                ("resume", "\"flag\""),
            ],
        ),
    ];
    let report = sweep(&rows, Some(&sources));
    assert_eq!(
        report.named_pairs.len(),
        1,
        "pairs: {:?}",
        report.named_pairs
    );
    let pair = &report.named_pairs[0];
    assert_eq!(pair["row"], "codex");
    assert_eq!(pair["hits"].as_array().unwrap().len(), 1);
    let hits = serde_json::to_string(&pair["hits"]).unwrap();
    assert!(hits.contains("pub fn codex_attach_argv"), "hits: {hits}");
    assert!(
        !hits.contains(":2: fn codex_attach_argv"),
        "private fn must not match: {hits}"
    );
}
