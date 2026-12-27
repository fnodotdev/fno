// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

/// The git binary as an absolute path, resolved once. Other tests in
/// this process mutate PATH concurrently, so a by-name spawn can lose
/// the race and die with ENOENT; two CI runs each lost one random
/// pr_rebase test that way before this resolved up front.
fn git_exe() -> String {
    use std::sync::OnceLock;
    static GIT: OnceLock<String> = OnceLock::new();
    GIT.get_or_init(|| {
        let path = std::env::var_os("PATH").unwrap_or_default();
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("git");
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
        "git".to_string()
    })
    .clone()
}

/// Run git in `cwd`, asserting success, returning stdout.
fn git(cwd: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new(git_exe())
        .args(args)
        .current_dir(cwd)
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A work repo whose `origin` is a local bare remote with a main branch.
/// `.fno/` is ignored so a test's project config never dirties the tree.
fn init_repo_with_origin(tmp: &Path) -> PathBuf {
    let bare = tmp.join("origin.git");
    git(
        tmp,
        &["init", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    let work = tmp.join("work");
    git(tmp, &["init", "-b", "main", work.to_str().unwrap()]);
    git(&work, &["config", "user.email", "t@t.t"]);
    git(&work, &["config", "user.name", "t"]);
    // A global core.hooksPath on a dev machine injects a pre-push guard
    // into every fresh repo, refusing the setup push. Point the test
    // repos' hooks at /dev/null; CI is clean either way.
    git(&work, &["config", "core.hooksPath", "/dev/null"]);
    std::fs::write(work.join(".gitignore"), ".fno/\n").unwrap();
    std::fs::write(work.join("base.txt"), "base\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-m", "init"]);
    git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&work, &["push", "-u", "origin", "main"]);
    work
}

/// Build a feature branch that conflicts with an advanced origin/main.
fn make_conflict(tmp: &Path, conflict_file: &str) -> PathBuf {
    let work = init_repo_with_origin(tmp);
    git(&work, &["checkout", "-b", "tmp"]);
    std::fs::write(work.join(conflict_file), "main side\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-m", "main edit"]);
    git(&work, &["push", "origin", "tmp:main"]);
    git(&work, &["checkout", "main"]);
    git(&work, &["checkout", "-b", "feature/conflict"]);
    std::fs::write(work.join(conflict_file), "feature side\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-m", "feature edit"]);
    work
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

#[test]
fn conflict_needs_resolver_exits_42_and_leaves_rebase_in_progress() {
    let _path = crate::path_test_guard();
    let tmp = tempfile::tempdir().unwrap();
    let work = make_conflict(tmp.path(), "base.txt");
    let (rc, v) = phase_a_full("origin/main", &work, &git_exe());
    assert_eq!(rc, 42);
    assert_eq!(str_field(&v, "status"), "needs_resolver");
    let files = v
        .get("files")
        .and_then(|f| f.as_array())
        .cloned()
        .unwrap_or_default();
    assert!(
        files.iter().any(|f| f.as_str() == Some("base.txt")),
        "{files:?}"
    );
    // The rebase is left in-progress for the agent (not aborted).
    assert!(work.join(".git/rebase-merge").exists() || work.join(".git/rebase-apply").exists());
    let _ = git(&work, &["rebase", "--abort"]);
}

// ---- guardrail unit table ----

#[test]
fn guardrail_classification() {
    let tmp = tempfile::tempdir().unwrap();
    let cases: Vec<(&str, bool)> = vec![
        ("supabase/migrations/001_x.sql", true),
        ("app/migrations/0001.py", true),
        ("schema.prisma", true),
        (".env", true),
        (".env.local", true),
        ("config/secrets/key.pem", true),
        ("package-lock.json", true),
        ("Cargo.lock", true),
        (".gitignore", true),
        (".gitattributes", true),
        ("src/app/main.py", false),
        ("README.md", false),
    ];
    for (path, expect_refused) in cases {
        let refused = check_guardrails(&[path.to_string()], tmp.path());
        assert_eq!(refused.is_some(), expect_refused, "{path}");
    }
}

#[test]
fn phase_a_names_a_failed_status_read_not_uncommitted_changes() {
    let _path = crate::path_test_guard();
    let tmp = tempfile::tempdir().unwrap();
    let work = init_repo_with_origin(tmp.path());
    git(&work, &["checkout", "-b", "feat"]);
    // A delegating stub: the branch read answers, the status read fails.
    // The guard names the failed read; it never reports uncommitted changes.
    let body = format!(
        "#!/bin/sh\nREAL=\"{}\"\nif [ \"$1\" = \"status\" ]; then echo 'fatal: bad object HEAD' >&2; exit 128; fi\nexec \"$REAL\" \"$@\"\n",
        git_exe()
    );
    let stub = crate::write_exec_stub(tmp.path(), "git-status-fail", &body);
    let (rc, v) = phase_a("origin/main", &work, stub.to_str().unwrap());
    assert_eq!(rc, 2);
    assert_eq!(str_field(&v, "status"), "status_read_failed");
    assert!(
        str_field(&v, "reason").contains("git status failed"),
        "{}",
        str_field(&v, "reason")
    );
    // The rebase never started.
    assert!(!work.join(".git/rebase-merge").exists());
}

#[test]
fn phase_a_refuses_when_the_branch_read_fails() {
    let _path = crate::path_test_guard();
    let tmp = tempfile::tempdir().unwrap();
    let work = init_repo_with_origin(tmp.path());
    git(&work, &["checkout", "-b", "feat"]);
    // Same delegation, but the branch read itself fails: the refusal is
    // exit 3 "refused", never an unknown branch read as pushable.
    let body = format!(
        "#!/bin/sh\nREAL=\"{}\"\nif [ \"$1\" = \"rev-parse\" ]; then echo 'fatal: bad object HEAD' >&2; exit 128; fi\nexec \"$REAL\" \"$@\"\n",
        git_exe()
    );
    let stub = crate::write_exec_stub(tmp.path(), "git-revparse-fail", &body);
    let (rc, v) = phase_a("origin/main", &work, stub.to_str().unwrap());
    assert_eq!(rc, 3);
    assert_eq!(str_field(&v, "status"), "refused");
    assert!(
        str_field(&v, "reason").contains("git branch read failed"),
        "{}",
        str_field(&v, "reason")
    );
    assert!(!work.join(".git/rebase-merge").exists());

    // A read that exits 0 and prints no name (ambiguous HEAD) refuses the
    // same way: no name is never a pushable branch.
    let body = format!(
        "#!/bin/sh\nREAL=\"{}\"\nif [ \"$1\" = \"rev-parse\" ]; then exit 0; fi\nexec \"$REAL\" \"$@\"\n",
        git_exe()
    );
    let stub = crate::write_exec_stub(tmp.path(), "git-revparse-empty", &body);
    let (rc, v) = phase_a("origin/main", &work, stub.to_str().unwrap());
    assert_eq!(rc, 3);
    assert_eq!(str_field(&v, "status"), "refused");
    assert!(
        str_field(&v, "reason").contains("git branch read failed"),
        "{}",
        str_field(&v, "reason")
    );
    assert!(!work.join(".git/rebase-merge").exists());
}
