use super::*;
use crate::provider::{CodexProvider, CreateContext, Provider, ResumeContext};

fn linked() -> GitDirs {
    GitDirs {
        shared: "/r/.git".into(),
        own: "/r/.git/worktrees/w".into(),
        homes: vec!["/state/worktrees".into()],
        others: Vec::new(),
        top: None,
        config: Vec::new(),
    }
}

const OPEN: Open = Open {
    tmpdir: true,
    network: true,
};

fn named(table: Value) -> Profile {
    let name = format!("{PREFIX}-1");
    Profile {
        name,
        table,
        temp: None,
        ssh: None,
    }
}

/// Puts a stand-in for codex first on `PATH`. It answers the question about the
/// older table from the arguments, as codex does.
fn codex_stub(dir: &Path, script: &str) -> crate::claims::EnvVarGuard {
    crate::write_exec_stub(dir, "codex", &format!("#!/bin/sh\n{script}\n"));
    let path = crate::path_with(dir);
    crate::claims::EnvVarGuard::set("PATH", path.to_str().unwrap())
}

/// The profile of a worker in a folder no entry names.
fn made(git: &GitDirs, roots: &[&str]) -> Value {
    let roots: Vec<String> = roots.iter().map(|root| root.to_string()).collect();
    let sockets = Sockets::default();
    definition_for(git, Path::new("/w"), &roots, OPEN, None, &sockets)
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
    let definition = made(&linked(), &["/state/db", "/state/worktrees"]);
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
    let definition = made(&git, &[]);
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

/// codex mounts what is there on Linux. For a file that is not, it makes an
/// empty one in the person's repository, and git then fails there.
#[test]
fn on_linux_a_linked_worker_locks_gits_files_and_no_missing_one_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let shared = tmp.path().canonicalize().unwrap().join(".git");
    let own = shared.join("worktrees/w");
    std::fs::create_dir_all(shared.join("hooks")).unwrap();
    std::fs::create_dir_all(&own).unwrap();
    for file in [shared.join("config"), own.join("commondir")] {
        std::fs::write(file, "").unwrap();
    }
    let git = GitDirs {
        shared: shared.clone(),
        own,
        ..linked()
    };
    crate::codex_hidden::MOUNTS.set(true);
    let definition = made(&git, &[]);
    crate::codex_hidden::MOUNTS.set(false);
    let at = |name: &str| shared.join(name).to_string_lossy().into_owned();
    for name in ["packed-refs.lock", "refs/heads/f", "worktrees/w/HEAD"] {
        assert_eq!(access(&definition, &at(name)), "write", "{name}");
    }
    for name in [
        "config",
        "hooks/x",
        "worktrees/o/HEAD",
        "worktrees/w/commondir",
    ] {
        assert_eq!(access(&definition, &at(name)), "read", "{name}");
    }
    for missing in ["commondir", "refs/replace", "objects/info/alternates"] {
        assert!(!files(&definition).contains_key(&at(missing)), "{missing}");
    }
    assert_eq!(
        definition.pointer("/network"),
        Some(&json!({"enabled": true}))
    );
}

