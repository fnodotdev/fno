use super::*;
use std::process::Command;

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

fn a_bare_docs_slug_records_the_transferred_owner() {
    // `Docs: fno-web#288` under origin fnodotdev/fno: the owner fill
    // invents fnodotdev/fno-web, and the built-in history alias moves
    // it to the repo GitHub actually serves. An empty temp cwd keeps
    // the map at the built-ins, so the read is deterministic.
    let cwd = std::env::temp_dir().join(format!("fno-docs-url-{}", std::process::id()));
    std::fs::create_dir_all(&cwd).unwrap();
    let url = docs_pr_url(Some("fnodotdev/fno-web"), 288, Some("fnodotdev/fno"), &cwd);
    assert_eq!(
        url.as_deref(),
        Some("https://github.com/footnote-sh/fno-web/pull/288")
    );
    // A token already naming the live repo passes through.
    assert_eq!(
        docs_pr_url(
            Some("footnote-sh/fno-web"),
            288,
            Some("fnodotdev/fno"),
            &cwd
        )
        .as_deref(),
        Some("https://github.com/footnote-sh/fno-web/pull/288")
    );
    // An unmapped slug keeps the invented owner (today's fallback).
    assert_eq!(
        docs_pr_url(Some("fnodotdev/fno"), 7, Some("fnodotdev/fno"), &cwd).as_deref(),
        Some("https://github.com/fnodotdev/fno/pull/7")
    );
    // No repo token rides the origin's slug; no origin records nothing.
    assert_eq!(
        docs_pr_url(None, 5, Some("o/r"), &cwd).as_deref(),
        Some("https://github.com/o/r/pull/5")
    );
    assert_eq!(docs_pr_url(None, 5, None, &cwd), None);
    std::fs::remove_dir_all(&cwd).ok();
}

fn a_post_gate_plan_owes_premises_and_an_older_one_does_not() {
    let plan = |created: &str, body: &str| format!("---\ncreated: {created}\n---\n\n{body}");
    assert!(premises_missing(&plan("2026-11-17", "## Unknowns\n")));
    assert!(!premises_missing(&plan(
        "2026-11-17",
        "## Premises\n\n- CONFIRMED x\n"
    )));
    assert!(!premises_missing(&plan("2026-11-16", "## Unknowns\n")));
    assert!(!premises_missing("# undated plan\n"));
}

fn a_body_that_closes_a_node_and_defers_part_of_it_refuses() {
    let sliced = "Ships the parser. The rest ships as a later PR.\n\nFixes x-aaaa\n";
    let (phrase, line) = deferral_line(sliced).expect("a sliced body refuses");
    assert_eq!(phrase, "rest ships as");
    assert!(line.contains("The rest ships"), "{line}");
    assert_eq!(deferral_gate_refusal(sliced), Some(9));
    assert_eq!(deferral_line("Ships it whole.\n\nFixes x-aaaa\n"), None);
    assert_eq!(
        deferral_line("A first slice; no Fixes line closes anything.\n"),
        None
    );
}

fn a_second_branch_editing_one_file_refuses_and_names_the_first() {
    let gh = |path: &str| {
        if path.contains("/pulls?state=open") {
            Ok(json_array(vec![pr_json(
                3050,
                "fix(backlog): repair the graph door",
                "graph-door-hotfix",
                "bllshttng",
            )]))
        } else if path.contains("/pulls/3050/files") {
            Ok(json_array(vec![file_json(
                "crates/fno-agent/src/backlog/entities.rs",
            )]))
        } else {
            Err(format!("unexpected gh read: {path}"))
        }
    };
    let dup = find_duplicate(
        "fix(backlog): repair the graph door",
        &["crates/fno-agent/src/backlog/entities.rs".to_string()],
        "feature/duplicate-guard",
        &[],
        &gh,
        "o/r",
        Path::new("."),
    )
    .unwrap();
    let (pr, shared) = dup.expect("the open twin refuses");
    assert_eq!(pr.number, 3050);
    assert_eq!(pr.branch, "graph-door-hotfix");
    assert_eq!(pr.author, "bllshttng");
    assert_eq!(shared, vec!["crates/fno-agent/src/backlog/entities.rs"]);
}

