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
        "fno-review-policy-scope-{}-{name}",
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

/// `review.cross_model.enabled` decides whether a cross-model peer review
/// may stand in for a review obligation, so it is main-checkout-only: a
/// worktree's own `enabled = false` must not disarm what the main checkout
/// turned on.
#[test]
fn cross_model_enabled_is_main_checkout_only_from_a_worktree() {
    let Some(linked) = linked_worktree(
        "cross-model-scope",
        "[review]\n[review.cross_model]\nenabled = true\n",
        "[review]\n[review.cross_model]\nenabled = false\n",
    ) else {
        return;
    };
    assert!(
        cross_model_enabled(&linked),
        "the main checkout's enabled=true must win over the worktree's false"
    );
}

/// A malformed (readable but unparseable) main-checkout config still fails
/// open to `true` (this reader's documented fail-open stance), from a
/// worktree, same as before this scoped the candidates down to
/// main-checkout + global.
#[test]
fn cross_model_enabled_fails_open_on_a_malformed_main_checkout() {
    let Some(linked) = linked_worktree("cross-model-malformed", "[review\nnot valid\n", "") else {
        return;
    };
    assert!(cross_model_enabled(&linked));
}
