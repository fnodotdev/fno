// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use tempfile::tempdir;

fn plan(strategy: &str) -> String {
    format!("---\nkind: quick-plan\n---\n\n## Execution Strategy\n\n```yaml\n{strategy}\n```\n")
}

#[test]
fn wave_check_rules() {
    let dir = tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/fold.py"), "").unwrap();
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    let file = repo.join("plan.md");
    fs::write(&file, plan("execution_mode: parallel\nwaves:\n  - wave: 1\n    mode: parallel\n    tasks: ['1.1', '1.2']\ntasks:\n  - id: '1.1'\n    surface: ['src/*.py']\n    verify: 'bash scripts/missing.sh'\n  - id: '1.2'\n    surface: ['src/fold.py']\n    verify: 'cargo test -p fno-agent --lib'" )).unwrap();
    let lines = check_plan(&file, &repo).unwrap();
    assert!(lines.iter().any(|line| line
        .starts_with("X\tparallel tasks share surface 'src/*.py' ~ 'src/fold.py': 1.1, 1.2")));
    assert!(lines
            .iter()
            .any(|line| line == "X\ttask 1.1 verify names scripts/missing.sh, which is not on disk and no task surface creates it"));

    fs::write(
            &file,
            plan("execution_mode: parallel\nwaves:\n  - wave: 1\n    mode: parallel\n    tasks: ['1.1', '1.2']\ntasks:\n  - id: '1.1'\n    surface: ['src/*.py']\n    verify: 'cargo test'\n  - id: '1.2'\n    surface: ['src/not-created.py']\n    verify: 'cargo test'"),
        )
        .unwrap();
    let lines = check_plan(&file, &repo).unwrap();
    assert!(lines.iter().any(|line| {
        line.starts_with(
            "X\tparallel tasks share surface 'src/*.py' ~ 'src/not-created.py': 1.1, 1.2",
        )
    }));

    fs::write(
            &file,
            plan("execution_mode: parallel\nwaves:\n  - wave: 1\n    mode: parallel\n    tasks: ['1.1', '1.2']\ntasks:\n  - id: '1.1'\n    surface: ['src/*.py']\n    verify: 'cargo test'\n  - id: '1.2'\n    surface: ['src/not*.py']\n    verify: 'cargo test'"),
        )
        .unwrap();
    let lines = check_plan(&file, &repo).unwrap();
    assert!(lines.iter().any(|line| {
        line.starts_with("X\tparallel tasks share surface 'src/*.py' ~ 'src/not*.py': 1.1, 1.2")
    }));

    fs::write(
            &file,
            plan("execution_mode: parallel\nwaves:\n  - wave: 1\n    mode: parallel\n    tasks: ['1.1', '1.2']\ntasks:\n  - id: '1.1'\n    surface: ['a[!a-z].txt']\n    verify: 'cargo test'\n  - id: '1.2'\n    surface: ['a[!0-9].txt']\n    verify: 'cargo test'"),
        )
        .unwrap();
    let lines = check_plan(&file, &repo).unwrap();
    assert!(lines.iter().any(|line| {
        line.starts_with("X\tparallel tasks share surface 'a[!a-z].txt' ~ 'a[!0-9].txt': 1.1, 1.2")
    }));

    fs::write(
            &file,
            plan("execution_mode: sequential\nwaves:\n  - wave: 1\n    mode: sequential\n    tasks: ['1.1', '1.2']\ntasks:\n  - id: '1.1'\n    surface: ['other.py']\n    verify: 'bash -e scripts/generated.sh'\n  - id: '1.2'\n    surface: ['scripts/generated.sh']\n    verify: 'curl https://example.com && uv run pytest cli/tests/not-there.py'"),
        )
        .unwrap();
    let lines = check_plan(&file, &repo).unwrap();
    assert!(lines.iter().any(|line| {
            line == "X\ttask 1.2 verify names cli/tests/not-there.py, which is not on disk and no task surface creates it"
        }));
    assert!(lines
        .iter()
        .all(|line| !line.contains("scripts/generated.sh")));

    fs::write(
            &file,
            plan("execution_mode: sequential\nwaves:\n  - wave: 1\n    mode: sequential\n    tasks: ['1.1']\n  - wave: 2\n    mode: sequential\n    tasks: ['2.1']\ntasks:\n  - id: '1.1'\n    surface: ['a.py']\n    blocked_by: ['2.1']\n    verify: 'cargo test'\n  - id: '2.1'\n    surface: ['b.py']\n    verify: 'cargo test'"),
        )
        .unwrap();
    let lines = check_plan(&file, &repo).unwrap();
    assert!(lines
        .iter()
        .any(|line| { line == "X\ttask 1.1 blocked_by 2.1, which runs in a later wave" }));

    fs::write(&file, plan("execution_mode: parallel\nwaves:\n  - wave: 1\n    mode: parallel\n    tasks: ['1.1', '1.2']\ntasks:\n  - id: '1.1'\n    surface: ['src/fold.py']\n    verify: 'cargo test'\n  - id: '1.2'\n    surface: ['./src/fold.py']\n    verify: 'cargo test'" )).unwrap();
    let lines = check_plan(&file, &repo).unwrap();
    assert!(lines
        .iter()
        .any(|line| line == "E\tparallel tasks share surface 'src/fold.py': 1.1, 1.2"));
}

