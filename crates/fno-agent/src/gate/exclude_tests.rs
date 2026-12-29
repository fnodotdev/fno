use super::*;
use std::path::Path;
use std::process::Command;

#[test]
fn fno_patterns_leave_the_users_tree_clean_while_everything_else_still_refuses() {
    let dir = tempfile::tempdir().unwrap();
    // Command::output is disallowed at new call sites; the fixtures run
    // through the crate's bounded read.
    let git = |cwd: &Path, args: &[&str]| {
        let mut cmd = Command::new("git");
        cmd.args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(cwd);
        let out =
            crate::bounded_cmd::output_with_timeout_result(cmd, crate::bounded_cmd::LOCAL_SECS)
                .expect("fixture git failed");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let status = |cwd: &Path| {
        let mut cmd = Command::new("git");
        // Every untracked file by path: the short form folds a directory.
        cmd.args(["status", "--porcelain", "--untracked-files=all"])
            .current_dir(cwd);
        let out =
            crate::bounded_cmd::output_with_timeout_result(cmd, crate::bounded_cmd::LOCAL_SECS)
                .expect("fixture git status failed");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.email", "t@example.com"]);
    git(dir.path(), &["config", "user.name", "t"]);
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(dir.path().join(".fno/config.toml"), "[x]\n").unwrap();
    git(dir.path(), &["add", ".fno/config.toml"]);
    git(dir.path(), &["commit", "-q", "-m", "track fno config"]);
    // The dirty state a user must still see, beside the files fno owns.
    std::fs::write(dir.path().join(".fno/state.json"), "{}\n").unwrap();
    std::fs::create_dir_all(dir.path().join(".claude/worktrees/lost")).unwrap();
    std::fs::write(dir.path().join(".claude/worktrees/lost/note.txt"), "n\n").unwrap();
    ensure(dir.path());
    let clean = status(dir.path());
    assert!(
        !clean.contains(".fno/state.json"),
        "untracked .fno/ must read clean after ensure: {clean}"
    );
    assert!(
        !clean.contains(".claude/worktrees"),
        "untracked .claude/worktrees must read clean after ensure: {clean}"
    );
    // A tracked change under .fno/ is the user's own content; it still lists.
    std::fs::write(dir.path().join(".fno/config.toml"), "[y]\n").unwrap();
    let dirty = status(dir.path());
    assert!(
        dirty.contains(".fno/config.toml"),
        "tracked .fno change must still list: {dirty}"
    );
    // Any other untracked file still lists, so the push refusal keeps working.
    std::fs::write(dir.path().join("README.md"), "r\n").unwrap();
    let listed = status(dir.path());
    assert!(
        listed.contains("README.md"),
        "plain untracked file must still list: {listed}"
    );
    // The patterns anchor to the root: a same-named directory deeper in
    // the tree is the user's own content and still lists.
    std::fs::create_dir_all(dir.path().join("packages/app/.fno")).unwrap();
    std::fs::write(dir.path().join("packages/app/.fno/note.txt"), "n\n").unwrap();
    let nested = status(dir.path());
    assert!(
        nested.contains("packages/app/.fno/note.txt"),
        "a nested same-named .fno/ must still list: {nested}"
    );
    // A linked worktree reads the exclude from the common dir, so fno's
    // own files read clean there too.
    let wt_root = tempfile::tempdir().unwrap();
    let wt = wt_root.path().join("linked");
    git(
        dir.path(),
        &[
            "worktree",
            "add",
            "-q",
            wt.to_str().unwrap(),
            "-b",
            "feature/wt",
        ],
    );
    std::fs::create_dir_all(wt.join(".fno")).unwrap();
    std::fs::write(wt.join(".fno/cache.bin"), "c\n").unwrap();
    let wt_status = status(&wt);
    assert!(
        !wt_status.contains(".fno/cache.bin"),
        "worktree .fno/ must read clean after ensure: {wt_status}"
    );
    // A second pass appends nothing.
    ensure(dir.path());
    let exclude = std::fs::read_to_string(dir.path().join(".git/info/exclude")).unwrap();
    assert_eq!(
        exclude.lines().filter(|l| l.trim() == "/.fno/").count(),
        1,
        "the .fno/ pattern must appear exactly once"
    );
    assert_eq!(
        exclude
            .lines()
            .filter(|l| l.trim() == "/.claude/worktrees/")
            .count(),
        1,
        "the .claude/worktrees/ pattern must appear exactly once"
    );
}