/// A caller names extra folders on a spawn. One inside a git dir would undo
/// the entry that protects it.
#[test]
fn a_granted_folder_inside_a_git_dir_is_dropped() {
    // Of the temp folders, a worker writes its own, whatever else it writes.
    let own = Path::new("/w/state/tmp/a");
    let w = Path::new("/w");
    let sockets = Sockets::default();
    let wide = definition_for(&linked(), w, &["/w".into()], OPEN, Some(own), &sockets);
    assert_eq!(access(&wide, "/w/state/tmp/a/x"), "write");
    assert_eq!(access(&wide, "/w/state/tmp/b"), "read");
    assert_eq!(access(&wide, "/w/x"), "write");
    let named = [
        "/r/.git/hooks",
        "/r/.git",
        "/r/.git/worktrees/w/modules",
        "/r",
    ];
    let definition = made(&linked(), &named);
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

/// A repo can hold fno's own state. The parts that no grant reaches are closed
/// there too, and the rest of the repo is not.
#[test]
fn a_workspace_that_holds_the_state_root_leaves_its_protected_parts_closed() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().canonicalize().unwrap();
    git(&repo, &["init", "-q"]);
    let state = repo.join("state");
    std::fs::create_dir_all(state.join("trust")).unwrap();
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", state.to_str().unwrap());
    let mut profile = definition(&repo, &[], OPEN).unwrap().table;
    let files = profile.pointer_mut("/filesystem").unwrap();
    let files = files.as_object_mut().unwrap();
    files.insert(repo.to_string_lossy().into_owned(), json!("write"));
    let says = |path: &str| access(&profile, repo.join(path).to_str().unwrap());
    assert_eq!(says("state/trust/trust.db"), "read");
    assert_eq!(says("state/config.toml"), "read");
    assert_eq!(says("src/a.rs"), "write");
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
    std::fs::create_dir_all(root.join("state/spaces")).unwrap();
    // The claims store sits in a second state root, which is granted too.
    let other = root.join("other");
    let _claims = crate::claims::EnvVarGuard::set("FNO_CLAIMS_ROOT", other.to_str().unwrap());
    let claims = crate::claims_root::global_claims_dir().unwrap();
    let second = claims.parent().unwrap();
    std::fs::create_dir_all(second.join("spaces")).unwrap();

    std::fs::create_dir_all(repo.join(".fno")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
    let state = format!("state_dir = \"{}\"\n", root.join("state").display());
    let base = root.join("state/db/custom");
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let _home = crate::claims::EnvVarGuard::set("CODEX_HOME", home.to_str().unwrap());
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
            let nested = crate::worktree::policy::native_base(&own).join("nested");
            let at = nested.to_str().unwrap();
            git(&repo, &["worktree", "add", "-q", "--detach", at]);
            let grants = |cwd: &Path| {
                let mut granted = crate::provider::codex_writable_roots(cwd);
                granted.extend(["spaces", "worktrees", "db"].map(|name| {
                    let dir = root.join("state").join(name);
                    dir.to_string_lossy().into_owned()
                }));
                granted
            };
            for cwd in [&repo, &own] {
                let mut profile = definition(cwd, &grants(cwd), OPEN).unwrap().table;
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
                let job = crate::paths_cli::job_worktrees(&repo).join("job/src/a.rs");
                assert_eq!(access(&profile, job.to_str().unwrap()), "read");
                for state in [&root.join("state"), second] {
                    for base in ["spaces/worktrees", "worktrees"] {
                        let other = state.join(base).join("b/w/.git");
                        assert_eq!(access(&profile, other.to_str().unwrap()), "read");
                    }
                }
                assert_eq!(access(&profile, &format!("{at}/.git")), "read");
                let mine = if cwd == &own { "write" } else { "read" };
                assert_eq!(access(&profile, &format!("{made}/src/a.rs")), mine);
                assert_eq!(access(&profile, &format!("{made}/.git")), "read");
            }
            // From a subfolder the older setting reached the rest of the
            // worktree only through a grant.
            let below = own.join("src");
            std::fs::create_dir_all(&below).unwrap();
            let is_granted = own.starts_with(root.join("state"));
            // The person keeps the codex config in this repo and links to it.
            let link = home.join("config.toml");
            let _ = std::fs::remove_file(&link);
            std::fs::write(below.join("codex.toml"), "").unwrap();
            std::os::unix::fs::symlink(below.join("codex.toml"), &link).unwrap();
            for (granted, is_granted) in [(grants(&below), is_granted), (Vec::new(), false)] {
                let profile = definition(&below, &granted, OPEN).unwrap().table;
                let rest = if is_granted { "write" } else { "read" };
                assert_eq!(access(&profile, &format!("{made}/a.rs")), rest, "{made}");
                assert_eq!(access(&profile, &format!("{made}/src/a.rs")), "write");
                for config in [".codex/config.toml", "src/.codex/x", "src/codex.toml"] {
                    assert_eq!(access(&profile, &format!("{made}/{config}")), "read");
                }
            }
            // One that is gone costs no entry.
            let is_listed = || listed_worktrees(&repo.join(".git")).contains(&nested);
            assert!(is_listed());
            std::fs::remove_dir_all(&nested).unwrap();
            assert!(!is_listed());
        }
    }
}

