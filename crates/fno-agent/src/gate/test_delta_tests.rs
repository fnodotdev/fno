// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use std::process::Command;

#[test]
fn reports_added_removed_and_net_test_declarations_by_language() {
    let diff = concat!(
        "+++ b/tests/test_added.py\n",
        "--- a/tests/test_added.py\n",
        "+def test_new_case():\n",
        "-def test_old_case():\n",
        // A `# T<digit>` comment in a Python file is prose, never a shell
        // case: the matcher scopes every language to its own extension.
        "+# T3 in a python file is prose, not a shell case\n",
        "+++ b/tests/lib.rs\n",
        "--- a/tests/lib.rs\n",
        "+#[test]\n",
        "+#[tokio::test]\n",
        "+#[tokio::test(flavor = \"multi_thread\")]\n",
        "-#[test]\n",
        "+++ b/tests/suite.sh\n",
        "--- a/tests/suite.sh\n",
        "+@test \"shell case\" {\n",
        "+# T2: a new numbered case in a shell suite\n",
        "-test_old_shell() {\n",
        "-test_old_shell_two() {\n",
        "-# T1: a Notification payload with a message yields one recorded call\n",
        "-# T13 (x-f209): FNO_SERVER carries the server axis now\n",
        "+not_a_test() {\n",
        "+prose mentions T3 without a header, never counts\n",
        // A deleted Python file: only its `--- a/` header names it.
        "--- a/tests/test_gone.py\n",
        "+++ /dev/null\n",
        "-def test_gone_case():\n",
    );
    let delta = TestDelta::from_diff(diff);
    assert_eq!(
        delta.python,
        LanguageDelta {
            added: 1,
            removed: 2
        }
    );
    assert_eq!(
        delta.rust,
        LanguageDelta {
            added: 3,
            removed: 1
        }
    );
    // The shell side counts declarations AND numbered case headers on
    // both sides: 1 bats + 1 case header added, 2 fns + 2 case headers
    // removed. The prose line without a `# ` prefix never counts.
    assert_eq!(
        delta.shell,
        LanguageDelta {
            added: 2,
            removed: 4
        }
    );
    assert!(delta
        .markdown()
        .contains("| **Total** | **6** | **7** | **-1** |"));
    // The cap spans all three languages: the ported shell deletions pay
    // for the Rust additions, so a port nets to its true delta.
    assert_eq!(over_cap(&delta, 0), None);
    let growth_only_rust = TestDelta {
        rust: LanguageDelta {
            added: 2,
            removed: 0,
        },
        shell: LanguageDelta {
            added: 0,
            removed: 2,
        },
        ..Default::default()
    };
    assert_eq!(over_cap(&growth_only_rust, 0), None);
    let plain_growth = TestDelta {
        rust: LanguageDelta {
            added: 2,
            removed: 0,
        },
        ..Default::default()
    };
    assert_eq!(over_cap(&plain_growth, 1), Some(2));
    // The census and the owner mapping guard the same branch diff, so
    // they run under this one declaration: the suite is shrink-only and
    // this branch nets to zero.
    checks_census_paths_touches_and_cuts();
    checks_owner_mapping_report_and_gate();
    checks_scope_caps();
    checks_scoped_gate();
    checks_scopes_opt_in_finds_the_root_table();
}

