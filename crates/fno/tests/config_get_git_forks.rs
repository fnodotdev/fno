//! `fno config get` forks `git worktree list --porcelain` at most once per
//! process.
//!
//! Every config read re-derives the candidate chain several times, and each
//! derivation used to re-ask the main checkout: a counting `git` shim on
//! PATH logged 9 forks for one `fno config get` (8 for `config set`, 2 for
//! `config unset`) on 2026-12-27. The memo on
//! `config_cli::canonical_repo_root` is the fix this test holds in place:
//! the shim log must stay non-empty (the shim really intercepted git, so an
//! env mistake cannot vacuously pass) and carry at most one worktree-list
//! line.

// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]

#[cfg(unix)]
mod shimmed {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::Command;

    /// First executable `git` on the caller's PATH, resolved before the shim
    /// dir goes on: the shim execs it, so every logged command still runs
    /// for real.
    fn real_git() -> PathBuf {
        let path = std::env::var("PATH").unwrap_or_default();
        for dir in path.split(':') {
            if dir.is_empty() {
                continue;
            }
            let candidate = PathBuf::from(dir).join("git");
            let executable = std::fs::metadata(&candidate)
                .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
                .unwrap_or(false);
            if executable {
                return candidate;
            }
        }
        panic!("no git on PATH to wrap");
    }

    #[test]
    fn one_config_get_runs_at_most_one_worktree_list() {
        let scratch = tempfile::tempdir().expect("scratch dir");
        let repo = scratch.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let init = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .expect("git init runs");
        assert!(init.success(), "git init failed");

        let real = real_git();
        let shim_dir = tempfile::tempdir().expect("shim dir");
        let shim = shim_dir.path().join("git");
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$FNO_TEST_GIT_LOG\"\nexec {:?} \"$@\"\n",
                real
            ),
        )
        .expect("shim script");
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("shim mode");

        // A developer env must not reach the child: `FNO_CONFIG`,
        // `FNO_REPO_ROOT`, `FNO_NO_CANONICAL_CONFIG` and friends each redirect
        // the read this test counts, and `GIT_DIR` / `GIT_WORK_TREE` /
        // `GIT_CONFIG_*` would point the child's git away from the scratch
        // repo. The clear below is load-bearing: `envs()` only adds or
        // overrides, so without `env_clear()` the inherited environment would
        // carry every one of these past the filter.
        let inherited: HashMap<String, String> = std::env::vars()
            .filter(|(key, _)| {
                !key.starts_with("FNO_")
                    && !key.starts_with("GIT_")
                    && key != "HOME"
                    && key != "PATH"
            })
            .collect();
        let path = std::env::var("PATH").unwrap_or_default();
        let log_path = scratch.path().join("gitlog.txt");
        let out = Command::new(env!("CARGO_BIN_EXE_fno"))
            .args(["config", "get", "project.id"])
            .current_dir(&repo)
            .env_clear()
            .envs(inherited)
            .env("HOME", scratch.path())
            .env("PATH", format!("{}:{}", shim_dir.path().display(), path))
            .env("FNO_TEST_GIT_LOG", &log_path)
            .output()
            .expect("fno config get runs");
        assert!(
            out.status.success(),
            "config get failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let log = std::fs::read_to_string(&log_path).unwrap_or_default();
        assert!(
            !log.is_empty(),
            "the shim log is empty: the shim never intercepted git, so this run proves nothing"
        );
        let lists = log
            .lines()
            .filter(|line| line.contains("worktree list --porcelain"))
            .count();
        assert!(
            lists <= 1,
            "expected at most one 'worktree list --porcelain', got {lists}:\n{log}"
        );
    }
}
