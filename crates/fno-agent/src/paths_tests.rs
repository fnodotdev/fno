// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

fn tmp(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-agent-paths-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    p
}

/// Run git in `dir`, panicking with git's own stderr when it fails.
///
/// Three copies of this lived inside the tests below, each asserting on a
/// bare bool. A CI failure then read `assertion failed: git(...)` and cost a
/// whole pass to diagnose, so the stderr is the point of the helper.
///
/// The ambient config files are pinned out because a git child inherits the
/// process environment at the moment it starts, and sibling tests in this
/// binary mutate process-global `$HOME`. The fixture repo carries its own
/// `user.name` / `user.email` locally, so it needs nothing from either file.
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

/// Mirrors the Python `skipif(no git)`: these fixtures need a real git.
fn git_available() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok()
}

#[test]
fn layout_paths_are_under_root() {
    let root = tmp("layout");
    let home = AgentsHome::at(&root);
    assert_eq!(home.registry_json(), root.join("registry.json"));
    assert_eq!(home.supervisor_sock(), root.join("supervisor.sock"));
    assert_eq!(home.state_json("wkA"), root.join("wkA/state.json"));
    assert_eq!(home.worker_sock("wkA"), root.join("wkA/worker.sock"));
    assert!(home
        .orphan_archive_dest("wkA", "20260524T000000Z")
        .starts_with(root.join(".orphaned")));
}

#[test]
fn from_env_honors_override() {
    // FNO_AGENT_HOME is process-global and the unit tests share one
    // process. Unlocked, this set/remove pair landed inside another test's
    // window and sent its resolution at the real ~/.fno/agents.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = tmp("env");
    std::env::set_var(HOME_ENV, &root);
    let home = AgentsHome::from_env();
    assert_eq!(home.root(), root.as_path());
    std::env::remove_var(HOME_ENV);
}

#[test]
fn shared_registry_json_runs_one_ladder_for_every_reader() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Declared root wins, verbatim: FNO_AGENT_HOME names the agents dir.
    let home = tmp("shared-reg-home");
    std::env::set_var(HOME_ENV, &home);
    assert_eq!(
        AgentsHome::shared_registry_json(),
        home.join("registry.json")
    );
    std::env::remove_var(HOME_ENV);
    // FNO_STATE_DIR names a state root; the registry lives in agents/.
    let state = tmp("shared-reg-state");
    std::env::set_var("FNO_STATE_DIR", &state);
    // Empty spelling counts as unset: the empty value falls through the
    // ladder instead of joining onto the empty path (which would have
    // read `registry.json` out of the cwd).
    std::env::set_var(HOME_ENV, "");
    assert_eq!(
        AgentsHome::shared_registry_json(),
        state.join("agents").join("registry.json")
    );
    // And the variable gone entirely reads the same arm: one ladder,
    // not two spellings of unset.
    std::env::remove_var(HOME_ENV);
    assert_eq!(
        AgentsHome::shared_registry_json(),
        state.join("agents").join("registry.json")
    );
    std::env::remove_var("FNO_STATE_DIR");
    // A configured state_dir routes the same way, read through a pinned
    // FNO_CONFIG so the developer's own config cannot leak in.
    let cfg_dir = tmp("shared-reg-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let state2 = tmp("shared-reg-state2");
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!("state_dir = \"{}\"\n", state2.display()),
    )
    .unwrap();
    std::env::set_var("FNO_CONFIG", cfg_dir.join("config.toml"));
    assert_eq!(
        AgentsHome::shared_registry_json(),
        state2.join("agents").join("registry.json")
    );
    std::env::remove_var("FNO_CONFIG");
    // Nothing set: the ambient $HOME/.fno arm, with HOME pinned so the
    // developer's machine cannot leak in either. The caller's HOME comes
    // back afterwards: other tests read it unlocked.
    let cfg_dir2 = tmp("shared-reg-empty-cfg");
    std::fs::create_dir_all(&cfg_dir2).unwrap();
    std::fs::write(cfg_dir2.join("config.toml"), "").unwrap();
    std::env::set_var("FNO_CONFIG", cfg_dir2.join("config.toml"));
    let prev_home = std::env::var_os("HOME");
    let fake_home = tmp("shared-reg-ambient-home");
    std::env::set_var("HOME", &fake_home);
    assert_eq!(
        AgentsHome::shared_registry_json(),
        fake_home.join(".fno").join("agents").join("registry.json")
    );
    std::env::remove_var("FNO_CONFIG");
    match prev_home {
        Some(home) => std::env::set_var("HOME", home),
        None => std::env::remove_var("HOME"),
    }
}