fn two_cuts_of_one_test_module_collide_whatever_their_subjects() {
    let gh = |path: &str| {
        if path.contains("/pulls?state=open") {
            Ok(json_array(vec![pr_json(
                3560,
                "test(spawn): cut the gate tests",
                "cut-spawn-gate",
                "bllshttng",
            )]))
        } else if path.contains("/pulls/3560/files") {
            Ok(json_array(vec![
                file_json("crates/fno-agent/src/spawn_gate/tests.rs"),
                file_json("crates/fno-agent/src/spawn_gate.rs"),
            ]))
        } else {
            Err(format!("unexpected gh read: {path}"))
        }
    };
    let scan = |mine: &[&str]| {
        let mine: Vec<String> = mine.iter().map(|f| f.to_string()).collect();
        find_duplicate(
            "test(authorized-merge): prune merge tests",
            &mine,
            "cut-merge",
            &[],
            &gh,
            "o/r",
            Path::new("."),
        )
        .unwrap()
    };
    let (pr, shared) = scan(&["crates/fno-agent/src/spawn_gate/tests.rs"]).expect("collides");
    assert_eq!(pr.number, 3560);
    assert_eq!(shared, vec!["crates/fno-agent/src/spawn_gate/tests.rs"]);
    // Disjoint test files pass; a shared non-test file with another subject passes.
    assert!(scan(&["crates/fno-agent/src/merge/tests.rs"]).is_none());
    assert!(scan(&[
        "crates/fno-agent/src/merge/tests.rs",
        "crates/fno-agent/src/spawn_gate.rs"
    ])
    .is_none());
}

/// One declaration under the G3 net-zero cap; every row below
/// still runs, byte-identical (the house fold pattern).
#[test]
fn all_contracts_in_one_declaration() {
    a_bare_docs_slug_records_the_transferred_owner();
    a_post_gate_plan_owes_premises_and_an_older_one_does_not();
    a_body_that_closes_a_node_and_defers_part_of_it_refuses();
    a_second_branch_editing_one_file_refuses_and_names_the_first();
    two_cuts_of_one_test_module_collide_whatever_their_subjects();
    a_failed_github_read_is_exit_4_and_a_usage_error_is_exit_2();
    the_scoped_scope_refusal_fires_before_the_pr_opens();
    a_master_default_resolves_and_the_diff_reads_origin_master();
    a_repo_with_no_remote_refuses_before_any_gh_call();
}

