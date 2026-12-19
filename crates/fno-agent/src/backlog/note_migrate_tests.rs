use super::*;

#[test]
fn the_short_json_spelling_parses_like_the_long_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(&graph, &[]).unwrap();
    let base = vec![
        "inventory".to_string(),
        "--graph".to_string(),
        graph.display().to_string(),
    ];
    assert_eq!(run_notes(&base), 0);
    let mut short = base.clone();
    short.insert(0, "-J".to_string());
    assert_eq!(run_notes(&short), 0);
    // An unknown flag still refuses with usage.
    let mut bogus = base.clone();
    bogus.insert(0, "--bogus".to_string());
    assert_eq!(run_notes(&bogus), 2);
}
