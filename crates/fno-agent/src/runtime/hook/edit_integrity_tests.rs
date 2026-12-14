// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

fn baseline(text: &str, label: &str) -> Baseline {
    Baseline {
        text: text.to_string(),
        label: label.to_string(),
    }
}

#[test]
fn dotted_module_maps_src_layout() {
    assert_eq!(
        dotted_module("cli/src/fno/demo/helpers.py"),
        Some("fno.demo.helpers".to_string())
    );
}

// --- removed-name diff ---

#[test]
fn removed_name_fires_and_reexport_keeps_quiet() {
    let before = "def heal():\n    pass\n\nclass Warden:\n    pass\n";
    // A re-export names `heal` whole-word, so it stays; `Warden` is gone.
    let after = "from x import heal\n";
    assert_eq!(removed_top_level_names(before, after), vec!["Warden"]);
}

// --- test counters ---

#[test]
fn rs_counter_counts_plain_and_paths() {
    let text = "#[test]\nfn a() {}\n\n#[tokio::test]\nasync fn b() {}\n\n#[cfg(test)]\nmod m {}\n";
    assert_eq!(count_rs_tests(text), 2);
}

// --- last-line verdicts ---

// --- test-count verdict ---

// --- parse gate ---

#[test]
fn new_invalid_file_outside_fixtures_fires() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("broken.py");
    std::fs::write(&path, "def (").expect("write");
    let finding = parse_finding("def (", "py", &path, None).expect("fires");
    assert!(finding.contains("SyntaxError"), "{finding}");
}

#[test]
fn broken_json_against_parsing_head_fires() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("cfg.json");
    std::fs::write(&path, "{").expect("write");
    let b = baseline("{}\n", "HEAD");
    let finding = parse_finding("{", "json", &path, Some(&b)).expect("fires");
    assert!(!finding.is_empty(), "{finding}");
}

// --- stale-hit filter ---

fn hit(file: &str, lineno: usize, line: &str) -> (String, usize, String) {
    (file.to_string(), lineno, line.to_string())
}

fn stale_filter(dotted: &str, name: &str, hits: &[(String, usize, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (file, lineno, line) in hits {
        if let Some((f, l, text)) = stale_hit_at(file, *lineno, line, dotted, name, Path::new("")) {
            out.push(format!(
                "removed top-level {name}; still named at {f}:{l}: {text}"
            ));
        }
    }
    out
}

#[test]
fn longer_module_sharing_prefix_stays_quiet() {
    let out = stale_filter(
        "fno.demo.helpers",
        "heal",
        &[
            hit(
                "cli/tests/test_x.py",
                3,
                "from fno.demo.helpers_extra import heal",
            ),
            hit(
                "cli/tests/test_x.py",
                4,
                "patch(\"fno.demo.helpers_extra.heal\")",
            ),
        ],
    );
    assert!(out.is_empty(), "{out:?}");
}

// --- end to end over a throwaway git repo ---

/// AC2 shape: a committed module loses top-level `heal` while a test
/// still patches the dotted string. One run names the patch line.
#[test]
fn end_to_end_names_the_stale_patch_target() {
    let repo = tempfile::TempDir::new().expect("tempdir");
    let root = repo.path();
    git(root, &["init", "-q"]);
    let module = root.join("helpers.py");
    std::fs::write(&module, "def heal():\n    pass\n\ndef keep():\n    pass\n").expect("write");
    let test = root.join("test_helpers.py");
    std::fs::write(
            &test,
            "from fno import helpers\n\ndef test_one():\n    patch(\"helpers.heal\")\n\ndef test_two():\n    pass\n",
        )
        .expect("write");
    // A filename with a colon: the NUL-delimited grep output must
    // parse it exactly where the colon format would mis-split.
    let colon = root.join("weird:name.py");
    std::fs::write(&colon, "x = patch(\"helpers.heal\")\n").expect("write");
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "base",
        ],
    );
    std::fs::write(&module, "def keep():\n    pass\n").expect("rewrite");

    let findings = check_paths(&[module.clone()], "HEAD", None);
    let stale: Vec<&String> = findings
        .iter()
        .filter(|f| f.contains("removed top-level heal"))
        .collect();
    assert_eq!(stale.len(), 2, "{findings:?}");
    assert!(
        stale.iter().any(|f| f.contains("test_helpers.py:4")),
        "{findings:?}"
    );
    assert!(
        stale.iter().any(|f| f.contains("weird:name.py:1")),
        "{findings:?}"
    );
    assert!(is_blocking(stale[0]));
}

/// AC1 shape through the checks: a tracked test file cut from 3 tests
/// to 2 mid-line reports the drop against HEAD; advice does not block.
#[test]
fn end_to_end_test_count_drop_against_head() {
    let repo = tempfile::TempDir::new().expect("tempdir");
    let root = repo.path();
    git(root, &["init", "-q"]);
    let test = root.join("test_x.py");
    std::fs::write(
        &test,
        "def test_a():\n    pass\ndef test_b():\n    pass\ndef test_c():\n    pass\n",
    )
    .expect("write");
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "base",
        ],
    );
    std::fs::write(&test, "def test_a():\n    pass\ndef test_b():\n    pass").expect("rewrite");

    let findings = check_paths(&[test.clone()], "HEAD", None);
    let count: Vec<&String> = findings
        .iter()
        .filter(|f| f.contains("test count fell 3 -> 2 against HEAD"))
        .collect();
    assert_eq!(count.len(), 1, "{findings:?}");
    assert!(!findings.iter().any(|f| is_blocking(f)), "{findings:?}");
}

/// Deleting a tracked module that a test still patches is judged as
/// empty content: the emptied-file advice and the stale patch target
/// both fire, where an is_file guard used to skip the path entirely.
#[test]
fn end_to_end_deleted_module_names_patch_targets() {
    let repo = tempfile::TempDir::new().expect("tempdir");
    let root = repo.path();
    git(root, &["init", "-q"]);
    let module = root.join("helpers.py");
    std::fs::write(&module, "def heal():\n    pass\n\ndef keep():\n    pass\n").expect("write");
    let test = root.join("test_helpers.py");
    std::fs::write(
        &test,
        "from fno import helpers\n\ndef test_one():\n    patch(\"helpers.heal\")\n",
    )
    .expect("write");
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "base",
        ],
    );
    std::fs::remove_file(&module).expect("delete");

    let findings = check_paths(&[module.clone()], "HEAD", None);
    assert!(
        findings
            .iter()
            .any(|f| f.contains("file is now empty; HEAD had 5 lines")),
        "{findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.contains("removed top-level heal")),
        "{findings:?}"
    );
    // No parse finding: a delete is not a parse break.
    assert!(
        !findings.iter().any(|f| f.contains("does not parse")),
        "{findings:?}"
    );
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