fn a_failed_github_read_is_exit_4_and_a_usage_error_is_exit_2() {
    // Exit 4: a real repo whose gh read fails, so the guard's refusal
    // never silently degrades to a create.
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    git(&["remote", "add", "origin", "git@github.com:o/r.git"]);
    std::fs::write(dir.path().join("f.txt"), "base\n").unwrap();
    git(&["add", "f.txt"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&["checkout", "-q", "-b", "feature/guard"]);
    std::fs::write(dir.path().join("f.txt"), "changed\n").unwrap();
    git(&["add", "f.txt"]);
    git(&["commit", "-q", "-m", "change"]);
    let mut repo_args = Args {
        title: "fix: the guard subject".into(),
        body_file: "b".into(),
        // An explicit base skips the remote ask: these fixtures plant
        // origin/main without a live remote. The resolved path has its
        // own rows below.
        base: "main".into(),
        base_given: true,
        not_duplicates: vec![],
        check_only: false,
        cwd: dir.path().to_path_buf(),
        head: "HEAD".into(),
        bound_branch: None,
    };
    let gh = |path: &str| {
        assert!(path.contains("/pulls?state=open"));
        Err("HTTP 502".to_string())
    };
    assert_eq!(run(&repo_args, &gh), 4);
    // --check-only never creates: a clean scan exits 0 without reaching
    // the create leg, and a twin exits 3 with the same refusal.
    repo_args.check_only = true;
    repo_args.body_file = String::new();
    let clean = |path: &str| {
        assert!(path.contains("/pulls?state=open"));
        Ok("[]".to_string())
    };
    assert_eq!(run(&repo_args, &clean), 0);
    let twin = |path: &str| {
        if path.contains("/pulls?state=open") {
            Ok(json_array(vec![pr_json(
                9,
                "fix: the guard subject",
                "other",
                "someone",
            )]))
        } else {
            assert!(path.contains("/pulls/9/files"));
            Ok(json_array(vec![file_json("f.txt")]))
        }
    };
    assert_eq!(run(&repo_args, &twin), 3);
    // Exit 2: a non-repo cwd fails the branch read before any gh call.
    let a = Args {
        title: "t".into(),
        body_file: "b".into(),
        base: "main".into(),
        base_given: true,
        not_duplicates: vec![],
        check_only: false,
        cwd: PathBuf::from("/"),
        head: "HEAD".into(),
        bound_branch: None,
    };
    let gh = |_: &str| Err("HTTP 502".to_string());
    // `/` has no git repo: the branch read fails first (exit 2).
    assert_eq!(run(&a, &gh), 2);
    assert!(parse_args(&args(&["--nope"])).is_err());
    assert!(parse_args(&args(&["--title", "t"])).is_err());
    // --check-only drops the --body-file requirement.
    let only = parse_args(&args(&["--check-only", "--title", "t"])).unwrap();
    assert!(only.check_only);
    assert!(parse_args(&args(&[
        "--title",
        "t",
        "--body-file",
        "b",
        "--not-duplicate",
        "x",
    ]))
    .is_err());
    // The happy parse maps every flag, repeats --not-duplicate, and
    // expands a bare base to origin/<base>.
    let a = parse_args(&args(&[
        "--title",
        "t",
        "--body-file",
        "b",
        "--base",
        "release/9",
        "--not-duplicate",
        "7",
        "--not-duplicate",
        "8",
    ]))
    .unwrap();
    assert_eq!(a.base, "release/9");
    assert_eq!(a.not_duplicates, vec![7, 8]);
    // No --title: the HEAD commit subject stands in.
    let cwd = dir.path().to_str().unwrap();
    let defaulted = parse_args(&args(&["--body-file", "b", "--cwd", cwd])).unwrap();
    assert_eq!(defaulted.title, "change");
    assert_eq!(crate::pr_body_check::base_ref("release/9"), "release/9");
    assert_eq!(crate::pr_body_check::base_ref("main"), "origin/main");
    // The owners gate shares this file's exit-code contract, so its
    // refusal and pass paths run under the same declaration.
    checks_a_code_pr_that_audits_no_owner_test_file_refuses_and_names_it();
}

fn checks_a_code_pr_that_audits_no_owner_test_file_refuses_and_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    git(&["remote", "add", "origin", "git@github.com:o/r.git"]);
    let src = dir.path().join("crates/x/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("lib.rs"),
        "pub fn f() {}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn base_case() {}\n}\n",
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&["checkout", "-q", "-b", "feature/owners"]);
    std::fs::write(
            src.join("lib.rs"),
            "pub fn f() {}\npub fn g() {}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn base_case() {}\n}\n",
        )
        .unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "extend"]);
    let body = dir.path().join("body.md");
    std::fs::write(&body, "## Summary\n\nadds g\n").unwrap();
    let mut a = Args {
        title: "feat: extend the owner surface".into(),
        body_file: body.to_string_lossy().into_owned(),
        base: "main".into(),
        base_given: true,
        not_duplicates: vec![],
        check_only: false,
        cwd: dir.path().to_path_buf(),
        head: "HEAD".into(),
        bound_branch: None,
    };
    // The scan passes (no open PRs); the owners gate then refuses and
    // the create leg is never reached.
    let gh = |path: &str| -> Result<String, String> {
        assert!(path.contains("/pulls?state=open"));
        Ok("[]".to_string())
    };
    assert_eq!(run(&a, &gh), 5);
    // The authored line satisfies the gate; --check-only then returns
    // clean without ever reaching gh pr create.
    std::fs::write(
        &body,
        "x\nAudited owners: crates/x/src/lib.rs (no cut: kept, distinct contracts)\n",
    )
    .unwrap();
    a.check_only = true;
    assert_eq!(run(&a, &gh), 0);
}

