use super::*;
use crate::provider::{CodexProvider, CreateContext, Provider, ResumeContext};

fn linked() -> GitDirs {
    GitDirs {
        shared: "/r/.git".into(),
        own: "/r/.git/worktrees/w".into(),
        homes: vec!["/state/worktrees".into()],
        others: Vec::new(),
        workspace: None,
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
    let definition = definition_for(&linked(), &Asked::roots(granted.to_vec()));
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
        ..linked()
    };
    let definition = definition_for(&git, &Asked::default());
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
        "/r",
    ];
    let asked = Asked::roots(named.map(String::from).to_vec());
    let definition = definition_for(&linked(), &asked);
    assert_eq!(access(&definition, "/r/.git/hooks/x"), "read");
    assert_eq!(access(&definition, "/r/.git/config"), "read");
    assert_eq!(access(&definition, "/r/.git/worktrees/w/modules/x"), "read");
    assert_eq!(access(&definition, "/r/src"), "write");
}

fn git(dir: &Path, args: &[&str]) {
    let ran = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status();
    assert!(ran.is_ok_and(|status| status.success()), "git {args:?}");
}

/// The final profile, with the worker's real grants, against the resolver that
/// places worktrees: for each policy and harness, another worktree there is
/// read-only and the worker's own is not.
#[test]
fn no_place_the_resolver_knows_is_writable_but_the_workers_own_worktree() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".fno")).unwrap();
    std::fs::create_dir_all(root.join("state/spaces")).unwrap();
    // The claims store sits in a second state root, which is granted too.
    std::fs::create_dir_all(root.join("claims/.fno/spaces")).unwrap();
    let claims = root.join("claims");
    let _claims = crate::claims::EnvVarGuard::set("FNO_CLAIMS_ROOT", claims.to_str().unwrap());
    let _codex = crate::claims::EnvVarGuard::set("CODEX_HOME", root.to_str().unwrap());
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
    let state = format!("state_dir = \"{}\"\n", root.join("state").display());
    let base = root.join("state/db/custom");
    let configs = [
        String::new(),
        "[worktree]\npolicy = \"external\"\n".into(),
        format!("[paths]\nworktrees_base = \"{}\"\n", base.display()),
    ];
    for (n, config) in configs.iter().enumerate() {
        std::fs::write(repo.join(".fno/config.toml"), format!("{state}{config}")).unwrap();
        for harness in [None, Some("codex"), Some("claude")] {
            let placed = crate::worktree::policy::resolve(&repo, harness).unwrap();
            let place = placed.place(&repo, harness);
            let own = place.join(format!("w{n}-{}", harness.unwrap_or("none")));
            let made = own.to_str().unwrap();
            git(&repo, &["worktree", "add", "-q", "--detach", made]);
            let nested = format!("{made}/.claude/worktrees/nested");
            git(&repo, &["worktree", "add", "-q", "--detach", &nested]);
            for cwd in [&repo, &own] {
                let mut granted = crate::provider::codex_writable_roots(cwd);
                granted.extend(["spaces", "worktrees", "db"].map(|name| {
                    let dir = root.join("state").join(name);
                    dir.to_string_lossy().into_owned()
                }));
                let mut profile = definition(cwd, Asked::roots(granted)).unwrap();
                // codex makes the workspace writable, below any nearer entry.
                let files = profile.pointer_mut("/filesystem").unwrap();
                let files = files.as_object_mut().unwrap();
                files.insert(cwd.to_string_lossy().into_owned(), json!("write"));
                let path = |tail: &str| place.join(tail).to_string_lossy().into_owned();
                for other in ["other/.git", "other/src/a.rs", "new"] {
                    let other = path(other);
                    assert_eq!(
                        access(&profile, &other),
                        "read",
                        "{config}{harness:?} {other}"
                    );
                }
                for state in ["state", "claims/.fno"] {
                    for base in ["spaces/worktrees", "worktrees"] {
                        let other = root.join(state).join(base).join("b/w/.git");
                        assert_eq!(access(&profile, other.to_str().unwrap()), "read");
                    }
                }
                let nested = own.join(".claude/worktrees/nested/.git");
                assert_eq!(access(&profile, nested.to_str().unwrap()), "read");
                let mine = if cwd == &own { "write" } else { "read" };
                assert_eq!(access(&profile, &format!("{made}/src/a.rs")), mine);
                assert_eq!(access(&profile, &format!("{made}/.git")), "read");
            }
            // From a subfolder the older setting reached the rest of the
            // worktree only through a state grant.
            let below = own.join("src");
            std::fs::create_dir_all(&below).unwrap();
            let profile = definition(&below, Asked::default()).unwrap();
            let is_granted = own.starts_with(root.join("state"));
            let rest = if is_granted { "write" } else { "read" };
            assert_eq!(access(&profile, &format!("{made}/a.rs")), rest, "{made}");
            if !is_granted {
                assert_eq!(access(&profile, &format!("{made}/src/a.rs")), "write");
            }
        }
    }
}

