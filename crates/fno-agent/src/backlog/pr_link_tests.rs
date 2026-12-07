use super::*;

#[test]
fn slug_resolves_from_a_linked_worktree_with_a_gitfile_pointer() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("main");
    let linked = tmp.path().join("linked");
    let git = |dir: &std::path::Path, args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?} failed");
    };
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q"]);
    git(
        &main,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/fnodotdev/fno.git",
        ],
    );
    git(
        &main,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
    git(&main, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    assert!(linked.join(".git").is_file());
    assert_eq!(
        resolve_current_repo_slug(linked.to_str()).as_deref(),
        Some("fnodotdev/fno")
    );
}

#[test]
fn alias_map_and_comparison_treat_old_and_new_as_one_repo() {
    let mut aliases = BTreeMap::new();
    aliases.insert("bllshttng/fno".to_string(), "fnodotdev/fno".to_string());
    assert!(same_repo_slug("bllshttng/fno", "fnodotdev/fno", &aliases));
    assert!(same_repo_slug("Bllshttng/FNO", "fnodotdev/fno", &aliases));
    assert!(!same_repo_slug(
        "fnodotdev/fno",
        "bllshttng/other",
        &aliases
    ));
}

#[test]
fn a_moved_repo_url_is_stored_under_its_new_slug() {
    let aliases = BTreeMap::from([(
        "fnodotdev/fno-web".to_string(),
        "footnote-sh/fno-web".to_string(),
    )]);
    assert_eq!(
        canonical_pr_url("https://github.com/fnodotdev/fno-web/pull/278", &aliases),
        "https://github.com/footnote-sh/fno-web/pull/278"
    );
    let live = "https://github.com/fnodotdev/fno/pull/9";
    assert_eq!(canonical_pr_url(live, &aliases), live);
    assert_eq!(canonical_pr_url("not a url", &aliases), "not a url");
}

#[test]
fn gh_fallback_is_barred_when_the_origin_read_itself_failed() {
    assert!(origin_read_allows_gh_fallback(0));
    assert!(origin_read_allows_gh_fallback(2));
    assert!(!origin_read_allows_gh_fallback(128));
    assert!(!origin_read_allows_gh_fallback(127));
    assert!(!origin_read_allows_gh_fallback(75));
}
