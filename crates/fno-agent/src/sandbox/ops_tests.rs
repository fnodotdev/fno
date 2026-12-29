use super::*;

/// AC7-PLAN: a settle that names frontmatter, carries a newline or names
/// an absent line leaves the plan byte-identical; a valid unknown id
/// changes that one line, and a route gains one chosen line.
#[test]
fn settle_edits_one_line_or_refuses() {
    let plan = "---\ntitle: x\n- [ ] U1: in frontmatter\n---\n# P\n\n## Routes\n\n1. one\n2. two\n\n## Unknowns\n\n- [ ] U1: open\n- [x] U2: done\n\n## Done\n";
    for (item, text) in [
        ("U2", "already settled"),
        ("U9", "absent"),
        ("U1", "two\nlines"),
        ("status", "ready"),
        ("route:7", "absent route"),
        ("U1", ""),
    ] {
        assert!(settle(plan, item, text).is_err(), "{item} {text:?}");
    }
    let out = settle(plan, "U1", "measured").unwrap();
    assert!(out.contains("- [ ] U1: in frontmatter"), "{out}");
    assert!(out.contains("- [x] U1: open - settled: measured"), "{out}");
    assert_eq!(out.lines().count(), plan.lines().count());
    let out = settle(plan, "route:2", "fewer parts").unwrap();
    assert!(out.contains("2. two\nchosen: 2 - fewer parts\n"), "{out}");
    assert!(settle(&out, "route:1", "again").is_err());
    let op: Op =
        serde_json::from_value(json!({"op": "plan-settle", "item": "U1", "text": "x"})).unwrap();
    assert_eq!(op.name(), "plan-settle");
    assert!(serde_json::from_value::<Op>(json!({"op": "merge"})).is_err());
    assert!(serde_json::from_value::<Op>(json!({"op": "attest"})).is_err());
    assert_eq!(
        ci_edits(&[".github/workflows/ci.yml".into(), "src/a.rs".into()]),
        [".github/workflows/ci.yml"]
    );
    assert_eq!(
        receipt_worktree("x\nworktree=/w/x-1  base=origin/main\n"),
        Some(PathBuf::from("/w/x-1"))
    );
    // The remote's default branch is refused whatever its name, and any other
    // branch diffs against it.
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin.git");
    let work = dir.path().join("work");
    let git = |cwd: &Path, args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args([
                "-c",
                "core.hooksPath=",
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
            ])
            .args(args)
            .current_dir(cwd)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(
        dir.path(),
        &["init", "-q", "--bare", "-b", "trunk", "origin.git"],
    );
    git(dir.path(), &["init", "-q", "-b", "trunk", "work"]);
    git(&work, &["commit", "-q", "--allow-empty", "-m", "base"]);
    git(
        &work,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&work, &["push", "-q", "origin", "trunk"]);
    assert_eq!(push_base(&work, "feature/x").unwrap(), "origin/trunk");
    assert!(push_base(&work, "trunk").is_err());
}