#[test]
fn a_plan_over_the_pr_ceiling_is_named() {
    let dir = tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join(".fno")).unwrap();
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    let config = repo.join(".fno/config.toml");
    fs::write(&config, "[blueprint]\nmax_prs_per_epic = 4\n").unwrap();
    let file = repo.join("plan.md");
    let body = plan("execution_mode: sequential\nwaves:\n  - wave: 1\n    mode: sequential\n    tasks: ['1.1']\ntasks:\n  - id: '1.1'\n    surface: ['a.py']\n    verify: 'cargo test'");
    fs::write(
        &file,
        body.replacen("kind: quick-plan", "kind: quick-plan\nmax_prs: 25", 1),
    )
    .unwrap();
    let lines = check_plan(&file, &repo).unwrap();
    let warning = lines
        .iter()
        .find(|line| line.starts_with("W\tplan declares 25 PRs (max_prs)"))
        .expect("the plan over the ceiling is named");
    assert!(warning.contains("ceiling 4 (config.blueprint.max_prs_per_epic = 4)"));
    assert!(warning.contains("raise the ceiling with config.blueprint.max_prs_per_epic"));
    // The pass receipt still prints beside the warning.
    assert!(lines
        .iter()
        .any(|line| line == "O\twave strategy checks passed"));
    // A project ceiling of 25 lets the same plan through.
    fs::write(&config, "[blueprint]\nmax_prs_per_epic = 25\n").unwrap();
    let lines = check_plan(&file, &repo).unwrap();
    assert!(lines.iter().all(|line| !line.starts_with('W')), "{lines:?}");
}