// ── is_sandbox ─────────────────────────────────────────────────

#[test]
fn is_sandbox_false_for_the_ambient_shared_home() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = tmp("sandbox-shared");
    let agents = root.join(".fno").join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    let held_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &root);
    assert!(!AgentsHome::at(&agents).is_sandbox());
    match held_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    std::fs::remove_dir_all(&root).ok();
}

// ── supervisor_lock_holder ─────────────────────────────────────

#[test]
fn supervisor_lock_holder_garbage_is_none_never_a_guess() {
    let root = tmp("holder-garbage");
    let home = AgentsHome::at(&root);
    home.ensure_root().unwrap();
    for garbage in [
        "",
        "garbage\n",
        "-1 5\n",
        "99999999999 5\n",
        "12 13 14 extra\n",
    ] {
        std::fs::write(home.supervisor_lock(), garbage).unwrap();
        assert_eq!(
            supervisor_lock_holder(&home),
            None,
            "content {garbage:?} must answer None (no target), never a parsed guess"
        );
    }
    // Absent file, same answer.
    std::fs::remove_file(home.supervisor_lock()).unwrap();
    assert_eq!(supervisor_lock_holder(&home), None);
    std::fs::remove_dir_all(&root).ok();
}

// ── canonical_repo_root ────────────────────────────────────

