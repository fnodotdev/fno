use super::*;

fn decide_with(
    repo_exit: i32,
    non_git: bool,
    ensure_stdout: &str,
    ensure_stderr: &str,
) -> (Value, Option<String>) {
    // Drives `decide` under the crate's env lock (set_var races across
    // parallel tests) over a temp git repo with a fake `fno` honored
    // through FNO_BIN (the fno_bin resolution).
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .status()
        .unwrap();
    let bin = crate::write_exec_stub(
            dir.path(),
            "fno",
            &format!(
                "#!/bin/sh\ncat >/dev/null\necho '{ensure_stdout}'\necho '{ensure_stderr}' >&2\nexit {}\n",
                repo_exit
            ),
        );
    let _fno_bin = crate::claims::EnvVarGuard::set("FNO_BIN", bin.to_str().unwrap());
    let plain = tempfile::tempdir().unwrap();
    let cwd = if non_git {
        plain.path().to_path_buf()
    } else {
        dir.path().to_path_buf()
    };
    let payload = json!({
        "recorded_cwd": cwd.to_string_lossy(),
        "node": "x-eeee",
        "harness": "claude",
    });
    // `plain` stays bound until decide returns, so the non-git cwd the
    // git call reads is still on disk.
    decide(&payload)
}

#[test]
fn an_ensure_refusal_holds() {
    let (answer, receipt) = decide_with(1, false, "", "");
    assert!(answer.get("hold").is_some(), "{answer}");
    assert!(receipt.is_none());
}

#[test]
fn an_ensure_success_answers_the_path_and_names_the_resume() {
    let (answer, receipt) = decide_with(
        0,
        false,
        "/wt/x-eeee",
        "worktree ensure: reusing ... created=false",
    );
    assert_eq!(answer, json!({ "workdir": "/wt/x-eeee", "created": false }));
    assert_eq!(
        receipt.as_deref(),
        Some("fno agent spawn: resuming x-eeee in its existing worktree /wt/x-eeee")
    );
    // The venv guard rides the same success contract: a clean tree (or the
    // canonical checkout itself) answers the path, a tree aliasing the
    // canonical venv holds instead.
    let canon = tempfile::tempdir().unwrap();
    let wt = tempfile::tempdir().unwrap();
    let venv = wt.path().join("cli/.venv");
    std::fs::create_dir_all(&venv).unwrap();
    assert_eq!(
        canonical_venv_risk(wt.path(), Some(canon.path()), None),
        None
    );
    assert_eq!(
        canonical_venv_risk(canon.path(), Some(canon.path()), None),
        None
    );
    std::fs::remove_dir(&venv).unwrap();
    std::os::unix::fs::symlink(canon.path().join("cli/.venv"), &venv).unwrap();
    let risk = canonical_venv_risk(wt.path(), Some(canon.path()), None);
    assert!(
        risk.as_deref()
            .is_some_and(|r| r.contains("symlinks cli/.venv")),
        "{risk:?}"
    );
    std::fs::remove_file(&venv).unwrap();
    let env_canon: std::ffi::OsString = canon.path().join("cli/.venv").into();
    let risk = canonical_venv_risk(wt.path(), Some(canon.path()), Some(&env_canon));
    assert!(
        risk.as_deref()
            .is_some_and(|r| r.contains("UV_PROJECT_ENVIRONMENT")),
        "{risk:?}"
    );
    let env_elsewhere: std::ffi::OsString = "~/no-such-venv".into();
    assert_eq!(
        canonical_venv_risk(wt.path(), Some(canon.path()), Some(&env_elsewhere)),
        None
    );
}

#[test]
fn a_created_true_stamp_answers_fresh() {
    let (answer, receipt) = decide_with(
        0,
        false,
        "/wt/x-eeee",
        "worktree ensure: fresh worktree at /wt/x-eeee created=true",
    );
    assert_eq!(answer, json!({ "workdir": "/wt/x-eeee", "created": true }));
    // A mint is not a resume, so the reuse receipt stays silent.
    assert_eq!(receipt, None);
}

#[test]
fn ensure_node_workdir_surfaces_the_stamp() {
    // The typed answer the two cwd decisions read carries the same stamp:
    // a reuse stderr answers created=false, a mint answers true, and a
    // legacy ensure without the stamp reads not-fresh (today's behavior).
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for (stderr, expect_created) in [
        ("worktree ensure: reusing ... created=false", false),
        (
            "worktree ensure: fresh worktree at /wt/x-eeee created=true",
            true,
        ),
        ("", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        let bin = crate::write_exec_stub(
            dir.path(),
            "fno",
            &format!("#!/bin/sh\ncat >/dev/null\necho '/wt/x-eeee'\necho '{stderr}' >&2\nexit 0\n"),
        );
        let _fno_bin = crate::claims::EnvVarGuard::set("FNO_BIN", bin.to_str().unwrap());
        let workdir = ensure_node_workdir(dir.path(), "x-eeee", "claude").unwrap();
        assert_eq!(workdir.path, PathBuf::from("/wt/x-eeee"));
        assert_eq!(workdir.created, expect_created, "stderr: {stderr}");
    }
}

#[test]
fn a_picked_branch_rides_the_ensure_argv() {
    // AC8-HP: a non-empty payload branch appends `--branch <branch>` to
    // the ensure argv; the callers that name no branch (the node-seeded
    // spawn, the codex lane) keep today's exact argv.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .status()
        .unwrap();
    let args = dir.path().join("ensure-args");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\necho /wt/branch-target\n",
        args.display()
    );
    let bin = crate::write_exec_stub(dir.path(), "fno", &script);
    let _fno_bin = crate::claims::EnvVarGuard::set("FNO_BIN", bin.to_str().unwrap());
    let payload = json!({
        "recorded_cwd": dir.path().to_string_lossy(),
        "node": "x-eeee",
        "harness": "claude",
        "branch": "feature/x",
    });
    let (answer, _receipt) = decide(&payload);
    assert_eq!(
        answer,
        json!({ "workdir": "/wt/branch-target", "created": false })
    );
    let recorded = std::fs::read_to_string(&args).unwrap();
    let recorded: Vec<String> = recorded.lines().map(str::to_string).collect();
    // The Rust front owns this door: the Python CLI has no `agents` or
    // `workspace` group, so any other head exits 2 on every node seat.
    assert_eq!(recorded[..4], ["agents", "workspace", "worktree", "ensure"]);
    let branch_pos = recorded
        .iter()
        .position(|a| a == "--branch")
        .expect("--branch rides the ensure argv");
    assert_eq!(
        recorded.get(branch_pos + 1).map(String::as_str),
        Some("feature/x")
    );
}

#[test]
fn ensure_timeout_refusal_is_retried_once() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .status()
        .unwrap();
    let marker = dir.path().join("attempted");
    let script = format!(
        "#!/bin/sh\nif [ ! -f '{}' ]; then touch '{}'; echo 'worktree ensure timed out' >&2; exit 1; fi\necho /wt/x-eeee\n",
        marker.display(),
        marker.display()
    );
    let bin = crate::write_exec_stub(dir.path(), "fno", &script);
    let _fno_bin = crate::claims::EnvVarGuard::set("FNO_BIN", bin.to_str().unwrap());
    let payload = json!({"recorded_cwd": dir.path(), "node": "x-eeee", "harness": "codex"});
    let (answer, _) = decide(&payload);
    assert_eq!(
        answer.pointer("/workdir").and_then(Value::as_str),
        Some("/wt/x-eeee")
    );
}
