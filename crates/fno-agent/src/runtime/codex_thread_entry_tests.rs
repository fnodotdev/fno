use super::git_grant_for_cwd;

#[test]
fn git_grant_is_a_common_dir_path_and_absent_outside_a_repo() {
    let repo = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(repo.path())
        .status()
        .unwrap();
    assert!(status.success());
    let grant = git_grant_for_cwd(repo.path()).unwrap();
    assert!(grant.ends_with("/.git"));

    let outside = tempfile::tempdir().unwrap();
    assert_eq!(git_grant_for_cwd(outside.path()), None);
}
