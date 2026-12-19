use super::repo_refusal;

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

#[test]
fn a_repo_that_differs_from_the_cwd_repo_is_refused() {
    let tail = argv(&["52", "--repo", "footnote-sh/fno-web"]);
    let refusal = repo_refusal("status", &tail, Some("fnodotdev/fno")).unwrap();
    assert!(refusal.contains("footnote-sh/fno-web"));
    assert!(refusal.contains("fnodotdev/fno"));
}