#[test]
fn canonical_repo_root_resolves_main_from_linked_worktree() {
    // The core failure mode: resolution must give the MAIN checkout, not the
    // linked worktree, via git-common-dir (athens/milan-style fixture).
    if !git_available() {
        return;
    }
    let base = tmp("wt");
    let main = base.join("main");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["config", "user.email", "t@t"]);
    git(&main, &["config", "user.name", "t"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let linked = base.join("wt");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            linked.to_str().unwrap(),
            "-b",
            "feat",
        ],
    );

    let want = std::fs::canonicalize(&main).unwrap();
    // From the linked worktree -> canonical main.
    assert_eq!(canonical_repo_root(&linked).unwrap(), want);
    // From the main checkout itself -> the same root (no-op redirect).
    assert_eq!(canonical_repo_root(&main).unwrap(), want);
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn main_checkout_config_path_resolves_to_the_main_checkout_from_a_linked_worktree() {
    if !git_available() {
        return;
    }
    let base = tmp("gate-scope");
    let main = base.join("main");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["config", "user.email", "t@t"]);
    git(&main, &["config", "user.name", "t"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let linked = base.join("wt");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            linked.to_str().unwrap(),
            "-b",
            "feat",
        ],
    );
    let want = std::fs::canonicalize(&main)
        .unwrap()
        .join(".fno/config.toml");
    assert_eq!(main_checkout_config_path(&linked), want);
    assert_eq!(main_checkout_config_path(&main), want);
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn main_checkout_config_path_falls_back_to_cwd_with_no_main_checkout() {
    // A folder with no resolvable main checkout (no `.git` at all) keeps
    // today's one-file behavior: its own path is the one that counts.
    let base = tmp("gate-scope-none");
    std::fs::create_dir_all(&base).unwrap();
    assert_eq!(
        main_checkout_config_path(&base),
        base.join(".fno/config.toml")
    );
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn warn_main_checkout_only_seen_fires_once_per_key() {
    let key = format!("test.unique.key.{}.{}", std::process::id(), line!());
    assert!(warn_main_checkout_only_seen(&key), "first call names it");
    assert!(
        !warn_main_checkout_only_seen(&key),
        "second call is deduped"
    );
}

#[test]
fn canonical_repo_root_none_for_bare_repo() {
    // A bare repo reports a git dir whose basename is not `.git`; resolution
    // must return None (caller-cwd fallback), never a wrong parent. Same
    // guard protects the --separate-git-dir layout (review HIGH 1).
    if !git_available() {
        return;
    }
    let base = tmp("bare");
    std::fs::create_dir_all(&base).unwrap();
    let bare = base.join("repo.git");
    git(&base, &["init", "--bare", "-q", bare.to_str().unwrap()]);
    assert!(
        canonical_repo_root(&bare).is_none(),
        "a bare repo must resolve to None (safe-side fallback), not a wrong parent"
    );
    std::fs::remove_dir_all(&base).ok();
}

fn canonical_root_of_probe(cwd: &Path) -> Option<Option<PathBuf>> {
    canonical_root_of(probe_repo(cwd))
}

#[test]
fn markers_resolve_main_and_linked_worktree_without_spawning_git() {
    // Hand-built layout, so a pass proves the answer came from the
    // markers: no git binary is involved in building or reading it.
    let base = tmp("markers");
    let main = base.join("main");
    let gitdir = main.join(".git/worktrees/wt");
    std::fs::create_dir_all(&gitdir).unwrap();
    std::fs::write(main.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
    let linked = base.join("wt");
    std::fs::create_dir_all(linked.join("sub")).unwrap();
    std::fs::write(
        linked.join(".git"),
        format!("gitdir: {}\n", gitdir.display()),
    )
    .unwrap();
    std::fs::create_dir_all(main.join("deep")).unwrap();

    let want = std::fs::canonicalize(&main).unwrap();
    assert_eq!(
        canonical_root_of_probe(&linked.join("sub")),
        Some(Some(want.clone()))
    );
    assert_eq!(
        canonical_root_of_probe(&main.join("deep")),
        Some(Some(want.clone()))
    );
    // A symlinked cwd climbs its target's ancestors, not the link's.
    let link = base.join("link");
    std::os::unix::fs::symlink(main.join("deep"), &link).unwrap();
    assert_eq!(canonical_root_of_probe(&link), Some(Some(want)));
    let linked_real = std::fs::canonicalize(&linked).unwrap();
    assert!(
        matches!(probe_repo(&linked.join("sub")), RepoProbe::Found(top, _) if top == linked_real),
        "the walk stops at the linked worktree, not the main checkout"
    );
    // "." is settled here too: git would list every worktree to answer it.
    assert!(canonical_root_of_probe(Path::new(".")).is_some());
    // A removed worktree answers "no repo" here, so nothing asks git.
    assert_eq!(canonical_root_of_probe(&main.join("gone")), Some(None));
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn an_origin_url_reads_from_the_config_or_is_left_to_git() {
    let root = tmp("origin-url");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let shared = root.join("shared");
    let read = |config: &str| {
        std::fs::write(root.join(".git/config"), config).unwrap();
        origin_url_from_files(&root, &[shared.clone()])
    };
    let plain = "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:o/r.git\n\
                 \tfetch = +refs/heads/*:refs/remotes/origin/*\n[branch \"x\"]\n\tremote = origin\n";
    let url = Some("git@github.com:o/r.git".to_string());
    assert_eq!(read(plain), url, "no shared config file");
    std::fs::write(&shared, "[user]\n\tname = n\n").unwrap();
    assert_eq!(read(plain), url);

    for git_answers in [
        "[remote \"upstream\"]\n\turl = u\n".to_string(),
        format!("{plain}[include]\n\tpath = other\n"),
        format!("{plain}[includeIf \"gitdir:/x\"]\n\tpath = other\n"),
        format!("{plain}[url \"m:\"]\n\tinsteadOf = git@github.com:\n"),
        format!("{plain}[extensions]\n\tworktreeConfig = true\n"),
        format!("{plain}[remote \"origin\"]\n\turl = second\n"),
        format!("{plain}[remote.origin]\n\turl = second\n"),
        "[remote \"origin\"]\n\turl = \"quoted\"\n".to_string(),
        "[remote \"origin\"]\n\turl = u # note\n".to_string(),
    ] {
        assert_eq!(read(&git_answers), None, "{git_answers}");
    }
    for rewrite in ["[url \"m:\"]\n\tinsteadOf = g\n", "[include]\n\tpath = p\n"] {
        std::fs::write(&shared, rewrite).unwrap();
        assert_eq!(read(plain), None, "{rewrite}");
    }
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn canonical_repo_root_memoizes_one_resolve_per_cwd_per_ttl_window() {
    // The fork-storm contract: repeated asks for one cwd resolve once.
    // Negative answers cache the same way, so a non-repo cwd stops
    // re-forking git too. Hermetic by injection; no PATH mutation that a
    // parallel test's git spawn could race.
    let _serial = CANONICAL_ROOT_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    canonical_root_cache_reset();
    let repo = tmp("memo");
    let empty = tmp("memo-empty");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&empty).unwrap();
    use std::cell::RefCell;
    let count = RefCell::new(0u32);
    let resolver = |p: &Path| {
        *count.borrow_mut() += 1;
        if p == empty.as_path() {
            None
        } else {
            Some(p.to_path_buf())
        }
    };
    assert_eq!(
        canonical_repo_root_cached(&repo, &resolver),
        Some(repo.clone())
    );
    assert_eq!(*count.borrow(), 1);
    assert_eq!(
        canonical_repo_root_cached(&repo, &resolver),
        Some(repo.clone()),
        "same cwd inside the TTL window must hit the memo"
    );
    assert_eq!(*count.borrow(), 1);
    assert_eq!(canonical_repo_root_cached(&empty, &resolver), None);
    assert_eq!(*count.borrow(), 2);
    assert_eq!(
        canonical_repo_root_cached(&empty, &resolver),
        None,
        "a miss must cache too, or a non-repo cwd re-forks git per ask"
    );
    assert_eq!(*count.borrow(), 2);
    std::fs::remove_dir_all(&repo).ok();
    std::fs::remove_dir_all(&empty).ok();
}

#[test]
fn space_slug_is_the_path_with_slashes_swapped() {
    let p = Path::new("/tmp/whatever");
    let slug = space_slug(p);
    assert_eq!(slug, "-tmp-whatever");
    assert_eq!(slug, space_slug(p), "same root mints the same slug");
    let other = Path::new("/tmp/other/whatever");
    assert_ne!(slug, space_slug(other), "a different root must not collide");
    // Golden value pinning the cross-language wire format: Python
    // `space_slug` swaps the same separators, and the two languages must
    // mint the SAME directory. Change one and check the other.
    assert_eq!(space_slug(Path::new("/repos/web")), "-repos-web");
}

#[test]
fn migrate_from_checkout_refuses_the_state_root() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = tmp("migrate-root");
    let state_root = base.join(".fno");
    std::fs::create_dir_all(&state_root).unwrap();
    let old = state_root.join("events.jsonl");
    std::fs::write(&old, "global rows").unwrap();
    let new = base.join("spaces").join("x").join("events.jsonl");
    let prior = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", &state_root);
    let refused = migrate_from_checkout(&old, &new);
    match prior {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    assert!(!refused, "the state-root journal never moves into a space");
    assert!(old.exists(), "legacy file untouched");
    assert!(
        !state_root.join("MOVED-TO").exists(),
        "no MOVED-TO pointer at the top level of the state root"
    );
    std::fs::remove_dir_all(&base).ok();
}

/// Saved-env guard: the suite may run under a neutralised environment
/// whose pins other tests read, so every mutation is restored, not just
/// removed.
struct EnvGuard {
    spaces: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    state: Option<std::ffi::OsString>,
    hermetic: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn capture() -> Self {
        Self {
            spaces: std::env::var_os("FNO_SPACES_DIR"),
            home: std::env::var_os(HOME_ENV),
            state: std::env::var_os("FNO_STATE_DIR"),
            hermetic: std::env::var_os("FNO_TEST_HERMETIC"),
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.spaces {
            Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
            None => std::env::remove_var("FNO_SPACES_DIR"),
        }
        match &self.home {
            Some(v) => std::env::set_var(HOME_ENV, v),
            None => std::env::remove_var(HOME_ENV),
        }
        match &self.state {
            Some(v) => std::env::set_var("FNO_STATE_DIR", v),
            None => std::env::remove_var("FNO_STATE_DIR"),
        }
        match &self.hermetic {
            Some(v) => std::env::set_var("FNO_TEST_HERMETIC", v),
            None => std::env::remove_var("FNO_TEST_HERMETIC"),
        }
    }
}

/// The refusal itself: with nothing declared, resolving a state root must
/// name the pin to set rather than reach the operator's real `~/.fno`.
/// A bare `cargo test` sandboxes no HOME, so this is the only fence there.
///
/// The fence is handed its declaration rather than reached through the
/// process environment. Removing the three pins process-globally to
/// reproduce the case raced every lock-free state-resolving test in the
/// binary into this same panic: `finalize.rs` through `run_log_path` and
/// `events_path`, `claude_adopt.rs`, `codex_inject.rs`. None of them take
/// `test_env_lock`, and a mutex only guards the tests that hold it.
#[test]
#[should_panic(expected = "FNO_SPACES_DIR")]
fn an_undeclared_root_refuses_and_names_the_pin() {
    refuse_undeclared_home_fallback(false, "FNO_SPACES_DIR");
}

/// A claimed sandbox that is not one is refused, not trusted. Nothing in
/// tree reaches this today, so without the test the guard's green would be
/// an absence rather than a receipt.
#[test]
#[should_panic(expected = "outside the test sandbox")]
fn a_claimed_sandbox_that_is_not_one_is_refused() {
    fence_declared_root(
        true,
        Path::new("/nonexistent-outside-any-tmpdir/.fno/agents"),
    );
}

/// A probe-marked process never writes a real state root, and a pinned
/// temp root (the test's own HOME) stays writable. Unmarked processes are
/// not fenced.
#[test]
fn a_probe_marked_write_to_the_real_root_is_refused() {
    let real = Path::new("/nonexistent-outside-any-tmpdir/.fno/mail-hold");
    assert!(probe_write_refused(true, real));
    assert!(!probe_write_refused(false, real));
    let pinned = std::env::temp_dir().join("fno-park-fence-pinned");
    assert!(!probe_write_refused(true, &pinned));
}

/// Mirror of the Python row "durable-config-root-migrates": the durable
/// root follows the declared state root and never the agents home, and a
/// genuine legacy checkout journal still moves once, behind a MOVED-TO
/// marker.
/// The strict and best-effort resolvers answer one root: a split here
/// writes a space through one and releases its claims through the other.
#[test]
fn best_effort_spaces_root_ignores_the_agents_home() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _env = EnvGuard::capture();
    let state_root = tmp("opt-state");
    std::env::set_var("FNO_STATE_DIR", &state_root);
    std::env::set_var(HOME_ENV, tmp("opt-home"));
    std::env::remove_var("FNO_SPACES_DIR");

    assert_eq!(spaces_root_opt(), Some(state_root.join("spaces")));
    assert_eq!(spaces_root_opt(), Some(spaces_root()));
}

#[test]
fn migrate_durable_root_still_moves_checkout_journal() {
    if !git_available() {
        return;
    }
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _env = EnvGuard::capture();
    let state_root = tmp("durable-state");
    std::env::set_var("FNO_STATE_DIR", &state_root);
    let agents_home = tmp("durable-home");
    std::env::set_var(HOME_ENV, &agents_home);
    std::env::remove_var("FNO_SPACES_DIR");
    let base = tmp("durable");
    let repo = base.join("repo");
    std::fs::create_dir_all(repo.join(".fno")).unwrap();
    let old = repo.join(".fno").join("events.jsonl");
    std::fs::write(&old, "rows").unwrap();
    git(&repo, &["init", "-q"]);
    let slug = space_slug(&std::fs::canonicalize(&repo).unwrap());
    let expected = state_root.join("spaces").join(slug).join("events.jsonl");

    let resolved = events_path(&repo);

    assert_eq!(resolved, expected);
    assert_eq!(std::fs::read_to_string(&expected).unwrap(), "rows");
    assert!(!old.exists(), "the legacy file must move exactly once");
    assert!(repo.join(".fno").join("MOVED-TO").exists());
    std::fs::remove_dir_all(&base).ok();
    std::fs::remove_dir_all(&agents_home).ok();
    std::fs::remove_dir_all(&state_root).ok();
}

/// Every worktree of a repo writes one journal under the state root, so a row
/// outlives its worktree. A process with no state root keeps the checkout path.
#[test]
fn a_repo_has_one_project_journal_and_a_spaceless_process_keeps_the_checkout() {
    if !git_available() {
        return;
    }
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _env = EnvGuard::capture();
    let base = tmp("one-journal");
    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.invalid"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let worktree = base.join("wt");
    git(
        &repo,
        &["worktree", "add", "-q", worktree.to_str().unwrap()],
    );
    let checkout = std::fs::canonicalize(&repo)
        .unwrap()
        .join(".fno/events.jsonl");

    let spaces = base.join("spaces");
    std::env::set_var("FNO_SPACES_DIR", &spaces);
    let journal = project_journal(&worktree);
    assert!(journal.starts_with(&spaces), "{}", journal.display());
    assert_eq!(journal, project_journal(&repo));
    assert_eq!(
        crate::claims::claim_events_path(Some(&worktree), &base),
        journal,
        "a claim row named to a checkout lands in its repo's journal"
    );
    assert_eq!(checkout_journal(&worktree), checkout);

    // No pin, no sandbox claim and an empty HOME: nothing declares a root.
    for var in [
        "FNO_SPACES_DIR",
        "FNO_STATE_DIR",
        HOME_ENV,
        "FNO_TEST_HERMETIC",
    ] {
        std::env::remove_var(var);
    }
    let _config = crate::claims::EnvVarGuard::unset("FNO_CONFIG");
    let _home = crate::claims::EnvVarGuard::set("HOME", base.to_str().unwrap());
    assert_eq!(project_journal(&worktree), checkout);
    std::fs::remove_dir_all(&base).ok();
}

/// A non-repo root reached through a symlink mints the same slug
/// as its canonical target. Python's `project_log` resolves, so the raw
/// fallback split the space across /var and /private/var on macOS and the
/// carveout clear never met the hook's read.
#[test]
fn non_repo_symlink_slugs_its_canonical_target() {
    let base = tmp("slug-link");
    let dir = base.join("real");
    std::fs::create_dir_all(&dir).unwrap();
    let link = base.join("link");
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    let canonical = space_slug(&std::fs::canonicalize(&dir).unwrap());
    assert_eq!(
        space_slug(&space_root_for(&link)),
        canonical,
        "a symlinked non-repo root must slug its canonical target"
    );
    std::fs::remove_dir_all(&base).ok();
}