/// codex reads none of its older sandbox table under a profile, so what a
/// person set there or typed on the spawn has to come through the definition.
#[test]
fn the_older_table_still_limits_and_grants_what_a_person_asked_for() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    for dir in ["repo/.codex", "shared", "mine"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    git(&repo, &["init", "-q"]);
    let _codex = crate::claims::EnvVarGuard::set("CODEX_HOME", root.to_str().unwrap());
    let table = "[sandbox_workspace_write]\nnetwork_access = false\n";
    let home = format!("{table}exclude_slash_tmp = true\nwritable_roots = [\"mine\"]\n");
    std::fs::write(root.join("config.toml"), home).unwrap();
    let project =
        "[sandbox_workspace_write]\nexclude_tmpdir_env_var = true\nwritable_roots = [\"/\"]\n";
    let project_file = repo.join(".codex/config.toml");
    std::fs::write(&project_file, project).unwrap();
    let network = |profile: &Value| profile.pointer("/network/enabled").cloned();
    let at = |name: &str| root.join(name).to_string_lossy().into_owned();

    let asked = Asked::roots(vec!["../shared".into()]);
    let profile = definition(&repo, asked).unwrap();
    assert!(!files(&profile).contains_key(":slash_tmp"));
    assert!(!files(&profile).contains_key(":tmpdir"));
    assert_eq!(access(&profile, &at("mine/x")), "write");
    assert_eq!(access(&profile, &at("shared/x")), "write");
    assert_eq!(access(&profile, &at("elsewhere")), "read");
    assert_eq!(network(&profile), Some(json!(true)), "fno turns it on");

    std::fs::remove_file(root.join("config.toml")).unwrap();
    std::fs::remove_file(project_file).unwrap();
    let key = |name: &str| format!("sandbox_workspace_write.{name}");
    let typed = [
        "codex".to_string(),
        "-sworkspace-write".into(),
        format!("-c{}=true", key("network_access")),
        format!("-c{}=false", key("network_access")),
        format!("-c{}=true", key("exclude_slash_tmp")),
        format!("-c{}=['{}']", key("writable_roots"), at("mine")),
    ];
    let mut asked = None;
    fence_argv_with(typed.to_vec(), |found| {
        asked = Some(found);
        None
    });
    let profile = definition(&repo, asked.unwrap()).unwrap();
    assert_eq!(network(&profile), Some(json!(false)));
    assert!(!files(&profile).contains_key(":slash_tmp"));
    assert!(files(&profile).contains_key(":tmpdir"));
    assert_eq!(access(&profile, &at("mine/x")), "write");

    let config = Map::from_iter([
        (key("exclude_slash_tmp"), json!(true)),
        (key("network_access"), json!(false)),
    ]);
    let profile = definition(&repo, Asked::in_map(Some(&config))).unwrap();
    assert!(!files(&profile).contains_key(":slash_tmp"));
    assert_eq!(network(&profile), Some(json!(true)), "a thread needs it");
}

/// A git that does not answer is not the same as no repo, and a worktree that
/// is gone costs no entry.
#[test]
fn the_line_names_the_reason_and_a_deleted_worktree_gets_no_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    assert!(no_profile_note(&root).contains("is not in a git repo"));
    git(&root, &["init", "-q"]);
    assert!(no_profile_note(&root).contains("git gave no answer"));
    for (name, exists) in [("here", true), ("gone", false)] {
        let entry = root.join(".git/worktrees").join(name);
        std::fs::create_dir_all(&entry).unwrap();
        let worktree = root.join(name);
        std::fs::write(
            entry.join("gitdir"),
            worktree.join(".git").to_str().unwrap(),
        )
        .unwrap();
        if exists {
            std::fs::create_dir_all(&worktree).unwrap();
        }
    }
    assert_eq!(
        listed_worktrees(&root.join(".git")),
        vec![root.join("here")]
    );
}

#[test]
fn a_recorded_grant_never_widens_a_saved_threads_profile() {
    let list = |roots: &[&str]| roots.iter().map(|r| r.to_string()).collect::<Vec<_>>();
    let today = list(&["/n/state/db", "/n/plans"]);
    let recorded = list(&["/n/state", "/n/typed/x", "/n/dropped"]);
    assert_eq!(
        common_roots(&today, &recorded, &list(&["/n/typed"])),
        list(&["/n/state/db", "/n/typed/x"])
    );
}

/// Every argv lane, as its own builder returns it with the profile in force.
#[test]
fn every_bounded_argv_lane_carries_the_profile_and_no_older_setting() {
    let repo = tempfile::tempdir().unwrap();
    let cwd = repo.path();
    git(cwd, &["init", "-q"]);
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
        assert!(flags
            .iter()
            .any(|token| *token == "shell_environment_policy.set.GIT_CONFIG_COUNT=\"2\""));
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
    let define = |_: Asked| Some(definition_for(&linked(), &Asked::default()));
    let fenced = fence_argv_with(argv.map(String::from).to_vec(), define);
    let mut wanted = vec!["codex".to_string()];
    wanted.extend(argv_tokens(&definition_for(&linked(), &Asked::default())));
    wanted.extend(["--".to_string(), "-s".to_string()]);
    assert_eq!(fenced, wanted);
}

#[test]
fn a_request_cannot_replace_the_profile_with_its_own_config() {
    let definition = definition_for(&linked(), &Asked::default());
    let mut params = json!({
        "cwd": "/w",
        "sandbox": "workspace-write",
        "config": {
            "model_reasoning_effort": "high",
            "default_permissions": ":danger-full-access",
            "permissions": {PROFILE: {"filesystem": {":root": "write"}}},
            "permissions.fno-bounded.filesystem": {":root": "write"},
            "sandbox_workspace_write.writable_roots": ["/"],
            "shell_environment_policy": {"set": {"MINE": "1"}},
        }
    });
    fence_params(&mut params, &definition);
    let mut env = Map::from_iter([("MINE".to_string(), json!("1"))]);
    env.extend(GIT_SETTINGS.map(|(name, value)| (name.to_string(), json!(value))));
    assert_eq!(
        params,
        json!({
            "cwd": "/w",
            "permissions": PROFILE,
            "config": {
                "model_reasoning_effort": "high",
                "permissions": {PROFILE: definition},
                "shell_environment_policy": {"set": env},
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
    let asked = Asked::roots(vec!["/a \"b\" = {c}/d".into()]);
    let definition = definition_for(&linked(), &asked);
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
