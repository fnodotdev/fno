use super::*;

#[test]
fn a_stamped_row_reads_back_and_a_stale_or_absent_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let row = json!({"labels": ["paint"], "lines": 150});
    assert!(crate::gh_cache::write_row(
        root,
        KIND,
        &branch_key("o/r", "feature/x"),
        None,
        &row
    ));
    let now = crate::gh_cache::now_secs();
    let got = read_shape(root, "o/r", "feature/x", now).unwrap();
    assert_eq!(got.lines, 150);
    assert_eq!(got.labels, vec!["paint"]);
    assert!(read_shape(root, "o/r", "feature/y", now).is_none());
    assert!(read_shape(root, "o/r", "feature/x", now + TTL_S as f64 + 5.0).is_none());
}
