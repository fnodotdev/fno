use super::super::fake::{bash, Fake};
use super::super::{judge_with, push_probe_dir, Ctx};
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
    let mut fake = feature(dir.path());
    fake.branches = vec![(PathBuf::from("/mainrepo"), Some("main".into()))];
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
        "cd $x && git push origin main",
        "cd /task && git -C /mainrepo push origin HEAD",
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
fn the_fallback_branch_read_follows_the_folder_the_push_runs_in() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = feature(dir.path());
    // The work folder sits on main; the task folder runs its own branch; a
    // second repo sits on main; one folder has no checkout to read.
    fake.branch = Some("main".into());
    let task = dir.path().join("task");
    let other = dir.path().join("other-on-main");
    let ghost = dir.path().join("ghost");
    fake.branches = vec![
        (task.clone(), Some("feature/first".into())),
        (other.clone(), Some("main".into())),
        (ghost.clone(), None),
    ];
    let c = ctx(dir.path(), &fake);

    // A plain leading cd or a literal -C names the folder the push runs in,
    // so a task folder on its own branch pushes without a refusal.
    for cmd in [
        format!("cd {} && git push origin HEAD", task.display()),
        format!("cd {} && git push", task.display()),
        "cd ./task && git push origin HEAD".to_string(),
        format!("git -C {} push origin HEAD", task.display()),
        "git -C task push origin HEAD".to_string(),
    ] {
        assert_eq!(judge_with(&bash(&cmd), &c), None, "{}", cmd);
    }

    // The payload's work folder itself on its own branch reads the same way
    // when it is the folder the guard holds.
    let c_task = ctx(&task, &fake);
    assert_eq!(judge_with(&bash("git push"), &c_task), None);

    // Every push that lands on main or master stays refused: the named
    // folder, the work folder, or a stated folder whose branch read fails.
    for cmd in [
        "git push origin main".to_string(),
        format!("git -C {} push origin HEAD", other.display()),
        format!(
            "cd {} && git -C {} push origin HEAD",
            task.display(),
            other.display()
        ),
        format!("cd {} && git push", ghost.display()),
        "cd $x && git push".to_string(),
        format!(
            "cd {} && git push && git -C {} push origin HEAD",
            task.display(),
            other.display()
        ),
        // A separator that breaks the cd's reach, a subshell, a git global
        // or env assignment that moves the repo, and a pushd each leave the
        // folder the push runs in uncertain, so the fallback reads the work
        // folder, and the work folder is on main.
        format!("cd {} | git push", task.display()),
        format!("(cd {}) && git push", task.display()),
        format!("git --git-dir={}/.git push", other.display()),
        format!("GIT_DIR={}/.git git push", other.display()),
        format!("pushd {} && git push", task.display()),
        // A command between the cd and the push can move git: the
        // allowlist returns None and the fallback reads the work folder.
        format!(
            "cd {} && export GIT_DIR={}/.git && git push",
            task.display(),
            other.display()
        ),
        // A bare relative cd target follows CDPATH in bash and can land in
        // another tree, so it stays uncertain too.
        "cd task && git push origin HEAD".to_string(),
        // A git call that is not the push can move the branch in the
        // stated folder before the push runs: the checkout flips task to
        // main, and the push from task then sends main.
        format!("cd {} && git checkout main && git push", task.display()),
    ] {
        let refusal = judge_with(&bash(&cmd), &c).unwrap_or_else(|| panic!("allowed: {cmd}"));
        assert!(
            refusal.contains("BLOCKED: Direct push to protected branch"),
            "{cmd}: {refusal}"
        );
    }
}

#[test]
fn the_walker_names_only_a_plainly_stated_folder() {
    let base = PathBuf::from("/work");
    // One plain leading cd or one literal -C names the folder, absolute or
    // ./-prefixed; after a cd a relative -C joins the folder the cd left. A
    // bare push is certain too: it runs in the work folder.
    for (cmd, want) in [
        ("cd /task && git push", Some(PathBuf::from("/task"))),
        ("git -C /r push origin HEAD", Some(PathBuf::from("/r"))),
        ("cd ./task && git push", Some(PathBuf::from("/work/task"))),
        (
            "git -C task push origin HEAD",
            Some(PathBuf::from("/work/task")),
        ),
        ("cd /a && git -C rel push", Some(PathBuf::from("/a/rel"))),
        ("git push", Some(PathBuf::from("/work"))),
    ] {
        assert_eq!(push_probe_dir(cmd, &base), want, "{cmd}");
    }
    // A variable, a substitution, two cds, two -Cs, pushes naming different
    // folders, a bare or flagged cd, a bare relative cd target (CDPATH), a
    // command that is neither the cd nor a git call, and a git call that is
    // no push (it can move the branch before the push runs) leave the
    // folder uncertain: None keeps the work folder.
    for cmd in [
        "cd $x && git push",
        "cd /a && echo $(git push)",
        "cd /a && cd /b && git push",
        "git -C /a -C /b push",
        "cd /a && git push && git -C /b push",
        "cd",
        "cd -L x && git push",
        "cd /a && git status",
        "cd task && git push",
        "cd /a && export GIT_DIR=/b/.git && git push",
    ] {
        assert_eq!(push_probe_dir(cmd, &base), None, "{cmd}");
    }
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
