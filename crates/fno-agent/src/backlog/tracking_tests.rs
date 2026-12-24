// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("git {args:?} in {dir:?} did not run: {e}"));
    assert!(
        out.status.success(),
        "git {args:?} in {dir:?} failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
}

fn git_available() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok()
}

fn tmp(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "fno-tracking-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// One table over every `chosen` case the plan names: fresh home, a scratch
/// repo, a repo with `project.id`, a worktree of a tracked repo, a separate
/// git repo nested in a registered folder, an unparseable config, a
/// work-map row alone with no linked pull request, and a work-map row plus
/// a graph node that has one (D4258's grandfather rule).
#[test]
fn chosen_reads_the_eight_cases_right() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let ambient_home = tmp("ambient-home");
    let _home = crate::claims::EnvVarGuard::set("HOME", ambient_home.to_str().unwrap());
    let _cfg = crate::claims::EnvVarGuard::unset("FNO_CONFIG");
    let _global = crate::claims::EnvVarGuard::unset("FNO_GLOBAL_SETTINGS_PATH");
    let _state = crate::claims::EnvVarGuard::unset("FNO_STATE_DIR");

    // 1. Fresh home: no config, no graph, cwd IS $HOME - the local-config
    // check is skipped entirely and there is nothing else to say On.
    {
        let fresh_home = tmp("fresh-home");
        let _home = crate::claims::EnvVarGuard::set("HOME", fresh_home.to_str().unwrap());
        assert_eq!(
            chosen(&fresh_home),
            Choice::Off,
            "a fresh home is not tracked"
        );
    }

    // 2. A scratch repo: no `.fno`, no git, no work-map row.
    {
        let scratch = tmp("scratch-repo");
        assert_eq!(
            chosen(&scratch),
            Choice::Off,
            "a scratch repo is not tracked"
        );
    }

    // 3. A repo config with a non-empty project.id: On.
    {
        let repo = tmp("repo-with-id");
        std::fs::create_dir_all(repo.join(".fno")).unwrap();
        std::fs::write(
            repo.join(".fno").join("config.toml"),
            "[project]\nid = \"demo\"\n",
        )
        .unwrap();
        assert_eq!(
            chosen(&repo),
            Choice::On,
            "a repo project id turns tracking on"
        );
    }

    // 4. A worktree of a tracked repo reads tracked through the main
    // checkout fallback.
    if git_available() {
        let main = tmp("tracked-main");
        git(&main, &["init", "-q"]);
        git(&main, &["config", "user.email", "t@t"]);
        git(&main, &["config", "user.name", "t"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
        std::fs::create_dir_all(main.join(".fno")).unwrap();
        std::fs::write(
            main.join(".fno").join("config.toml"),
            "[project]\nid = \"tracked\"\n",
        )
        .unwrap();
        let worktree = tmp("tracked-wt-base").join("wt");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                worktree.to_str().unwrap(),
                "-b",
                "feat",
            ],
        );
        assert_eq!(
            chosen(&worktree),
            Choice::On,
            "a worktree of a tracked repo reads tracked through the main checkout"
        );
    }

    // 5. A separate git repo nested inside a registered (tracked) folder
    // reads untracked: identity never walks up past a differing repo.
    {
        let outer = tmp("outer-registered");
        std::fs::create_dir_all(outer.join(".fno")).unwrap();
        std::fs::write(
            outer.join(".fno").join("config.toml"),
            "[project]\nid = \"outer\"\n",
        )
        .unwrap();
        let inner = outer.join("nested");
        std::fs::create_dir_all(&inner).unwrap();
        if git_available() {
            git(&inner, &["init", "-q"]);
        }
        assert_eq!(
            chosen(&inner),
            Choice::Off,
            "a separate git repo nested in a registered folder stays untracked"
        );
    }

    // 6. A config that exists but will not parse: Unreadable, naming the path.
    {
        let repo = tmp("bad-config");
        std::fs::create_dir_all(repo.join(".fno")).unwrap();
        let bad = repo.join(".fno").join("config.toml");
        std::fs::write(&bad, "not = [ valid toml").unwrap();
        assert_eq!(chosen(&repo), Choice::Unreadable(bad));
    }

    // 7 & 8: the work map alone (D4258's grandfather rule) - a row with no
    // linked pull request stays untracked; a row whose project has a node
    // carrying one turns tracking on.
    {
        let no_pr_dir = tmp("work-map-no-pr");
        let with_pr_dir = tmp("work-map-with-pr");
        let cfg_dir = tmp("work-map-config");
        let cfg = cfg_dir.join("config.toml");
        std::fs::write(
            &cfg,
            format!(
                "[[work.workspaces.main.projects]]\nname = \"no-pr-proj\"\npath = \"{}\"\n\n\
                 [[work.workspaces.main.projects]]\nname = \"with-pr-proj\"\npath = \"{}\"\n",
                no_pr_dir.display(),
                with_pr_dir.display(),
            ),
        )
        .unwrap();
        let _cfg_guard = crate::claims::EnvVarGuard::set("FNO_CONFIG", cfg.to_str().unwrap());

        let state_dir = tmp("work-map-state");
        let _state_guard =
            crate::claims::EnvVarGuard::set("FNO_STATE_DIR", state_dir.to_str().unwrap());
        let graph = crate::backlog::settings::graph_path_at(Some(&no_pr_dir));
        std::fs::create_dir_all(graph.parent().unwrap()).unwrap();
        crate::backlog::graph_store::seed_rows(
            &graph,
            &[
                serde_json::json!({
                    "id": "x-nopr", "slug": "x-nopr", "title": "No PR", "type": "feature",
                    "status": "idea", "priority": "p2", "domain": "code",
                    "project": "no-pr-proj",
                }),
                serde_json::json!({
                    "id": "x-withpr", "slug": "x-withpr", "title": "With PR", "type": "feature",
                    "status": "idea", "priority": "p2", "domain": "code",
                    "project": "with-pr-proj", "pr_number": 42,
                }),
            ],
        )
        .unwrap();

        assert_eq!(
            chosen(&no_pr_dir),
            Choice::Off,
            "a work-map row alone, with no linked pull request, stays untracked (D4258)"
        );
        assert_eq!(
            chosen(&with_pr_dir),
            Choice::On,
            "a work-map row whose project has a node with a pull request turns tracking on"
        );
    }

    // 9. A dotfiles HOME: the home folder is itself a git repo, and its
    // global `.fno/config.toml` carries `backlog.id_prefix` the way `fno
    // config setup` writes it. A plain subfolder with no `.git` of its own
    // resolves its main-checkout root to HOME itself; that must not make
    // the global file read as that subfolder's repo config (D4258: install
    // never turns tracking on).
    if git_available() {
        let home_repo = tmp("dotfiles-home");
        git(&home_repo, &["init", "-q"]);
        git(&home_repo, &["config", "user.email", "t@t"]);
        git(&home_repo, &["config", "user.name", "t"]);
        git(&home_repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
        std::fs::create_dir_all(home_repo.join(".fno")).unwrap();
        std::fs::write(
            home_repo.join(".fno").join("config.toml"),
            "[backlog]\nid_prefix = \"demo\"\n",
        )
        .unwrap();
        let _home = crate::claims::EnvVarGuard::set("HOME", home_repo.to_str().unwrap());
        let sub = home_repo.join("projects").join("plain-repo");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(
            chosen(&sub),
            Choice::Off,
            "a subfolder of a dotfiles HOME repo must not read the global config as its own"
        );
    }
}