#[test]
fn wave_fork_join_two_task_wave() {
    let dir = tempdir().unwrap();
    let main = dir.path().join("main");
    let target = dir.path().join("target");
    fs::create_dir_all(&main).unwrap();
    let git = |cwd: &Path, args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap()
    };
    assert!(git(&main, &["init", "-q"]).status.success());
    assert!(git(&main, &["config", "user.email", "test@example.com"])
        .status
        .success());
    assert!(git(&main, &["config", "user.name", "Test"])
        .status
        .success());
    fs::write(main.join(".gitignore"), ".fno/\n").unwrap();
    fs::write(main.join("a.txt"), "base\n").unwrap();
    assert!(git(&main, &["add", ".gitignore", "a.txt"]).status.success());
    assert!(git(&main, &["commit", "-qm", "base"]).status.success());
    assert!(git(
        &main,
        &[
            "worktree",
            "add",
            "-b",
            "feature/target",
            target.to_str().unwrap()
        ]
    )
    .status
    .success());
    let plan_path = dir.path().join("wave-plan.md");
    fs::write(&plan_path, plan("execution_mode: parallel\nwaves:\n  - wave: 1\n    mode: parallel\n    tasks: ['1.1', '1.2']\ntasks:\n  - id: '1.1'\n    surface: ['a.txt']\n    verify: 'printf x >> .fno/verify-one.log'\n  - id: '1.2'\n    surface: ['b.txt']\n    verify: 'printf x >> .fno/verify-two.log'" )).unwrap();
    let selected = run_fork_at(&target, &plan_path, "1", &["1.1".to_string()]).unwrap();
    assert_eq!(
        selected
            .iter()
            .filter(|line| line.starts_with("O\t"))
            .count(),
        1
    );
    let selected_branch = task_branch(&target, "1.1").unwrap();
    let selected_path = task_worktree_path(&target, "1.1").unwrap();
    assert!(git(
        &target,
        &["worktree", "remove", selected_path.to_str().unwrap()]
    )
    .status
    .success());
    assert!(git(&target, &["branch", "-d", &selected_branch])
        .status
        .success());

    let fork = run_fork_at(&target, &plan_path, "1", &[]).unwrap();
    assert_eq!(
        fork.iter().filter(|line| line.starts_with("O\t")).count(),
        2
    );
    let worktrees: Vec<(String, PathBuf)> = fork
        .iter()
        .filter_map(|line| {
            let columns: Vec<&str> = line.split('\t').collect();
            (columns.len() == 4).then(|| (columns[1].to_string(), PathBuf::from(columns[2])))
        })
        .collect();
    let wt1 = &worktrees[0].1;
    let wt2 = &worktrees[1].1;
    fs::write(wt1.join("a.txt"), "task one\n").unwrap();
    assert!(git(&wt1, &["add", "a.txt"]).status.success());
    assert!(git(&wt1, &["commit", "-qm", "task one"]).status.success());
    fs::write(wt2.join("b.txt"), "task two\n").unwrap();
    assert!(git(&wt2, &["add", "b.txt"]).status.success());
    fs::write(wt2.join("c.txt"), "off surface\n").unwrap();
    assert!(git(&wt2, &["add", "c.txt"]).status.success());
    assert!(git(&wt2, &["commit", "-qm", "task two"]).status.success());
    let task_one_commit = git_text(wt1, &["rev-parse", "HEAD"]).unwrap();
    let task_two_commit = git_text(wt2, &["rev-parse", "HEAD"]).unwrap();
    assert_eq!(run_fork_at(&target, &plan_path, "1", &[]).unwrap(), fork);
    fs::create_dir_all(target.join(".fno")).unwrap();
    let base = fork[0].strip_prefix("B\t").unwrap();
    let lines = run_join_at(&target, &plan_path, "1", base, &[]).unwrap();
    assert_eq!(
        lines.iter().filter(|line| line.starts_with("M\t")).count(),
        2
    );
    assert!(lines.iter().any(|line| line == "OFF\t1.2\tc.txt"));
    assert!(fs::read_to_string(target.join(".fno/SUMMARY.md"))
        .unwrap()
        .contains("- task 1.2: c.txt"));
    assert!(target.join("b.txt").is_file());
    assert_eq!(
        fs::read_to_string(target.join(".fno/verify-one.log")).unwrap(),
        "x"
    );
    assert_eq!(
        fs::read_to_string(target.join(".fno/verify-two.log")).unwrap(),
        "x"
    );
    for commit in [&task_one_commit, &task_two_commit] {
        assert!(git(
            &target,
            &["merge-base", "--is-ancestor", commit.as_str(), "HEAD",]
        )
        .status
        .success());
    }
    assert!(worktrees.iter().all(|(_, path)| !path.exists()));
    for task_id in ["1.1", "1.2"] {
        let branch = task_branch(&target, task_id).unwrap();
        assert!(
            git(
                &target,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}")
                ]
            )
            .status
            .code()
                == Some(1)
        );
    }

    fs::write(
            &plan_path,
            plan("execution_mode: parallel\nwaves:\n  - wave: 1\n    mode: parallel\n    tasks: ['1.1', '1.2']\n  - wave: 2\n    mode: parallel\n    tasks: ['2.1', '2.2']\ntasks:\n  - id: '1.1'\n    surface: ['a.txt']\n    verify: 'git diff --quiet'\n  - id: '1.2'\n    surface: ['b.txt']\n    verify: 'git diff --quiet'\n  - id: '2.1'\n    surface: ['a.txt']\n    verify: 'git diff --quiet'\n  - id: '2.2'\n    surface: ['a.txt']\n    verify: 'git diff --quiet'"),
        )
        .unwrap();
    let conflict_fork = run_fork_at(&target, &plan_path, "2", &[]).unwrap();
    let conflict_worktrees: Vec<PathBuf> = conflict_fork
        .iter()
        .filter_map(|line| {
            let columns: Vec<&str> = line.split('\t').collect();
            (columns.len() == 4).then(|| PathBuf::from(columns[2]))
        })
        .collect();
    fs::write(conflict_worktrees[0].join("a.txt"), "side one\n").unwrap();
    assert!(git(&conflict_worktrees[0], &["add", "a.txt"])
        .status
        .success());
    assert!(git(&conflict_worktrees[0], &["commit", "-qm", "side one"])
        .status
        .success());
    fs::write(conflict_worktrees[1].join("a.txt"), "side two\n").unwrap();
    assert!(git(&conflict_worktrees[1], &["add", "a.txt"])
        .status
        .success());
    assert!(git(&conflict_worktrees[1], &["commit", "-qm", "side two"])
        .status
        .success());
    let conflict_base = conflict_fork[0].strip_prefix("B\t").unwrap();
    fs::write(conflict_worktrees[1].join("dirty.txt"), "uncommitted\n").unwrap();
    let dirty_error = run_join_at(&target, &plan_path, "2", conflict_base, &[]).unwrap_err();
    assert!(dirty_error.contains("task 2.2 worktree is dirty:"));
    fs::remove_file(conflict_worktrees[1].join("dirty.txt")).unwrap();
    let error = run_join_at(&target, &plan_path, "2", conflict_base, &[]).unwrap_err();
    assert!(error.contains("merge conflict: task 2.2 (a.txt)"));
    assert_eq!(
        git_text(&target, &["rev-parse", "HEAD"]).unwrap(),
        conflict_base
    );
    assert!(conflict_worktrees.iter().all(|path| path.exists()));
}

