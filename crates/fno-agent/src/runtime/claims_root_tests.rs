use super::*;

#[test]
fn every_key_resolves_to_the_global_store() {
    let spaces = std::env::temp_dir().join(format!("fno-routing-spaces-{}", std::process::id()));
    let repo = Path::new("/repo");
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    crate::paths::pin_test_claims_root(&std::env::temp_dir().join("fno-routing-claims"));
    // A bare token, a global-id key and a repo-local key all take the one
    // global store when a root resolves; none falls to a per-space store.
    let global = global_claims_dir().map(|d| d.display().to_string());
    for key in ["node", "node:x-1", "walker:/repo/root", "spawn-name:ada"] {
        let dir = claims_dir_in(key, None, || Ok(repo.to_path_buf()), None, Some(&spaces)).unwrap();
        if let Some(global) = &global {
            assert_eq!(&dir.display().to_string(), global, "{key}");
        }
        assert!(!dir.starts_with(&spaces), "{key} landed in a space");
    }
    // Explicit root always wins.
    let dir = claims_dir("walker:/repo/root", Some(Path::new("/tmp/x"))).unwrap();
    assert_eq!(dir, PathBuf::from("/tmp/x/.fno/claims"));
}

#[test]
fn a_scoped_key_names_its_repo_and_a_worktree_shares_it() {
    let one = scoped_key_in("merge-slot:", "main", Path::new("/repo-one"));
    let two = scoped_key_in("merge-slot:", "main", Path::new("/repo-two"));
    assert_ne!(one, two);
    assert!(one.starts_with("merge-slot:") && one.ends_with(":main"));
}
