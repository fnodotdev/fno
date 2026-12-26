// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

/// Build a main checkout + linked worktree, `main_body` as the main
/// checkout's own config and `worktree_body` in the worktree's own file.
/// `None` when git is unavailable, mirroring the skip in `paths.rs`.
fn linked_worktree(name: &str, main_body: &str, worktree_body: &str) -> Option<std::path::PathBuf> {
    fn git(dir: &Path, args: &[&str]) -> bool {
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
        "fno-review-hold-scope-{}-{name}",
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

/// `review.carry_interdiff_lines` waives a review round, so it is
/// main-checkout-only like the other merge-deciding leaves: a worktree's own
/// looser (larger) value must not apply. `hold_ttl_minutes`/`config_leaf`
/// stay worktree-first, unaffected (asserted by `ttl_clamps_into_claim_bounds`
/// elsewhere in this file using the untouched default path).
#[test]
fn carry_interdiff_is_main_checkout_only_from_a_worktree() {
    let Some(linked) = linked_worktree(
        "carry-interdiff",
        "[review]\ncarry_interdiff_lines = 10\n",
        "[review]\ncarry_interdiff_lines = 99999\n",
    ) else {
        return;
    };
    assert_eq!(
        configured_carry_interdiff(&linked),
        10,
        "the main checkout's value must win over the worktree's own"
    );
}

#[test]
fn ttl_clamps_into_claim_bounds() {
    assert_eq!(resolve_ttl_ms(None), 90 * 60_000);
    assert_eq!(resolve_ttl_ms(Some(0.0)), crate::claims::MIN_TTL_MS);
    assert_eq!(resolve_ttl_ms(Some(1.0)), 60_000);
    assert_eq!(resolve_ttl_ms(Some(1_000_000.0)), crate::claims::MAX_TTL_MS);
    assert_eq!(
        resolve_ttl_ms(Some(f64::NAN)),
        DEFAULT_HOLD_TTL_MINUTES * 60_000
    );
}

#[test]
fn flags_json_parses_and_refuses_non_strings() {
    assert_eq!(
        parse_flags_json(r#"["--verify-fixes"]"#),
        Some(vec!["--verify-fixes".to_string()])
    );
    assert_eq!(parse_flags_json(r#"["--verify-fixes", 1]"#), None);
    assert_eq!(parse_flags_json("not json"), None);
}
