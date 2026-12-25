// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

#[test]
fn project_local_team_cost_cap_overrides_the_global_cap() {
    let temp = tempfile::tempdir().unwrap();
    let local_dir = temp.path().join(".fno");
    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::write(
        temp.path().join(".fno/config.toml"),
        "[budget.team]\ncost_cap_usd = 10.0\n",
    )
    .unwrap();
    let global = temp.path().join("global.toml");
    std::fs::write(&global, "[budget.team]\ncost_cap_usd = 3.0\n").unwrap();

    let inputs = resolve_review_inputs(temp.path(), None, None, None, Some(&global), None);
    assert_eq!(inputs.settings.team_cost_cap_usd, Some(Ok(10.0)));
    // The person gate rides this declaration (G3 is shrink-only): on a
    // stock install with review.human = always, human_required resolves
    // and the lane lights so the stock-install skip cannot bypass the
    // gate, while lane_configured stays keyed to the login/local lanes
    // (the self-review floor's stock-install predicate reads it).
    std::fs::write(
        temp.path().join(".fno/config.toml"),
        "[review]\nhuman = \"always\"\n",
    )
    .unwrap();
    let inputs = resolve_review_inputs(temp.path(), None, None, None, None, None);
    assert!(inputs.human_required, "always resolves human_required");
    assert!(!inputs.lane_configured);
    assert!(
        crate::pr_status::reviews::review_lane(temp.path(), 0, None),
        "review.human = always is a lane: the stock-install skip cannot bypass the gate"
    );
    // Explicit `ui` gates exactly like `always`: the person approval is
    // owed and the lane lights, while the absent key below keeps the
    // stock install on the no-person-gate side.
    std::fs::write(
        temp.path().join(".fno/config.toml"),
        "[review]\nhuman = \"ui\"\n",
    )
    .unwrap();
    let inputs = resolve_review_inputs(temp.path(), None, None, None, None, None);
    assert!(inputs.human_required, "ui resolves human_required");
    assert!(
        crate::pr_status::reviews::review_lane(temp.path(), 0, None),
        "review.human = ui is a lane: the stock-install skip cannot bypass the gate"
    );
    // And `never` keeps today's lane answer: the same stock install
    // without the key answers identically (the floor arm, not the gate).
    std::fs::write(
        temp.path().join(".fno/config.toml"),
        "[review]\nhuman = \"never\"\n",
    )
    .unwrap();
    let inputs = resolve_review_inputs(temp.path(), None, None, None, None, None);
    assert!(!inputs.human_required);
    let never_lane = crate::pr_status::reviews::review_lane(temp.path(), 0, None);
    std::fs::write(temp.path().join(".fno/config.toml"), "").unwrap();
    let inputs = resolve_review_inputs(temp.path(), None, None, None, None, None);
    assert!(!inputs.human_required);
    assert_eq!(
        never_lane,
        crate::pr_status::reviews::review_lane(temp.path(), 0, None),
        "never keeps today's lane answer on the same stock install"
    );
}

fn git_available() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok()
}

/// Run git in `dir`, panicking with git's own stderr when it fails. Mirrors
/// `paths_tests::git`: a hermetic fixture repo, no ambient config.
fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("git {args:?} in {dir:?} did not run: {e}"));
    assert!(
        out.status.success(),
        "git {args:?} in {dir:?} failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
}

/// The merge-deciding leaves come from the main checkout only, stricter or
/// not: a real worktree `.fno/config.toml` setting a DIFFERENT
/// `review.required_bots` is ignored, while a budget cap set only in that
/// same worktree file still works (the one leaf type that stays
/// worktree-first). This is the fixture `resolve_review_inputs` itself
/// reads from a linked worktree; `pr status`, the merge gate and the stop
/// check all share this one resolver, so proving it here proves the three.
#[test]
fn main_checkout_decides_the_merge_leaves_a_worktree_file_cannot_move() {
    if !git_available() {
        return;
    }
    let base = std::env::temp_dir().join(format!(
        "fno-review-scope-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let main = base.join("main");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["config", "user.email", "t@t"]);
    git(&main, &["config", "user.name", "t"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    std::fs::create_dir_all(main.join(".fno")).unwrap();
    std::fs::write(
        main.join(".fno/config.toml"),
        "[review]\nrequired_bots = [\"alpha\"]\n",
    )
    .unwrap();
    let worktree = base.join("wt");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            worktree.to_str().unwrap(),
            "-b",
            "feat",
        ],
    );
    std::fs::create_dir_all(worktree.join(".fno")).unwrap();
    std::fs::write(
        worktree.join(".fno/config.toml"),
        "[review]\nrequired_bots = [\"beta\"]\n[budget.team]\ncost_cap_usd = 7.5\n",
    )
    .unwrap();
    let global = base.join("global.toml");
    std::fs::write(&global, "").unwrap();

    let inputs = resolve_review_inputs(&worktree, None, None, None, Some(&global), None);
    assert_eq!(
        inputs.settings.required_bots,
        Some(vec!["alpha".to_string()]),
        "the main checkout's required_bots wins over the worktree's own file"
    );
    assert_eq!(
        inputs.settings.team_cost_cap_usd,
        Some(Ok(7.5)),
        "a budget cap set only in the worktree's own file still works"
    );
    std::fs::remove_dir_all(&base).ok();
}