fn checks_scope_caps() {
    let table = "key\tpath_regex\texclude_regex\tmax_net\n\
            # comment\n\
            G4\t^crates/fno/\t-\t-\n\
            G1\t\\.py$\t^cli/src/fno/\t-\n\
            G3\treview|merge\t-\t0\n\
            G2\t^crates/\t-\t-\n";
    let scopes = parse_scopes(table).unwrap();
    // A G3 add with no G3 cut refuses; the first matching row wins, so
    // a review path under crates/fno/ is G4 and never counts as G3.
    let add = "+++ b/crates/a/src/review.rs\n+#[test]\n\
            +++ b/crates/fno/src/review.rs\n+#[test]\n";
    let nets = scope_nets(add, &scopes);
    assert_eq!(
        nets.first().map(|n| (&n.key, n.net, n.cap)),
        Some((&"G4".to_string(), 1, None))
    );
    let g3 = nets.get(2).expect("four scope rows");
    assert_eq!((g3.key.as_str(), g3.net, g3.cap), ("G3", 1, Some(0)));
    // The refusal names the file that added into the scope: a path rule
    // matches substrings (`review`) a worker cannot see from the key.
    assert_eq!(g3.add_files, vec!["crates/a/src/review.rs"]);
    assert!(scope_markdown(&nets).contains("| G3 | +1 | 0 |"));
    // A cut in the same scope pays for the add; a deleted file counts
    // under its `--- a/` path; an uncapped scope may grow.
    let paid = "+++ b/crates/a/src/review.rs\n+#[test]\n\
            --- a/crates/a/src/merge.rs\n+++ /dev/null\n-#[test]\n-#[test]\n\
            +++ b/crates/a/src/spawn.rs\n+#[test]\n";
    let nets = scope_nets(paid, &scopes);
    assert_eq!(nets.get(2).map(|n| n.net), Some(-1));
    assert_eq!(
        nets.get(3).map(|n| (&n.key, n.net, n.cap)),
        Some((&"G2".to_string(), 1, None))
    );
    // A bad row refuses the whole table rather than reading as no cap.
    let err = parse_scopes("G3\treview\t-\tnone\n").err().unwrap();
    assert_eq!(err.line, 1);
    assert!(err.to_string().contains("not an integer"));
    assert!(parse_scopes("# only comments\n").is_err());
    let err = parse_scopes("G1\ta\t-\t-\nG1\tb\t-\t3\n").err().unwrap();
    assert_eq!(err.line, 2);
}

/// The door-level scoped gate: a cap-0 scope refuses an added test under
/// it, naming the file and the table; no table is no gate; a malformed
/// table is its own refusal; a paid branch passes.
fn checks_scoped_gate() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    std::fs::write(dir.path().join("lib.rs"), "#[test]\nfn kept() {}\n").unwrap();
    std::fs::create_dir_all(dir.path().join("docs/test-audit")).unwrap();
    std::fs::write(
        dir.path().join(SCOPES_TABLE),
        "key\tpath_regex\texclude_regex\tmax_net\nT3\tlib\\.rs\t-\t0\n",
    )
    .unwrap();
    git(&["add", "lib.rs", "docs"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["checkout", "-q", "-b", "feature/scope"]);
    std::fs::write(
        dir.path().join("lib.rs"),
        "#[test]\nfn kept() {}\n#[test]\nfn fresh() {}\n",
    )
    .unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "feat: one over the cap"]);
    let work = dir.path();
    let err = match scoped_gate("git", work, "main", "HEAD") {
        Err(ShrinkGate::OverCap(msg)) => msg,
        other => panic!("expected an over-cap refusal: {other:?}"),
    };
    assert!(err.contains("scope T3 nets +1"), "{err}");
    assert!(err.contains("Added into T3: lib.rs"), "{err}");
    assert!(err.contains("| T3 | +1 | 0 |"), "{err}");
    // A cut paying for the add lets the same branch through.
    std::fs::write(dir.path().join("lib.rs"), "#[test]\nfn fresh() {}\n").unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "feat: pay for the add"]);
    assert_eq!(scoped_gate("git", work, "main", "HEAD"), Ok(()));
    // A malformed table is its own refusal, never a silent no-cap.
    std::fs::write(dir.path().join(SCOPES_TABLE), "broken row\n").unwrap();
    assert!(matches!(
        scoped_gate("git", work, "main", "HEAD"),
        Err(ShrinkGate::Table(_))
    ));
    // No table in the repo, no gate: a repo that never opted in adds
    // tests freely through the doors.
    let plain = tempfile::tempdir().unwrap();
    let plain_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(plain.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    plain_git(&["init", "-q", "-b", "main"]);
    plain_git(&["config", "user.email", "t@example.com"]);
    plain_git(&["config", "user.name", "t"]);
    std::fs::write(plain.path().join("lib.rs"), "#[test]\nfn kept() {}\n").unwrap();
    plain_git(&["add", "lib.rs"]);
    plain_git(&["commit", "-q", "-m", "base"]);
    plain_git(&["checkout", "-q", "-b", "feature/scope"]);
    std::fs::write(
        plain.path().join("lib.rs"),
        "#[test]\nfn kept() {}\n#[test]\nfn fresh() {}\n",
    )
    .unwrap();
    plain_git(&["add", "lib.rs"]);
    plain_git(&["commit", "-q", "-m", "feat: one over the cap"]);
    assert_eq!(scoped_gate("git", plain.path(), "main", "HEAD"), Ok(()));
}

