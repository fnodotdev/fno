use super::*;
use crate::provider::{CodexProvider, CreateContext, Provider, ResumeContext};

fn linked() -> GitDirs {
    GitDirs {
        shared: "/r/.git".into(),
        own: "/r/.git/worktrees/w".into(),
        worktree_homes: vec!["/state/worktrees".into()],
    }
}

fn files(definition: &Value) -> &Map<String, Value> {
    let files = definition.pointer("/filesystem");
    files
        .and_then(Value::as_object)
        .expect("a filesystem table")
}

/// What the profile says about `path`: the entry of the nearest folder that
/// has one, which is how codex resolves nested entries.
fn access<'a>(definition: &'a Value, path: &str) -> &'a str {
    let files = files(definition);
    Path::new(path)
        .ancestors()
        .find_map(|dir| files.get(dir.to_str().unwrap()))
        .or_else(|| files.get(":root"))
        .and_then(Value::as_str)
        .unwrap()
}

#[test]
fn a_linked_worker_writes_what_a_commit_needs_and_nothing_that_steers_git() {
    let granted = ["/state/db", "/state/worktrees"].map(String::from);
    let definition = definition_for(&linked(), &granted);
    for path in [
        "/r/.git/objects/ab/cd",
        "/r/.git/refs/heads/f",
        "/r/.git/logs/refs/heads/f",
        "/r/.git/packed-refs.lock",
        "/r/.git/fno-review-reads/x",
        "/r/.git/worktrees/w/index.lock",
        "/r/.git/worktrees/w/HEAD",
        "/r/.git/worktrees/w/rebase-merge/done",
        "/state/db/graph.db",
    ] {
        assert_eq!(access(&definition, path), "write", "{path}");
    }
    for path in [
        "/r/.git/config",
        "/r/.git/config.lock",
        "/r/.git/config.worktree",
        "/r/.git/hooks/post-commit",
        "/r/.git/info/attributes",
        "/r/.git/HEAD",
        "/r/.git/index",
        "/r/.git/rebase-merge/git-rebase-todo",
        "/r/.git/modules/lib/config",
        "/r/.git/anything-new",
        "/r/.git/refs/replace/ab",
        "/r/.git/objects/info/alternates",
        "/r/.git/worktrees/other/HEAD",
        "/r/.git/worktrees/w/commondir",
        "/r/.git/worktrees/w/gitdir",
        "/r/.git/worktrees/w/config.worktree",
        "/r/.git/worktrees/w/modules/lib/config",
        "/state/worktrees/fno/other/.git",
        "/elsewhere",
    ] {
        assert_eq!(access(&definition, path), "read", "{path}");
    }
    assert_eq!(
        files(&definition).get(":workspace_roots"),
        Some(&json!({".": "write", ".git": "read"})),
        "a deny wildcard here blocks every folder rename in the workspace"
    );
}

#[test]
fn a_worker_in_the_main_checkout_keeps_its_index_and_still_cannot_steer_git() {
    let git = GitDirs {
        shared: "/r/.git".into(),
        own: "/r/.git".into(),
        worktree_homes: vec!["/state/worktrees".into()],
    };
    let definition = definition_for(&git, &[]);
    for path in [
        "/r/.git/index.stash.7.lock",
        "/r/.git/HEAD",
        "/r/.git/refs/heads/f",
    ] {
        assert_eq!(access(&definition, path), "write", "{path}");
    }
    for path in [
        "/r/.git/config",
        "/r/.git/hooks/pre-push",
        "/r/.git/modules/lib/config",
        "/r/.git/branches/x",
        "/r/.git/remotes/x",
        "/r/.git/worktrees/other/HEAD",
        "/r/.git/refs/replace/ab",
    ] {
        assert_eq!(access(&definition, path), "read", "{path}");
    }
}