// ── fixtures ────────────────────────────────────────────────────────────

fn pr_json(number: i64, title: &str, branch: &str, author: &str) -> Value {
    serde_json::json!({
        "number": number,
        "title": title,
        "head": {"ref": branch},
        "user": {"login": author},
    })
}

fn file_json(name: &str) -> Value {
    serde_json::json!({"filename": name})
}

fn json_array(items: Vec<Value>) -> String {
    Value::Array(items).to_string()
}

fn the_scoped_scope_refusal_fires_before_the_pr_opens() {
    // The table the guards workflow reads refuses the create leg before
    // gh matters: an over-cap add exits 5, and the same branch without
    // the table creates cleanly.
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    git(&["remote", "add", "origin", "git@github.com:o/r.git"]);
    std::fs::create_dir_all(dir.path().join("docs/test-audit")).unwrap();
    std::fs::write(
        dir.path().join("docs/test-audit/scopes.tsv"),
        "key\tpath_regex\texclude_regex\tmax_net\nS\tlib\\.rs\t-\t0\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("lib.rs"), "#[test]\nfn kept() {}\n").unwrap();
    git(&["add", "lib.rs", "docs"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&["checkout", "-q", "-b", "feature/scope"]);
    std::fs::write(
        dir.path().join("lib.rs"),
        "#[test]\nfn kept() {}\n#[test]\nfn fresh() {}\n",
    )
    .unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "feat: one over the cap"]);
    let a = Args {
        title: "feat: the scope subject".into(),
        body_file: String::new(),
        base: "main".into(),
        base_given: true,
        not_duplicates: vec![],
        check_only: true,
        cwd: dir.path().to_path_buf(),
        head: "HEAD".into(),
        bound_branch: None,
    };
    let clean = |path: &str| {
        assert!(path.contains("/pulls?state=open"));
        Ok("[]".to_string())
    };
    assert_eq!(scoped_delta_refusal(&a), Some(5));
    assert_eq!(run(&a, &clean), 5);
    // The same branch with no table in the tree runs the create leg
    // gate-free: no table is no scoped gate, so check-only reaches its
    // clean exit.
    std::fs::remove_file(dir.path().join("docs/test-audit/scopes.tsv")).unwrap();
    assert_eq!(scoped_delta_refusal(&a), None);
    assert_eq!(run(&a, &clean), 0);
    // The wording rule is the fno repo's own: the same retired word passes a
    // project with no table and refuses once the table is back.
    // verb-wording: allow (the fixture spells the refused word)
    git(&["commit", "-q", "--allow-empty", "-m", "fix: a verb here"]); // verb-wording: allow
    assert_eq!(run(&a, &clean), 0);
    std::fs::write(
        dir.path().join("docs/test-audit/scopes.tsv"),
        "key\tpath_regex\texclude_regex\tmax_net\nS\tlib\\.rs\t-\t9\n",
    )
    .unwrap();
    assert_eq!(run(&a, &clean), 10);
}