/// codex reads none of its older table under a profile. fno asks it what that
/// table allows, with the worker's own typed settings, and opens nothing else.
#[test]
fn a_worker_gets_only_what_codex_says_its_older_table_leaves_open() {
    let _guard = crate::path_test_guard();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(tmp.path().join("shared")).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let shared = tmp.path().join("t");
    std::fs::create_dir(&shared).unwrap();
    let _temp = crate::claims::EnvVarGuard::set("TMPDIR", shared.to_str().unwrap());
    let shared = shared.canonicalize().unwrap();
    let limits = |profile: &Value| {
        let temp = files(profile).get(shared.to_str().unwrap()) == Some(&json!("write"));
        let network = profile.pointer("/network/enabled") == Some(&json!(true));
        let listed = profile.pointer("/network/unix_sockets").is_some();
        assert_eq!(listed, network, "a worker with network has the socket list");
        assert_eq!(access(profile, "/tmp/x"), "read");
        (temp, network)
    };
    let _codex = codex_stub(
        tmp.path(),
        r#"case "$*" in *network_access=off*) exit 1 ;; esac
case "$*" in *exclude_tmpdir_env_var=true*|*"--profile strict"*|*"--disable tmp"*) ;; *) echo open tmpdir ;; esac
case "$*" in *network_access=false*) ;; *) echo open network ;; esac
echo asked"#,
    );
    let launch = |typed: &[&str]| {
        let mut argv = vec!["codex".to_string(), "-sworkspace-write".into()];
        argv.extend(["--add-dir".to_string(), "../shared".into()]);
        let full = |set: &&str| Some(set.to_string()).filter(|set| set.starts_with('-'));
        let token = |set: &&str| full(set).unwrap_or_else(|| format!("-c{TABLE}.{set}"));
        argv.extend(typed.iter().map(token));
        IN_FORCE.set(true);
        let argv = fence_argv(argv, &repo);
        IN_FORCE.set(false);
        argv
    };
    let fenced = |typed: &[&str]| {
        let argv = launch(typed);
        let token = argv.iter().find(|token| token.starts_with("permissions."));
        let set: toml::Table = toml::from_str(token.unwrap()).unwrap();
        let set = serde_json::to_value(set).unwrap();
        let profiles = set.pointer("/permissions").and_then(Value::as_object);
        profiles.unwrap().values().next().unwrap().clone()
    };
    let on = "network_access=true";
    assert_eq!(limits(&fenced(&[on])), (true, true));
    let typed = [on, "network_access=false", "exclude_tmpdir_env_var=true"];
    let profile = fenced(&typed);
    assert_eq!(limits(&profile), (false, false));
    let added = tmp.path().canonicalize().unwrap().join("shared/x");
    assert_eq!(access(&profile, added.to_str().unwrap()), "write");

    // A config profile brings limits of its own, and stays on the argv.
    // So does a feature.
    for own in ["--profile=strict", "--disable=tmp"] {
        assert_eq!(limits(&fenced(&[own])), (false, true), "{own}");
    }

    // A value codex refuses closes all, whatever stands beside it.
    let refused = fenced(&[on, "network_access=off"]);
    assert_eq!(limits(&refused), (false, false));

    // codex is asked about the finished argv, and only where the list counts.
    assert_eq!(refusal(&launch(&[on]), &repo), None);
    let without = launch(&["network_access=false"]);
    crate::write_exec_stub(tmp.path(), "codex", crate::codex_sockets::LEAKY_CODEX);
    assert_eq!(refusal(&without, &repo), None);
    let why = refusal(&launch(&[on]), &repo).expect("no worker with open sockets");
    assert!(why.contains("left local sockets open"), "{why}");

    // A saved thread keeps what its last turn had, its network included.
    let kept = Open {
        network: false,
        ..OPEN
    };
    // codex records the temp folder by its path, and an older fno did not.
    for had in [
        json!({"excludeTmpdirEnvVar": false, "networkAccess": false}),
        json!({"excludeTmpdirEnvVar": true, "writableRoots": [shared]}),
    ] {
        assert_eq!(Open::saved(&repo, Open::recorded(Some(&had))), Some(kept));
    }
    assert_eq!(Open::saved(&repo, OPEN), Some(OPEN));
    assert_eq!(Open::recorded(None), Open::default());

    // The question itself, run with another `TMPDIR` than codex's own, as a
    // config can set it. Only the inner folder counts, and only alone.
    for (outer, inner, is_open) in [(555, 755, true), (755, 555, false), (755, 755, false)] {
        let script = format!(
            r#"#!/bin/sh
while [ "$1" != -- ]; do shift; done; shift
inner=$TMPDIR; outer=${{inner%/*}}
chmod {inner} "$inner"; chmod {outer} "$outer"
TMPDIR=/ "$@"
chmod 755 "$outer"
"#
        );
        crate::write_exec_stub(tmp.path(), "codex", &script);
        let answer = Open::answer(&repo, &[]).expect("an answer");
        assert_eq!(answer.tmpdir, is_open, "{outer} {inner}");
    }

    // codex is asked once more when it gives no answer.
    let once = r#"#!/bin/sh
[ -e "$0.asked" ] || { : > "$0.asked"; exit 1; }
echo open tmpdir; echo asked
"#;
    crate::write_exec_stub(tmp.path(), "codex", once);
    assert!(Open::answer(&repo, &[]).is_some_and(|open| open.tmpdir));

    // Without an answer a thread does not load, so it loses nothing for good.
    crate::write_exec_stub(tmp.path(), "codex", "#!/bin/sh\nexit 1\n");
    assert_eq!(Open::saved(&repo, OPEN), None);
    assert_eq!(Open::thread(&repo, &Typed::default()), None);

    // A later folder list replaces the one before it.
    let lists = [
        (format!("{TABLE}.writable_roots"), json!(["/a"])),
        (format!("{TABLE}.exclude_slash_tmp"), json!(true)),
    ];
    let typed = Typed::in_map(Some(&Map::from_iter(lists)));
    assert_eq!(
        (typed.roots, typed.config.len()),
        (vec!["/a".to_string()], 4)
    );
    let mut typed = Typed::default();
    for value in [".writable_roots=['/a']", "={exclude_slash_tmp=true}"] {
        typed.add(TABLE, format!("{TABLE}{value}"));
    }
    assert!(typed.finish().roots.is_empty());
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
    let state = tempfile::tempdir().unwrap();
    let _agents = crate::AgentsHomeEnvGuard::set(&state.path().join("agents"));
    let _guard = crate::path_test_guard();
    let repo = tempfile::tempdir().unwrap();
    let cwd = repo.path();
    // No codex server answers from this home.
    let _home = crate::claims::EnvVarGuard::set("CODEX_HOME", cwd.to_str().unwrap());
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
    let pane = |typed: &[&str]| {
        use crate::pane_spawn::codex::{build_wrapped, posture_tokens};
        let mut ctx = crate::pane_spawn::PaneContext::simple("codex", &cwd.to_string_lossy());
        ctx.passthrough = typed.iter().map(|token| token.to_string()).collect();
        posture_tokens(&ctx).map(|posture| build_wrapped(&ctx, posture).wrapped)
    };
    // codex takes one posture, and knows no `--permission-mode`.
    let full = "--dangerously-bypass-approvals-and-sandbox";
    for typed in [
        &["--yolo"][..],
        &["--permission-mode", "yolo"],
        &["--permission-mode=bypassPermissions"],
        &["--permission-mode", "danger-full-access:never"],
    ] {
        let argv = pane(typed).unwrap();
        let is_posture = |token: &&String| {
            [full, "--yolo", "--sandbox", "--ask-for-approval"].contains(&token.as_str())
        };
        let named: Vec<&String> = argv.iter().filter(is_posture).collect();
        assert_eq!(named, [full], "{typed:?}");
        assert!(!argv.iter().any(|t| t == "--permission-mode"), "{argv:?}");
    }
    let narrow = pane(&["--permission-mode", "read-only:on-request"]).unwrap();
    let pair = ["--sandbox", "read-only", "--ask-for-approval", "on-request"];
    assert!(narrow.windows(4).any(|part| part == pair), "{narrow:?}");
    assert!(pane(&["--yolo", "--permission-mode", "read-only:never"]).is_err());
    assert!(pane(&["--permission-mode", "banana"]).is_err());
    // codex has no `--effort`. The pane places it as a config key, so the
    // passthrough never doubles the `-c` the identity leaf already uses.
    let effort = pane(&["--effort", "low"]).unwrap();
    let key = ["-c", "model_reasoning_effort=low"];
    assert!(effort.windows(2).any(|part| part == key), "{effort:?}");
    assert!(!effort.iter().any(|t| t == "--effort"), "{effort:?}");
    use crate::pane_spawn::codex::{identity_leaf, refuse_passthrough_collision};
    let typed_effort = ["--effort".to_string(), "low".to_string()];
    assert!(refuse_passthrough_collision(&typed_effort, &identity_leaf(Some("w"))).is_ok());
    // `-c` repeats: only the same key twice is a clash.
    let other = ["-c".to_string(), "model_reasoning_effort=low".into()];
    assert!(refuse_passthrough_collision(&other, &identity_leaf(Some("w"))).is_ok());
    let same = ["--config=shell_environment_policy.set.FNO_AGENT_SELF=x".to_string()];
    assert!(refuse_passthrough_collision(&same, &identity_leaf(Some("w"))).is_err());
    // The shared server compares each boolean feature with its own and stops on
    // a question. The `network_proxy` table is not compared.
    let bare = pane(&[]).unwrap();
    let compared =
        |t: &String| t.starts_with("features.") && !t.starts_with("features.network_proxy.");
    assert!(!bare.iter().any(compared), "{bare:?}");
    let typed = ["-c".to_string(), "sandbox_mode=workspace-write".into()];
    let lanes = [
        crate::codex_ask::build_argv_create(cwd, "do it", false, None, None, Some("/x"), &typed),
        crate::codex_ask::build_argv_resume(cwd, "s", "do it", false, None),
        CodexProvider.create_argv(&create),
        CodexProvider.resume_argv(&resume),
        pane(&[]).unwrap(),
    ];
    crate::sandbox_launch::ARMED.set(true);
    let contained = crate::codex_ask::build_argv_create(cwd, "do it", false, None, None, None, &[]);
    crate::sandbox_launch::ARMED.set(false);
    IN_FORCE.set(false);
    // The relay finds the setting it turns off in a container.
    let (inside, _) = crate::sandbox::relay::rewrite_argv(&contained, cwd).unwrap();
    assert!(
        inside.iter().any(|token| token == "danger-full-access"),
        "{inside:?}"
    );
    for fenced in lanes {
        let is_flag = |token: &&String| *token != "--";
        let flags: Vec<&String> = fenced.iter().take_while(is_flag).collect();
        let selected = format!("default_permissions=\"{PREFIX}");
        assert!(flags.iter().any(|token| token.starts_with(&selected)));
        assert!(flags.iter().any(|token| token.starts_with("permissions.")));
        assert!(flags
            .iter()
            .any(|token| *token == "shell_environment_policy.set.GIT_CONFIG_COUNT=\"3\""));
        // The temp folder is the one that codex's reply leads to, and it ends
        // with the command.
        let name = |token: &&String| Some(token.strip_prefix("default_permissions=")?.to_string());
        let name: Value = serde_json::from_str(&flags.iter().find_map(name).unwrap()).unwrap();
        let reply = json!({"result": {"activePermissionProfile": {"id": name}}}).to_string();
        let temp = temp_of_reply(&reply).unwrap();
        let set = format!("shell_environment_policy.set.TMPDIR={}", json!(temp));
        assert_eq!(flags.iter().any(|token| **token == set), has_room(&temp));
        assert_eq!(temp.is_dir(), has_room(&temp));
        drop(TempOf(&fenced));
        assert!(!temp.exists());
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
        "-cfeatures.network_proxy=false",
        "--disable=network_proxy",
        "--",
        "-s",
    ];
    let define = |_: Typed| Some(named(made(&linked(), &[])));
    let fenced = fence_argv_with(argv.map(String::from).to_vec(), define);
    let mut wanted = vec!["codex".to_string()];
    wanted.extend(argv_tokens(&named(made(&linked(), &[]))));
    wanted.extend(["--".to_string(), "-s".to_string()]);
    assert_eq!(fenced, wanted);
}

#[test]
fn a_request_cannot_replace_the_profile_with_its_own_config() {
    let state = tempfile::tempdir().unwrap();
    let temp = state.path().join("tmp/a");
    let mut profile = named(made(&linked(), &[]));
    profile.temp = Some(temp.clone());
    let mut params = json!({
        "cwd": "/w",
        "sandbox": "workspace-write",
        "config": {
            "model_reasoning_effort": "high",
            "default_permissions": ":danger-full-access",
            "permissions": {"fno-bounded-1": {"filesystem": {":root": "write"}}},
            "permissions.fno-bounded-1.filesystem": {":root": "write"},
            "sandbox_workspace_write.writable_roots": ["/"],
            "features.network_proxy": false,
            "shell_environment_policy": {"set": {"MINE": "1"}},
        }
    });
    fence_params(&mut params, &profile);
    let mut env = Map::from_iter([("MINE".to_string(), json!("1"))]);
    env.extend(GIT_SETTINGS.map(|(name, value)| (name.to_string(), json!(value))));
    env.insert("TMPDIR".into(), json!(temp));
    env.insert("TMPPREFIX".into(), json!(temp.join("zsh")));
    assert!(temp.is_dir());
    assert_eq!(
        params,
        json!({
            "cwd": "/w",
            "permissions": "fno-bounded-1",
            "config": {
                "model_reasoning_effort": "high",
                "default_permissions": "fno-bounded-1",
                "permissions": {"fno-bounded-1": profile.table},
                "features.network_proxy.enabled": true,
                "shell_environment_policy": {"set": env},
            }
        })
    );

    // No config can name the next profile, and a saved thread takes a new one.
    let next = Profile::new(true, |_| json!({})).unwrap();
    assert_ne!(next.name, Profile::new(true, |_| json!({})).unwrap().name);
    let saved = Value::Object(resume_config(&next));
    assert_eq!(saved.get("default_permissions"), Some(&json!(next.name)));

    // A link in the place of the temp folder leaves what it leads to alone.
    std::fs::remove_dir(&temp).unwrap();
    std::os::unix::fs::symlink(state.path(), &temp).unwrap();
    let modified = || state.path().metadata().unwrap().modified().unwrap();
    let before = modified();
    assert!(renew(&temp).is_err());
    assert_eq!(modified(), before);
}

#[test]
fn only_a_reply_that_names_the_profile_counts_as_fenced() {
    let named = |id: Value| json!({"id": 1, "result": {"activePermissionProfile": id}}).to_string();
    assert!(reply_is_fenced(&named(
        json!({"id": Profile::new(true, |_| json!({})).unwrap().name, "extends": null})
    )));
    assert!(reply_is_fenced(&named(json!({"id": "fno-bounded"}))));
    // Such a name leads to no temp folder, and so does a path in it.
    for id in [
        "fno-bounded",
        "fno-bounded-1",
        "fno-bounded-../../../agents",
    ] {
        assert_eq!(temp_of_reply(&named(json!({"id": id}))), None);
    }
    assert!(!reply_is_fenced(&named(json!({"id": "fno-boundedly"}))));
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
    let profile = named(made(&linked(), &["/a \"b\" = {c}/d"]));
    let parsed: toml::Table = toml::from_str(&definition_token(&profile)).unwrap();
    let parsed = serde_json::to_value(&parsed).unwrap();
    assert_eq!(
        parsed,
        json!({"permissions": {"fno-bounded-1": profile.table}})
    );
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