/// A caller names extra folders on a spawn. One inside a git dir would undo
/// the entry that protects it.
#[test]
fn a_granted_folder_inside_a_git_dir_is_dropped() {
    let named = [
        "/r/.git/hooks",
        "/r/.git",
        "/r/.git/worktrees/w/modules",
        "relative",
        "/r",
    ];
    let definition = definition_for(&linked(), &named.map(String::from));
    assert_eq!(access(&definition, "/r/.git/hooks/x"), "read");
    assert_eq!(access(&definition, "/r/.git/config"), "read");
    assert_eq!(access(&definition, "/r/.git/worktrees/w/modules/x"), "read");
    assert_eq!(access(&definition, "/r/src"), "write");
    assert!(!files(&definition).contains_key("relative"));
}

/// Every argv lane, as its own builder returns it with the profile in force.
#[test]
fn every_bounded_argv_lane_carries_the_profile_and_no_older_setting() {
    let repo = tempfile::tempdir().unwrap();
    let cwd = repo.path();
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(cwd)
        .status();
    assert!(made.is_ok_and(|status| status.success()));
    IN_FORCE.set(true);
    let create = CreateContext {
        name: "w".into(),
        message: "do it".into(),
        cwd: cwd.into(),
        from_name: None,
        session_id: None,
        yolo: false,
        reasoning_effort: None,
        append_system_prompt: None,
    };
    let resume = ResumeContext {
        session_id: "s".into(),
        message: "do it".into(),
        cwd: cwd.into(),
        from_name: None,
        yolo: false,
    };
    let pane = crate::pane_spawn::codex::build_wrapped(&crate::pane_spawn::PaneContext::simple(
        "codex",
        &cwd.to_string_lossy(),
    ));
    let typed = ["-c".to_string(), "sandbox_mode=workspace-write".into()];
    let lanes = [
        crate::codex_ask::build_argv_create(cwd, "do it", false, None, None, Some("/x"), &typed),
        crate::codex_ask::build_argv_resume(cwd, "s", "do it", false, None),
        CodexProvider.create_argv(&create),
        CodexProvider.resume_argv(&resume),
        pane.wrapped,
    ];
    IN_FORCE.set(false);
    for fenced in lanes {
        let is_flag = |token: &&String| *token != "--";
        let flags: Vec<&String> = fenced.iter().take_while(is_flag).collect();
        let selected = format!("default_permissions=\"{PROFILE}\"");
        assert!(flags.contains(&&selected), "{fenced:?}");
        assert!(flags.iter().any(|token| token.starts_with("permissions.")));
        for old in ["--sandbox", "--add-dir"] {
            assert!(
                !flags.iter().any(|token| *token == old),
                "{old}: {fenced:?}"
            );
        }
        assert!(
            !flags.iter().any(|token| token.starts_with("sandbox_")),
            "{fenced:?}"
        );
    }
}

#[test]
fn any_other_posture_keeps_its_argv() {
    for flags in [
        vec!["--dangerously-bypass-approvals-and-sandbox"],
        vec!["--sandbox", "read-only"],
        vec!["-c", "sandbox_mode='danger-full-access'"],
        vec!["--sandbox", "workspace-write", "-sdanger-full-access"],
        vec!["--sandbox", "workspace-write", "-s=danger-full-access"],
        vec!["-csandbox_mode=workspace-write", "-s", "read-only"],
        vec!["--model", "m"],
    ] {
        let argv: Vec<String> = ["codex", "exec"]
            .into_iter()
            .chain(flags)
            .chain(["--", "--sandbox workspace-write"])
            .map(String::from)
            .collect();
        let kept = fence_argv_with(argv.clone(), |_| panic!("not a bounded argv"));
        assert_eq!(kept, argv);
    }
}