#[test]
#[allow(clippy::indexing_slicing)]
fn waves_declared_stamps_on_bind_backfills_live_rows_and_drops_on_unbind() {
    use serde_json::json;
    let dir = tempdir().unwrap();
    let three = dir.path().join("three.md");
    let flat = dir.path().join("flat.md");
    let waves = "waves:\n  - wave: 1\n    tasks: ['1.1']\n  - wave: 2\n    tasks: ['2.1']\n  - wave: 3\n    tasks: ['3.1']";
    fs::write(&three, plan(waves)).unwrap();
    fs::write(&flat, "---\nkind: quick-plan\n---\n\n## Changes\n").unwrap();
    let (three, flat) = (three.to_str().unwrap(), flat.to_str().unwrap());
    let raw = vec![
        json!({"id": "x-1", "status": "ready"}),
        json!({"id": "x-2", "status": "ready", "plan_path": three, "waves_declared": 9}),
        json!({"id": "x-3", "status": "in_progress", "plan_path": three}),
        json!({"id": "x-4", "status": "done", "plan_path": three}),
        json!({"id": "x-5", "status": "ready", "plan_path": three, "waves_declared": 3}),
        json!({"id": "x-6", "status": "design", "plan_path": three, "waves_declared": 0}),
    ];
    let mut entries = raw.clone();
    entries[0]["plan_path"] = json!(three);
    entries[1]["plan_path"] = json!(flat);
    entries[4].as_object_mut().unwrap().remove("plan_path");
    entries[5]["status"] = json!("ready");
    stamp_waves_declared(&raw, &mut entries, None);
    let stamped: Vec<&serde_json::Value> = entries.iter().map(|e| &e["waves_declared"]).collect();
    // A fresh bind and a rebind parse at once; a flat plan stamps 0 so it is
    // never parsed again; a live row missing the field backfills; a done row
    // waits; an unbound row drops the field; a status move re-reads a plan
    // whose strategy was written after the bind.
    assert_eq!(
        stamped,
        [
            &json!(3),
            &json!(0),
            &json!(3),
            &serde_json::Value::Null,
            &serde_json::Value::Null,
            &json!(3)
        ]
    );
    assert!(entries[4].get("waves_declared").is_none());
}