fn a_master_default_resolves_and_the_diff_reads_origin_master() {
    // The remote's own answer is the base: a bare origin on master, no
    // real origin/HEAD (a lying one naming main is planted). Exit 0 with
    // gh reached proves the diff range came from the ls-remote ask:
    // reading origin/HEAD or guessing "main" fails the diff and exits 2.
    let dir = tempfile::tempdir().unwrap();
    let git = |wd: &std::path::Path, args: &[&str]| {
        let ok = Command::new("git")
            .args(args)
            .current_dir(wd)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    let bare = dir.path().join("origin.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare", "-b", "master"]);
    git(dir.path(), &["init", "-q", "-b", "master"]);
    git(dir.path(), &["config", "user.email", "t@example.com"]);
    git(dir.path(), &["config", "user.name", "t"]);
    // The slug parser reads github URLs only, so the URL stays github
    // and insteadOf points the transport at the local bare.
    git(
        dir.path(),
        &[
            "config",
            &format!("url.{}.insteadOf", bare.to_string_lossy()),
            "git@github.com:o/r.git",
        ],
    );
    git(
        dir.path(),
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    std::fs::write(dir.path().join("lib.rs"), "#[test]\nfn kept_case() {}\n").unwrap();
    git(dir.path(), &["add", "lib.rs"]);
    git(dir.path(), &["commit", "-q", "-m", "base"]);
    git(dir.path(), &["push", "-q", "origin", "master"]);
    git(dir.path(), &["fetch", "-q", "origin"]);
    git(
        dir.path(),
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/heads/main",
        ],
    );
    git(dir.path(), &["checkout", "-q", "-b", "feature/master-case"]);
    std::fs::write(
        dir.path().join("lib.rs"),
        "#[test]\nfn kept_case() {}\n#[test]\nfn fresh_case() {}\n",
    )
    .unwrap();
    git(dir.path(), &["add", "lib.rs"]);
    git(
        dir.path(),
        &["commit", "-q", "-m", "feat: the master subject"],
    );
    let a = Args {
        title: "feat: the master subject".into(),
        body_file: String::new(),
        base: "main".into(),
        base_given: false,
        not_duplicates: vec![],
        check_only: true,
        cwd: dir.path().to_path_buf(),
        head: "HEAD".into(),
        bound_branch: None,
    };
    let hits = std::sync::atomic::AtomicUsize::new(0);
    let clean = |path: &str| {
        assert!(path.contains("/pulls?state=open"));
        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok::<String, String>("[]".to_string())
    };
    assert_eq!(run(&a, &clean), 0);
    assert!(hits.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

fn a_repo_with_no_remote_refuses_before_any_gh_call() {
    // No origin: there is nothing to ask, so the run refuses with one
    // clear line instead of guessing main. Exit 2, and gh is never read.
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    std::fs::write(dir.path().join("f.txt"), "base\n").unwrap();
    git(&["add", "f.txt"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["checkout", "-q", "-b", "feature/no-remote"]);
    std::fs::write(dir.path().join("f.txt"), "changed\n").unwrap();
    git(&["add", "f.txt"]);
    git(&["commit", "-q", "-m", "change"]);
    let a = Args {
        title: "fix: the no-remote subject".into(),
        body_file: String::new(),
        base: "main".into(),
        base_given: false,
        not_duplicates: vec![],
        check_only: true,
        cwd: dir.path().to_path_buf(),
        head: "HEAD".into(),
        bound_branch: None,
    };
    let hits = std::sync::atomic::AtomicUsize::new(0);
    let gh = |_: &str| {
        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok::<String, String>("[]".to_string())
    };
    assert_eq!(run(&a, &gh), 2);
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
}

fn a_master_default_resolves_and_the_diff_reads_origin_master() {
    // The remote's own answer is the base: a bare origin on master, no
    // real origin/HEAD (a lying one naming main is planted). Exit 0 with
    // gh reached proves the diff range came from the ls-remote ask:
    // reading origin/HEAD or guessing "main" fails the diff and exits 2.
    let dir = tempfile::tempdir().unwrap();
    let git = |wd: &std::path::Path, args: &[&str]| {
        let ok = Command::new("git")
            .args(args)
            .current_dir(wd)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    let bare = dir.path().join("origin.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare", "-b", "master"]);
    git(dir.path(), &["init", "-q", "-b", "master"]);
    git(dir.path(), &["config", "user.email", "t@example.com"]);
    git(dir.path(), &["config", "user.name", "t"]);
    // The slug parser reads github URLs only, so the URL stays github
    // and insteadOf points the transport at the local bare.
    git(
        dir.path(),
        &[
            "config",
            &format!("url.{}.insteadOf", bare.to_string_lossy()),
            "git@github.com:o/r.git",
        ],
    );
    git(
        dir.path(),
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    std::fs::write(dir.path().join("lib.rs"), "#[test]\nfn kept_case() {}\n").unwrap();
    git(dir.path(), &["add", "lib.rs"]);
    git(dir.path(), &["commit", "-q", "-m", "base"]);
    git(dir.path(), &["push", "-q", "origin", "master"]);
    git(dir.path(), &["fetch", "-q", "origin"]);
    git(
        dir.path(),
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/heads/main",
        ],
    );
    git(dir.path(), &["checkout", "-q", "-b", "feature/master-case"]);
    std::fs::write(
        dir.path().join("lib.rs"),
        "#[test]\nfn kept_case() {}\n#[test]\nfn fresh_case() {}\n",
    )
    .unwrap();
    git(dir.path(), &["add", "lib.rs"]);
    git(
        dir.path(),
        &["commit", "-q", "-m", "feat: the master subject"],
    );
    let a = Args {
        title: "feat: the master subject".into(),
        body_file: String::new(),
        base: "main".into(),
        base_given: false,
        not_duplicates: vec![],
        check_only: true,
        cwd: dir.path().to_path_buf(),
        head: "HEAD".into(),
        bound_branch: None,
    };
    let hits = std::sync::atomic::AtomicUsize::new(0);
    let clean = |path: &str| {
        assert!(path.contains("/pulls?state=open"));
        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok::<String, String>("[]".to_string())
    };
    assert_eq!(run(&a, &clean), 0);
    assert!(hits.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

fn a_repo_with_no_remote_refuses_before_any_gh_call() {
    // No origin: there is nothing to ask, so the run refuses with one
    // clear line instead of guessing main. Exit 2, and gh is never read.
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    std::fs::write(dir.path().join("f.txt"), "base\n").unwrap();
    git(&["add", "f.txt"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["checkout", "-q", "-b", "feature/no-remote"]);
    std::fs::write(dir.path().join("f.txt"), "changed\n").unwrap();
    git(&["add", "f.txt"]);
    git(&["commit", "-q", "-m", "change"]);
    let a = Args {
        title: "fix: the no-remote subject".into(),
        body_file: String::new(),
        base: "main".into(),
        base_given: false,
        not_duplicates: vec![],
        check_only: true,
        cwd: dir.path().to_path_buf(),
        head: "HEAD".into(),
        bound_branch: None,
    };
    let hits = std::sync::atomic::AtomicUsize::new(0);
    let gh = |_: &str| {
        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok::<String, String>("[]".to_string())
    };
    assert_eq!(run(&a, &gh), 2);
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn a_title_or_commit_subject_with_the_retired_word_refuses() {
    // verb-wording: allow (the fixture spells the refused word)
    assert_eq!(
        wording_gate_refusal("fix: the lead read verbs answer", "feat: add it\n"), // verb-wording: allow
        Some(10)
    );
    assert_eq!(
        wording_gate_refusal("fix: add it", "feat: first\nfix: a verb here\n"), // verb-wording: allow
        Some(10)
    );
    assert_eq!(
        wording_gate_refusal("fix: print it verbatim", "feat: verbose output\n"),
        None
    );
}

#[test]
fn a_pr_reading_like_an_open_node_names_it_unless_fixes_or_not_fixed_does() {
    let title = "reconcile closes stale nodes after merge fixes land";
    let row = |id: &str, status: &str| json!({"id": id, "title": title, "slug": id, "details": "", "status": status});
    let rows = vec![
        row("x-0001", "ready"),
        row("x-0002", "done"),
        row("x-0003", "ready"),
    ];
    let files = vec!["crates/fno-agent/src/backlog/reconcile_cli.rs".to_string()];
    let ids = |body: &str, own: Option<&str>| -> Vec<String> {
        related_open_notices(&rows, title, &files, body, own)
            .iter()
            .map(|n| n.split_whitespace().nth(4).unwrap_or("").to_string())
            .collect()
    };
    assert_eq!(ids("", None), vec!["x-0001", "x-0003"]);
    assert_eq!(ids("Fixes x-0001\n", None), vec!["x-0003"]);
    assert!(ids("Not fixed: x-0003 other outcome\n", Some("x-0001")).is_empty());
}

#[test]
fn the_serves_section_reads_a_line_or_a_heading() {
    let line = serves_section("Fixes x-1\n\nServes:\n- a: met").unwrap();
    assert!(line.contains("- a: met"));
    let heading = serves_section("Intro\n\n## Serves\n- a: met\n").unwrap();
    assert!(heading.contains("- a: met"));
    assert!(serves_section("## Servesome\n- a: met").is_none());
    assert!(serves_section("no answer here").is_none());
}