/// codex reads `--sandbox` before the config key, so a stray key does not
/// change what the worker runs with.
#[test]
fn a_config_key_cannot_drop_the_profile_of_a_bounded_flag() {
    let argv = [
        "codex",
        "-sworkspace-write",
        "-csandbox_mode='read-only'",
        "--",
        "-s",
    ];
    let define = |_: &[String]| Some(definition_for(&linked(), &[]));
    let fenced = fence_argv_with(argv.map(String::from).to_vec(), define);
    let mut wanted = vec!["codex".to_string()];
    wanted.extend(argv_tokens(&definition_for(&linked(), &[])));
    wanted.extend(["--".to_string(), "-s".to_string()]);
    assert_eq!(fenced, wanted);
}

#[test]
fn a_request_cannot_replace_the_profile_with_its_own_config() {
    let definition = definition_for(&linked(), &[]);
    let mut params = json!({
        "cwd": "/w",
        "sandbox": "workspace-write",
        "config": {
            "model_reasoning_effort": "high",
            "default_permissions": ":danger-full-access",
            "permissions": {PROFILE: {"filesystem": {":root": "write"}}},
            "permissions.fno-bounded.filesystem": {":root": "write"},
            "sandbox_workspace_write.writable_roots": ["/"],
        }
    });
    fence_params(&mut params, &definition);
    assert_eq!(
        params,
        json!({
            "cwd": "/w",
            "permissions": PROFILE,
            "config": {
                "model_reasoning_effort": "high",
                "permissions": {PROFILE: definition},
            }
        })
    );
}

#[test]
fn only_a_reply_that_names_the_profile_counts_as_fenced() {
    let named = |id: Value| json!({"id": 1, "result": {"activePermissionProfile": id}}).to_string();
    assert!(reply_is_fenced(&named(
        json!({"id": PROFILE, "extends": null})
    )));
    assert!(!reply_is_fenced(&named(json!({"id": ":workspace"}))));
    assert!(!reply_is_fenced(&named(Value::Null)));
    assert!(!reply_is_fenced(r#"{"id":1,"result":{}}"#));
    assert!(!reply_is_fenced(r#"{"id":1,"error":{"message":"no"}}"#));
}

/// A server that ignores the profile can bring a bounded thread back with full
/// access. Its turns must not repeat that.
#[test]
fn a_bounded_resume_never_echoes_full_access() {
    let reply = |kind: &str| json!({"id": 1, "result": {"sandbox": {"type": kind}}}).to_string();
    let resumed = crate::codex_thread::resumed_sandbox;
    assert_eq!(resumed(true, &reply("dangerFullAccess")), None);
    for (asked, kind) in [(true, "workspaceWrite"), (false, "dangerFullAccess")] {
        assert_eq!(resumed(asked, &reply(kind)), Some(json!({"type": kind})));
    }
}

#[test]
fn the_profile_starts_at_the_lowest_measured_codex() {
    assert!(version_supported(Some(MIN_VERSION)));
    assert!(version_supported(Some("1.0.0")));
    assert!(!version_supported(Some("0.178.9")));
    assert!(!version_supported(None));
}

#[test]
fn a_definition_survives_the_trip_through_a_config_flag() {
    let definition = definition_for(&linked(), &["/a \"b\" = {c}/d".into()]);
    let parsed: toml::Table = toml::from_str(&definition_token(&definition)).unwrap();
    let parsed = serde_json::to_value(&parsed).unwrap();
    assert_eq!(parsed, json!({"permissions": {PROFILE: definition}}));
}

#[test]
fn only_a_pane_that_resumes_on_the_shared_server_loads_its_thread_first() {
    let argv = |line: &str| line.split(' ').map(String::from).collect::<Vec<_>>();
    assert_eq!(
        remote_resume_thread(&argv("codex -c a=b resume t-1 --remote unix://")),
        Some("t-1")
    );
    assert_eq!(remote_resume_thread(&argv("codex resume t-1")), None);
    assert_eq!(remote_resume_thread(&argv("codex --remote unix://")), None);
    assert_eq!(remote_resume_thread(&argv("claude --resume t-1")), None);
}
