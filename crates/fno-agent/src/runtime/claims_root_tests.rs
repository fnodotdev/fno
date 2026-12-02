use super::*;

#[test]
fn root_routing_requires_colon_and_known_prefix() {
    // A bare token equal to a prefix must NOT route globally (partition
    // semantics: a global-id key is always "<prefix>:<id>"): it falls to
    // the repo-space fallback, Python `claims_dir(None)`'s answer, never
    // an error. The spaces root is injected, so no process env is read
    // (the binary's parallel tests race FNO_SPACES_DIR pins).
    let spaces = std::env::temp_dir().join(format!("fno-routing-spaces-{}", std::process::id()));
    let repo = Path::new("/repo");
    let expected = spaces
        .join(crate::paths::space_slug(&crate::paths::worktree_repo_root(
            repo,
        )))
        .join("claims");
    assert_eq!(
        claims_dir_in("node", None, || Ok(repo.to_path_buf()), None, Some(&spaces)).unwrap(),
        expected
    );
    assert_eq!(
        claims_dir_in(
            "walker:/repo/root",
            None,
            || Ok(repo.to_path_buf()),
            None,
            Some(&spaces)
        )
        .unwrap(),
        expected
    );
    // Explicit root always wins.
    let dir = claims_dir("walker:/repo/root", Some(Path::new("/tmp/x"))).unwrap();
    assert_eq!(dir, PathBuf::from("/tmp/x/.fno/claims"));
}
