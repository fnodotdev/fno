// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

/// Build a main checkout + linked worktree, `main_body` as the main
/// checkout's own config and `worktree_body` in the worktree's own file.
/// `None` when git is unavailable, mirroring the skip in `paths.rs`.
fn linked_worktree(name: &str, main_body: &str, worktree_body: &str) -> Option<std::path::PathBuf> {
    fn git(dir: &std::path::Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .ok()?;
    let base = std::env::temp_dir().join(format!(
        "fno-receipt-policy-scope-{}-{name}",
        std::process::id()
    ));
    std::fs::remove_dir_all(&base).ok();
    let main = base.join("main");
    std::fs::create_dir_all(&main).ok()?;
    git(&main, &["init", "-q"]).then_some(())?;
    git(&main, &["config", "user.email", "t@t"]);
    git(&main, &["config", "user.name", "t"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    std::fs::create_dir_all(main.join(".fno")).ok()?;
    std::fs::write(main.join(".fno/config.toml"), main_body).ok()?;
    let linked = base.join("wt");
    git(
        &main,
        &["worktree", "add", "-q", linked.to_str()?, "-b", "feat"],
    )
    .then_some(())?;
    if !worktree_body.is_empty() {
        std::fs::create_dir_all(linked.join(".fno")).ok()?;
        std::fs::write(linked.join(".fno/config.toml"), worktree_body).ok()?;
    }
    Some(linked)
}

/// `config.preflight.required` gates whether a commit may reach CI without
/// the preflight pass, so it is main-checkout-only: a worktree's own
/// `required = false` must not waive what the main checkout requires.
#[test]
fn preflight_required_is_main_checkout_only_from_a_worktree() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior = std::env::var("FNO_CONFIG");
    std::env::remove_var("FNO_CONFIG");
    let Some(linked) = linked_worktree(
        "preflight-required",
        "[preflight]\nrequired = true\n",
        "[preflight]\nrequired = false\n",
    ) else {
        return;
    };
    assert!(
        preflight_required_by_config(&linked),
        "the main checkout's required=true must win over the worktree's false"
    );
    match prior {
        Ok(v) => std::env::set_var("FNO_CONFIG", v),
        Err(_) => std::env::remove_var("FNO_CONFIG"),
    }
}

#[test]
fn generation_starts_at_one_on_empty_journals() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (rc, gen) = {
        let result = next_verification_generation(tmp.path(), &"a".repeat(40));
        match result {
            Ok(n) => (0, n),
            Err(_) => (1, 0),
        }
    };
    assert_eq!(rc, 0);
    assert_eq!(gen, 1);
}

#[test]
fn bad_candidate_sha_refuses() {
    let tmp = tempfile::TempDir::new().unwrap();
    assert!(next_verification_generation(tmp.path(), "zzz").is_err());
}