/// The shared opt-in helper: the repo root's table is found from a
/// subfolder cwd (rev-parse resolves the root, so a wrong folder cannot
/// switch the rule off); no table reads as no opt-in; a table that exists
/// and does not read is an error, never a silent opt-out.
fn checks_scopes_opt_in_finds_the_root_table() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    std::fs::write(dir.path().join("lib.rs"), "#[test]\nfn kept() {}\n").unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "base"]);
    assert_eq!(
        scopes_opt_in("git", dir.path()),
        Ok(None),
        "no table anywhere reads as no opt-in"
    );
    std::fs::create_dir_all(dir.path().join("docs/test-audit")).unwrap();
    std::fs::write(
        dir.path().join(SCOPES_TABLE),
        "key\tpath_regex\texclude_regex\tmax_net\nT1\tlib\\.rs\t-\t-\n",
    )
    .unwrap();
    let sub = dir.path().join("pkg");
    std::fs::create_dir_all(&sub).unwrap();
    let Some((table, text)) = scopes_opt_in("git", &sub).unwrap() else {
        panic!("a root table must be found from a subfolder cwd");
    };
    assert!(table.ends_with(SCOPES_TABLE), "{table:?}");
    assert!(text.contains("T1"), "{text}");
    // A directory at the table path cannot be read as text: an unreadable
    // table refuses, it never reads as no cap.
    std::fs::remove_file(dir.path().join(SCOPES_TABLE)).unwrap();
    std::fs::create_dir_all(dir.path().join(SCOPES_TABLE)).unwrap();
    assert!(matches!(
        scopes_opt_in("git", dir.path()),
        Err(ShrinkGate::Diff(_))
    ));
}

fn checks_census_paths_touches_and_cuts() {
    let diff = concat!(
        "diff --git a/crates/x/src/lib.rs b/crates/x/src/lib.rs\n",
        "--- a/crates/x/src/lib.rs\n",
        "+++ b/crates/x/src/lib.rs\n",
        "+pub fn fresh() {}\n",
        "-#[test]\n",
        "-fn old_case() {}\n",
        "diff --git a/cli/tests/unit/test_thing.py\n",
        "--- a/cli/tests/unit/test_thing.py\n",
        "+++ b/cli/tests/unit/test_thing.py\n",
        "+def test_new():\n",
        "-def test_gone():\n",
        "diff --git a/docs/note.md b/docs/note.md\n",
        "--- a/docs/note.md\n",
        "+++ b/docs/note.md\n",
        "+- prose, not code\n",
        "diff --git a/new.py b/new.py\n",
        "--- /dev/null\n",
        "+++ b/new.py\n",
        "+def test_brand_new():\n",
    );
    let census = census(diff);
    assert!(census.changed.contains(&"crates/x/src/lib.rs".to_string()));
    assert!(census.changed.contains(&"docs/note.md".to_string()));
    assert_eq!(
        census.test_files_touched,
        vec!["cli/tests/unit/test_thing.py".to_string()]
    );
    assert_eq!(
        census.cuts_by_file,
        vec![
            ("crates/x/src/lib.rs".to_string(), 1),
            ("cli/tests/unit/test_thing.py".to_string(), 1),
        ]
    );
    assert_eq!(census.total_cuts(), 2);
    // Path conventions: a tests segment, a test_*.py / conftest.py
    // basename, a *_test.rs name. Inline Rust tests stay production
    // paths; the owner rule reaches them instead.
    assert!(is_test_path("cli/tests/unit/test_thing.py"));
    assert!(is_test_path("tests/conftest.py"));
    assert!(is_test_path("crates/x/tests/journey.rs"));
    assert!(is_test_path("suites/launch_test.rs"));
    assert!(!is_test_path("cli/src/fno/pr/cli.py"));
    assert!(!is_test_path("crates/x/src/lib.rs"));
}

