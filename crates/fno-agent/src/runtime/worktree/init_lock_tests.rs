// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn repo_with_worktree(tag: &str) -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!("fno-init-lock-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    );
    let wt = base.join("wt");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "f", &wt.to_string_lossy()],
    );
    (repo, wt)
}

#[test]
fn releases_a_stale_init_lock_so_remove_works_and_keeps_other_locks() {
    let (repo, wt) = repo_with_worktree("stale");
    let admin = admin_dir(&repo, &wt).expect("admin dir");

    std::fs::write(admin.join("locked"), "initializing").unwrap();
    assert!(!release(&repo, &wt, STALE_AFTER), "a young lock stays");
    assert!(admin.join("locked").exists());
    assert!(
        release(&repo, &wt, Duration::ZERO),
        "setup releases its own"
    );
    assert!(!admin.join("locked").exists());

    std::fs::write(admin.join("locked"), "on purpose").unwrap();
    assert!(!release(&repo, &wt, Duration::ZERO), "foreign lock stays");
    assert!(admin.join("locked").exists());
    std::fs::remove_file(admin.join("locked")).unwrap();

    std::fs::write(admin.join("locked"), "initializing").unwrap();
    release(&repo, &wt, Duration::ZERO);
    git(
        &repo,
        &["worktree", "remove", "--force", &wt.to_string_lossy()],
    );
    let _ = std::fs::remove_dir_all(repo.parent().unwrap());
}
