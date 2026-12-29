use super::super::fake::{bash, Fake};
use super::super::{judge_with, Ctx};
use super::*;

fn ctx<'a>(dir: &Path, fake: &'a Fake) -> Ctx<'a> {
    Ctx {
        home: dir.join("home"),
        cwd: dir.to_path_buf(),
        probes: fake,
    }
}

fn feature(dir: &Path) -> Fake {
    Fake {
        branch: Some("feature/x".into()),
        stamps: dir.join("stamps"),
        ..Fake::default()
    }
}

#[test]
fn a_push_to_a_protected_branch_is_refused_in_every_spelling() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    for cmd in [
        "git push origin main",
        "cd /tmp && git push origin main",
        "GIT push origin main",
        "git -C /repo push origin main",
        "git push origin feature:main",
        "git push origin +main",
        "git push origin refs/heads/master",
        "git push --force-with-lease=origin/x origin main",
        "git push --all origin",
        "sudo -u me git push origin develop",
        "bash -c \"git push origin main\"",
        "echo 'oops && git push origin main",
    ] {
        let refusal = judge_with(&bash(cmd), &c).unwrap_or_else(|| panic!("allowed: {cmd}"));
        assert!(
            refusal.contains("BLOCKED: Direct push to protected branch"),
            "{cmd}: {refusal}"
        );
        assert!(
            refusal.starts_with("🚫 BLOCKED:") && !refusal.contains(['╔', '║', '╚']),
            "{cmd}: the first line is a plain reason: {refusal}"
        );
    }
    let state = std::fs::read_to_string(state_file(&c.home)).unwrap();
    assert!(state.contains("last_blocked_command"), "{state}");
}

#[test]
fn a_feature_push_and_quoted_prose_are_not_protected_pushes() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = feature(dir.path());
    fake.branch = Some("main".into());
    let c = ctx(dir.path(), &fake);
    for cmd in [
        "git push origin feature/x",
        "git commit -m \"fix: block git push origin main\"",
        "git log --grep \"git push origin main\"",
        "fno backlog idea \"git push origin main\"",
    ] {
        assert_eq!(judge_with(&bash(cmd), &c), None, "{cmd}");
    }
    // From a cwd on main, a bare or remote-only push lands on main.
    assert!(judge_with(&bash("git push"), &c).is_some());
    assert!(judge_with(&bash("git push origin HEAD"), &c).is_some());
}

#[test]
fn no_verify_needs_a_single_use_approval_that_stands_alone() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let cmd = "git commit --no-verify -m x";
    assert!(judge_with(&bash(cmd), &c)
        .unwrap()
        .contains("BLOCKED: --no-verify"));
    std::fs::create_dir_all(&c.home).unwrap();
    std::fs::write(approval_flag(&c.home), b"").unwrap();
    assert_eq!(judge_with(&bash(cmd), &c), None);
    assert!(!approval_flag(&c.home).exists(), "the approval is consumed");
    assert!(judge_with(&bash(cmd), &c).is_some(), "single use");
    // An approval never covers a sibling, a write or a protected push.
    for cmd in [
        "git commit --no-verify -m x && rm -rf /tmp/y",
        "git commit --no-verify -m x > /tmp/log",
        "git commit --no-verify -m \"$(id)\"",
        "git push --no-verify origin main",
    ] {
        std::fs::write(approval_flag(&c.home), b"").unwrap();
        assert!(judge_with(&bash(cmd), &c).is_some(), "{cmd}");
    }
    std::fs::write(approval_flag(&c.home), b"").unwrap();
    assert_eq!(
        judge_with(&bash("git commit --no-verify -m ok 2>&1"), &c),
        None
    );
}

#[test]
fn a_hooks_path_override_is_a_no_verify() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let refusal = judge_with(&bash("git -c core.hooksPath=/dev/null commit -m x"), &c).unwrap();
    assert!(
        refusal.contains("BLOCKED: core.hooksPath override"),
        "{refusal}"
    );
    assert!(judge_with(&bash("git config core.hooksPath /tmp/h"), &c).is_some());
    assert_eq!(
        judge_with(&bash("git config --get core.hooksPath"), &c),
        None
    );
}

#[test]
fn the_debounce_warns_on_a_fresh_push_and_an_actions_run_and_never_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = feature(dir.path());
    let cmd = "git push origin feature/x";
    // The first push stamps; a second inside the window proceeds with a
    // notice, never a refusal.
    assert_eq!(
        super::super::judge_with(&bash(cmd), &ctx(dir.path(), &fake)),
        None
    );
    match super::super::judge_verdict(&bash(cmd), &ctx(dir.path(), &fake)) {
        super::super::Verdict::Warn(notice) => {
            assert!(notice.contains("pushed 0s ago"), "{notice}");
            assert!(notice.contains("push proceeds"), "{notice}");
        }
        other => panic!("expected a notice, got {other:?}"),
    }
    std::fs::remove_dir_all(dir.path().join("stamps")).unwrap();
    fake.in_flight = Some(json!({"in_flight": true, "check": "rust", "job": "77", "head": "abc"}));
    match super::super::judge_verdict(&bash(cmd), &ctx(dir.path(), &fake)) {
        super::super::Verdict::Warn(notice) => {
            assert!(
                notice.contains("check 'rust' (job 77, head abc)"),
                "{notice}"
            );
        }
        other => panic!("expected a notice, got {other:?}"),
    }
    // A local run with no GitHub job never notices at all.
    std::fs::remove_dir_all(dir.path().join("stamps")).ok();
    fake.in_flight =
        Some(json!({"in_flight": true, "check": "evals/gate", "job": null, "head": "abc"}));
    match super::super::judge_verdict(&bash(cmd), &ctx(dir.path(), &fake)) {
        super::super::Verdict::Allow => {}
        other => panic!("expected an allow, got {other:?}"),
    }
}

#[test]
fn a_stale_index_lock_is_named_on_an_index_write_and_never_outranks_a_refusal() {
    use super::super::{judge_verdict, Verdict};
    let dir = tempfile::tempdir().unwrap();
    let mut fake = feature(dir.path());
    fake.stale_lock = Some(dir.path().join("index.lock"));
    let c = ctx(dir.path(), &fake);
    match judge_verdict(&bash("git commit -m x"), &c) {
        Verdict::Warn(n) => {
            assert!(
                n.contains("index.lock") && n.contains("lsof") && n.contains("daemon"),
                "{n}"
            );
            assert!(!n.contains("rm '"), "unguarded removal advice: {n}");
        }
        v => panic!("no notice: {v:?}"),
    }
    assert!(matches!(
        judge_verdict(&bash("git status"), &c),
        Verdict::Allow
    ));
    assert!(matches!(
        judge_verdict(&bash("git commit --no-verify -m x"), &c),
        Verdict::Block(_)
    ));
    fake_clear_check(dir.path());
}

fn fake_clear_check(dir: &Path) {
    use super::super::{judge_verdict, Verdict};
    let fake = feature(dir);
    let c = ctx(dir, &fake);
    assert!(matches!(
        judge_verdict(&bash("git commit -m x"), &c),
        Verdict::Allow
    ));
}