fn checks_owner_mapping_report_and_gate() {
    let dir = tempfile::tempdir().unwrap();
    let py_tests = vec![
        "cli/tests/unit/test_pr_cli.py".to_string(),
        "cli/tests/unit/test_cli.py".to_string(),
        // A sibling package's suite never owns this module: the parent
        // prefix is exact, not a suffix wildcard.
        "cli/tests/unit/test_agent_cli.py".to_string(),
        "test_other.py".to_string(),
    ];
    assert_eq!(
        owner_test_files("cli/src/fno/pr/cli.py", &py_tests, dir.path()),
        vec![
            "cli/tests/unit/test_cli.py".to_string(),
            "cli/tests/unit/test_pr_cli.py".to_string(),
        ]
    );
    assert!(owner_test_files("cli/src/fno/done/closer.py", &py_tests, dir.path()).is_empty());
    let src = dir.path().join("crates/x/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("lib.rs"),
        "pub fn f() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {}\n}\n",
    )
    .unwrap();
    assert_eq!(
        owner_test_files("crates/x/src/lib.rs", &[], dir.path()),
        vec!["crates/x/src/lib.rs".to_string()]
    );
    // A file that only declares `mod tests;` owns nothing itself; its
    // out-of-line tests file is the owner.
    std::fs::write(src.join("heal.rs"), "#[cfg(test)]\nmod tests;\n").unwrap();
    assert!(owner_test_files("crates/x/src/heal.rs", &[], dir.path()).is_empty());
    std::fs::create_dir_all(src.join("heal")).unwrap();
    std::fs::write(src.join("heal/tests.rs"), "").unwrap();
    assert_eq!(
        owner_test_files("crates/x/src/heal.rs", &[], dir.path()),
        vec!["crates/x/src/heal/tests.rs".to_string()]
    );
    assert!(is_test_path("crates/x/src/heal/tests.rs"));
    std::fs::write(src.join("plain.rs"), "pub fn g() {}\n").unwrap();
    assert!(owner_test_files("crates/x/src/plain.rs", &[], dir.path()).is_empty());
    let integration = dir.path().join("crates/x/tests");
    std::fs::create_dir_all(&integration).unwrap();
    std::fs::write(integration.join("plain.rs"), "").unwrap();
    assert_eq!(
        owner_test_files("crates/x/src/plain.rs", &[], dir.path()),
        vec!["crates/x/tests/plain.rs".to_string()]
    );
    // The report and the gate are one census contract: the diff touch
    // or cut is audit evidence, else the body line or nothing.
    let owners = vec!["t/a_test.py".to_string(), "t/b_test.py".to_string()];
    assert_eq!(
        owners_report(&owners, &[], &[("t/a_test.py".to_string(), 2)]),
        Some("Audited owners: t/a_test.py (cut 2), t/b_test.py (no cut)".to_string())
    );
    assert_eq!(
        owners_report(&owners, &["t/other.py".to_string()], &[]),
        Some("Owner tests unaudited: t/a_test.py t/b_test.py".to_string())
    );
    assert_eq!(owners_report(&[], &[], &[]), None);
    assert!(owners_gate("body", &owners, 1).is_ok());
    assert!(owners_gate("body", &[], 0).is_ok());
    assert!(owners_gate(
        "x\nAudited owners: t/a_test.py (no cut: kept, distinct contracts)\n",
        &owners,
        0
    )
    .is_ok());
    let err = owners_gate("no cuts, no line", &owners, 0).unwrap_err();
    assert!(err.contains("no test declaration was cut"), "{err}");
    assert!(err.contains("t/a_test.py"), "{err}");
}
