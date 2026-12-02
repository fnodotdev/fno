use super::*;

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

#[test]
fn only_pulls_files_argv_is_memoized() {
    assert!(files_key(&argv(&[
        "api",
        "repos/o/r/pulls/9/files?per_page=100&page=1",
    ])));
    assert!(files_key(&argv(&[
        "api",
        "--paginate",
        "repos/o/r/pulls/9/files"
    ])));
    assert!(files_key(&argv(&[
        "api",
        "repos/{owner}/{repo}/pulls/9/files",
    ])));
    assert!(!files_key(&argv(&[
        "api",
        "/repos/{owner}/{repo}/pulls/9/reviews?per_page=100",
    ])));
    assert!(!files_key(&argv(&["pr", "view", "9"])));
}

#[test]
fn failed_reads_store_nothing_and_hits_need_a_remember() {
    let args = argv(&["api", "repos/o/r/pulls/9/files"]);
    assert_eq!(answer(&args), None, "empty memo answers None");
    remember(&args, (false, "boom".into()));
    assert_eq!(answer(&args), None, "a failed read stores nothing");
    remember(&args, (true, "rows".into()));
    assert_eq!(answer(&args), Some((true, "rows".to_string())));
}
