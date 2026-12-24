use super::*;

/// Serializes every test that repoints the process-global env (CARGO,
/// FNO_CARGO_TARGETS_BASE, the fake-cargo answer vars). One lock shared
/// with reclaim's tests: both suites mutate the same vars.
use crate::reclaim::tests::ENV_LOCK;

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-cbd-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn age_every(dir: &Path, secs: u64) {
    let old = SystemTime::now() - Duration::from_secs(secs);
    fn walk(path: &Path, old: SystemTime) {
        if let Ok(file) = std::fs::File::options().read(true).open(path) {
            let _ = file.set_times(std::fs::FileTimes::new().set_modified(old));
        }
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                walk(&entry.path(), old);
            }
        }
    }
    walk(dir, old);
}

fn plant(base: &Path, shard: &str, hash: &str, quiet_secs: u64, fingerprint: bool) -> PathBuf {
    let dir = base.join(shard).join(hash);
    std::fs::create_dir_all(dir.join("debug/deps")).unwrap();
    std::fs::write(
        dir.join(CACHEDIR_TAG),
        b"Signature: 8a477f597d28d172789f068868ba2775\n",
    )
    .unwrap();
    std::fs::write(dir.join("debug/deps/payload"), vec![0u8; 4096]).unwrap();
    if fingerprint {
        std::fs::create_dir_all(dir.join("debug/.fingerprint")).unwrap();
        std::fs::write(dir.join("debug/.fingerprint/fakepkg-beef"), b"").unwrap();
    }
    age_every(&dir, quiet_secs);
    dir
}

fn fake_cargo(dir: &Path, broken_token: &str) {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    crate::write_exec_stub(
            &bin,
            "cargo",
            &format!(
                "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in *{broken_token}*) exit 1 ;; esac; done\n\
                 if [ -n \"$CARGO_BUILD_BUILD_DIR\" ]; then\n\
                 build=\"$CBD_FNO_ANSWER\"\n\
                 else\n\
                 build=\"$CBD_FB_ANSWER\"\n\
                 fi\n\
                 if [ -n \"$CBD_TARGET_ANSWER\" ]; then\n\
                 printf '{{\"build_directory\":\"%s\",\"target_directory\":\"%s\",\"packages\":[{{\"name\":\"fakepkg\"}}]}}\\n' \"$build\" \"$CBD_TARGET_ANSWER\"\n\
                 else\n\
                 printf '{{\"build_directory\":\"%s\",\"packages\":[{{\"name\":\"fakepkg\"}}]}}\\n' \"$build\"\n\
                 fi\n"
            ),
        );
}

struct Env {
    root: PathBuf,
    fno_base: PathBuf,
    fb_base: PathBuf,
    fb_parent: PathBuf,
}

/// Repo + both sandbox bases + the fake cargo wired through CARGO.
fn setup(tag: &str, broken_token: &str) -> Env {
    let root = temp_root(tag);
    std::fs::create_dir_all(root.join("crates/fake")).unwrap();
    std::fs::write(
        root.join("crates/fake/Cargo.toml"),
        "[package]\nname = 'fakepkg'\nversion = '0.1.0'\n",
    )
    .unwrap();
    let fno_base = root.join("fno-base");
    // The fallback base must sit OUTSIDE every registered tree (the repo
    // root itself when git cannot answer), exactly as on a real machine -
    // a base under the root is rejected by design. Nested one level so
    // the >=3-component guard passes on Linux too, where /tmp/<name>
    // would be only two.
    let fb_parent = temp_root(&format!("{tag}-fb"));
    let fb_base = fb_parent.join("base");
    std::fs::create_dir_all(&fno_base).unwrap();
    std::fs::create_dir_all(&fb_base).unwrap();
    fake_cargo(&root, broken_token);
    std::env::set_var("CARGO", root.join("bin/cargo"));
    std::env::set_var("CBD_FNO_ANSWER", fno_base.join("00").join("aaaa11"));
    std::env::set_var("CBD_FB_ANSWER", fb_base.join("00").join("bbbb22"));
    std::env::set_var("FNO_CARGO_TARGETS_BASE", &fno_base);
    // Pin the free-space read: the cap lane now reaps fresh rows, so a
    // nearly full host would shrink the cap to 1 byte and reap the very
    // rows these tests mean to keep.
    std::env::set_var("FNO_CARGO_FREE_BYTES", (1u64 << 50).to_string());
    Env {
        root,
        fno_base,
        fb_base,
        fb_parent,
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        std::env::remove_var("CARGO");
        std::env::remove_var("CBD_FNO_ANSWER");
        std::env::remove_var("CBD_FB_ANSWER");
        std::env::remove_var("CBD_TARGET_ANSWER");
        std::env::remove_var("FNO_CARGO_TARGETS_BASE");
        std::env::remove_var("FNO_CARGO_FREE_BYTES");
        std::env::remove_var("FNO_TEST_LIVE_CARGO_CWDS");
        let _ = std::fs::remove_dir_all(&self.root);
        let _ = std::fs::remove_dir_all(&self.fb_parent);
    }
}

fn seven_h() -> u64 {
    7 * 3600
}

#[test]
fn default_base_uses_cache_layout_manages_legacy_and_copies_marker() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    struct RestoreEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            for (key, value) in self.0.drain(..) {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    let keys = [
        "CARGO",
        "CARGO_BUILD_BUILD_DIR",
        "CBD_FNO_ANSWER",
        "CBD_FB_ANSWER",
        "CBD_TARGET_ANSWER",
        "FNO_CONFIG",
        "FNO_NO_CANONICAL_CONFIG",
        "FNO_RECLAIM_STATE_ROOT",
        "FNO_CARGO_TARGETS_BASE",
        "FNO_CARGO_FREE_BYTES",
        "FNO_TEST_LIVE_CARGO_CWDS",
        "FNO_CACHE_HOME",
    ];
    let _restore = RestoreEnv(
        keys.into_iter()
            .map(|key| (key, std::env::var_os(key)))
            .collect(),
    );
    let env = setup("state-layout-base", "never-broken");
    let root = env.root.clone();
    let state = temp_root("state-layout-root");
    let config = root.join("config.toml");
    std::fs::write(&config, "\n").unwrap();
    std::env::set_var("FNO_CONFIG", &config);
    std::env::set_var("FNO_NO_CANONICAL_CONFIG", "1");
    std::env::set_var("FNO_RECLAIM_STATE_ROOT", &state);
    std::env::remove_var("FNO_CARGO_TARGETS_BASE");
    std::env::remove_var("CARGO_BUILD_BUILD_DIR");
    std::env::set_var("FNO_TEST_LIVE_CARGO_CWDS", "/tmp/no-live-cargo");
    // A non-default root keeps its cache inside itself, the same answer
    // `fno config build-dir` gives, whatever the machine cache home is.
    std::env::set_var("FNO_CACHE_HOME", state.join("cache-home"));
    init_git_repo(&root);

    let new_base = state.join("cache").join("cargo-build");
    let legacy_base = state.join("cargo-build");
    std::env::set_var("CBD_FNO_ANSWER", new_base.join("00/aaaa11"));
    assert_eq!(fno_build_base(&root), new_base);
    std::fs::create_dir_all(&legacy_base).unwrap();
    std::fs::write(legacy_base.join(".metadata_never_index"), b"marker\n").unwrap();
    let legacy_tree = plant(&legacy_base, "00", "aaaa11", 4 * 24 * 3600, true);
    let lock_path = legacy_tree.join("debug/.cargo-lock");
    std::fs::write(&lock_path, b"").unwrap();
    age_every(&legacy_tree, 4 * 24 * 3600);
    std::env::set_var("FNO_CARGO_FREE_BYTES", (1u64 << 50).to_string());
    let bases = managed_bases(&root, &[]);
    assert!(
        bases.contains(&new_base),
        "new base must remain managed: {bases:?}"
    );
    assert!(
        bases.contains(&legacy_base),
        "legacy base must drain under the same reclaim guards: {bases:?}"
    );
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .open(&lock_path)
        .unwrap();
    let rc = unsafe {
        libc::flock(
            std::os::unix::io::AsRawFd::as_raw_fd(&lock),
            libc::LOCK_EX | libc::LOCK_NB,
        )
    };
    assert_eq!(rc, 0, "test setup holds the legacy cargo lock");
    let held = sweep_roots(&[root.clone()], true, SystemTime::now());
    assert!(
        legacy_tree.exists(),
        "a held legacy lock keeps the hash tree"
    );
    let legacy_line = held
        .lines
        .iter()
        .find(|line| line.contains(&format!("path={}", legacy_tree.display())))
        .unwrap_or_else(|| panic!("legacy hash tree has no receipt line: {:?}", held.lines));
    assert!(
        legacy_line.contains("lane=build-in-progress"),
        "the legacy base shares the lock guard: {legacy_line}"
    );
    drop(lock);
    let reaped = sweep_roots(&[root.clone()], true, SystemTime::now());
    assert!(
        !legacy_tree.exists(),
        "an old unlocked legacy tree reaps: {reaped:?}"
    );
    assert_eq!(
        std::fs::read(new_base.join(".metadata_never_index")).unwrap(),
        b"marker\n",
        "the first sweep carries the old Spotlight marker to the new base"
    );

    let custom = root.join("custom-build");
    std::env::set_var("FNO_CARGO_TARGETS_BASE", &custom);
    assert_eq!(fno_build_base(&root), custom);
    assert!(
        !managed_bases(&root, &[]).contains(&legacy_base),
        "an explicit override owns the base and does not add legacy"
    );

    std::env::remove_var("FNO_CARGO_TARGETS_BASE");
    std::fs::write(
        &config,
        format!(
            "[paths]\ncargo_targets_base = {:?}\n",
            custom.to_string_lossy()
        ),
    )
    .unwrap();
    assert_eq!(fno_build_base(&root), custom);
    assert!(
        !managed_bases(&root, &[]).contains(&legacy_base),
        "a paths.cargo_targets_base override also excludes legacy"
    );

    let _ = std::fs::remove_dir_all(&state);
}

fn init_git_repo(root: &Path) {
    assert!(Command::new("git")
        .current_dir(root)
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .current_dir(root)
        .args(["config", "user.email", "fno-test@example.invalid"])
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .current_dir(root)
        .args(["config", "user.name", "fno test"])
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .current_dir(root)
        .args(["add", "crates/fake/Cargo.toml"])
        .status()
        .unwrap()
        .success());
}

fn plant_target(dir: &Path, quiet_secs: u64) {
    std::fs::create_dir_all(dir.join("debug/deps")).unwrap();
    std::fs::write(dir.join(CACHEDIR_TAG), b"Signature: target\n").unwrap();
    std::fs::write(dir.join("debug/deps/payload"), vec![0u8; 4096]).unwrap();
    age_every(dir, quiet_secs);
}

#[test]
fn reclaim_tree_build_output_removes_target_and_build_dirs_with_bytes() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("tree-output", "never-broken");
    init_git_repo(&env.root);
    let target = env.root.join("crates/fake/target");
    plant_target(&target, seven_h());
    let build = plant(&env.fno_base, "00", "aaaa11", seven_h(), true);
    std::env::set_var("CBD_TARGET_ANSWER", &target);
    let report = reclaim_tree_build_output(&env.root, SystemTime::now(), true);

    assert!(report.unread.is_none(), "{report:?}");
    assert_eq!(report.dirs.len(), 2, "{report:?}");
    assert!(report.dirs.iter().all(|(_, bytes)| *bytes > 0));
    assert!(!target.exists(), "target output is reclaimed");
    assert!(!build.exists(), "build shard is reclaimed");
}

#[test]
fn reclaim_tree_build_output_keeps_a_locked_target() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("tree-locked", "never-broken");
    init_git_repo(&env.root);
    let target = env.root.join("crates/fake/target");
    plant_target(&target, seven_h());
    std::env::set_var("CBD_TARGET_ANSWER", &target);
    let lock_path = target.join("debug/.cargo-lock");
    std::fs::write(&lock_path, b"").unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .open(&lock_path)
        .unwrap();
    unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX) };

    let report = reclaim_tree_build_output(&env.root, SystemTime::now(), true);

    assert!(target.exists(), "a build in progress keeps target output");
    assert!(report
        .kept
        .iter()
        .any(|(path, reason)| path == &phys(&target) && *reason == "build-in-progress"));
    drop(lock);
}

#[test]
fn occupied_trees_fails_closed_for_roster_and_respects_nested_tree() {
    let root = temp_root("occupied");
    let tree = root.join("wt");
    let nested = tree.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let reg = sj_registry(vec![sj_entry(
        "busy",
        &nested,
        Some("x-node"),
        crate::AgentStatus::Busy,
    )]);
    let mut row = crate::claude_roster::ClaudeAgentRow::new("done", Some("done"));
    row.session_id = Some("session".to_string());
    row.cwd = Some(tree.display().to_string());
    let roster = crate::claude_roster::ClaudeAgentsSnapshot::known(vec![row]);
    let ages = HashMap::from([("session".to_string(), Some(5_000))]);

    let occupied = occupied_trees(
        &[root.clone(), tree.clone(), nested.clone()],
        &reg,
        &roster,
        Some(&ages),
        1_200,
    )
    .unwrap();

    assert!(occupied.contains(&phys(&nested)), "{occupied:?}");
    assert!(!occupied.contains(&phys(&tree)), "{occupied:?}");
    assert!(occupied_trees(
        &[root.clone(), tree.clone()],
        &reg,
        &crate::claude_roster::ClaudeAgentsSnapshot::unknown("test"),
        None,
        1_200,
    )
    .is_err());

    let partial = crate::claude_roster::ClaudeAgentsSnapshot::Unknown {
        rows: Vec::new(),
        warnings: vec!["partial".to_string()],
    };
    assert_eq!(
        occupied_trees(&[], &sj_registry(Vec::new()), &partial, None, 1_200),
        Err("roster-unread")
    );

    let mut unplaced = crate::claude_roster::ClaudeAgentRow::new("working", Some("working"));
    unplaced.cwd = None;
    assert_eq!(
        occupied_trees(
            &[root, tree],
            &reg,
            &crate::claude_roster::ClaudeAgentsSnapshot::known(vec![unplaced]),
            None,
            1_200,
        ),
        Err("roster-row-unplaced")
    );
}

#[test]
fn idle_tree_pass_fails_closed_for_unread_registry_roster_and_lsof() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("idle-tree-errors", "never-broken");
    init_git_repo(&env.root);
    assert!(Command::new("git")
        .current_dir(&env.root)
        .args(["commit", "-qm", "fixture"])
        .status()
        .unwrap()
        .success());
    let linked = temp_root("idle-tree-errors-linked");
    std::fs::remove_dir_all(&linked).unwrap();
    assert!(Command::new("git")
        .current_dir(&env.root)
        .args(["worktree", "add", "-q"])
        .arg(&linked)
        .arg("HEAD")
        .status()
        .unwrap()
        .success());
    let target = linked.join("crates/fake/target");
    plant_target(&target, seven_h());
    std::env::set_var("CBD_TARGET_ANSWER", &target);

    let registry_error = idle_trees_with(
        &env.root,
        true,
        SystemTime::now(),
        Err("read failed".to_string()),
        crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()),
        &|_| Some(HashMap::new()),
        1_200,
    );
    assert_eq!(registry_error.unread.as_deref(), Some("registry-unread"));
    assert!(target.exists());

    let roster_error = idle_trees_with(
        &env.root,
        true,
        SystemTime::now(),
        Ok(sj_registry(Vec::new())),
        crate::claude_roster::ClaudeAgentsSnapshot::unknown("read failed"),
        &|_| Some(HashMap::new()),
        1_200,
    );
    assert_eq!(roster_error.unread.as_deref(), Some("roster-unread"));
    assert!(target.exists());

    std::env::set_var("FNO_TEST_LIVE_CARGO_CWDS", linked.display().to_string());
    let cargo_error = idle_trees_with(
        &env.root,
        true,
        SystemTime::now(),
        Ok(sj_registry(Vec::new())),
        crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()),
        &|_| Some(HashMap::new()),
        1_200,
    );
    assert!(cargo_error.unread.is_none(), "{cargo_error:?}");
    assert!(cargo_error
        .lines
        .iter()
        .any(|line| line.contains("reason=live-cargo")));
    assert!(target.exists());

    let _ = Command::new("git")
        .current_dir(&env.root)
        .args(["worktree", "remove", "--force"])
        .arg(&linked)
        .status();
    let _ = std::fs::remove_dir_all(&linked);
}

/// AC1-HP: tagged hash dir under the fallback base, fingerprinted, quiet
/// 7h, no tree resolves to it - reaped by the orphan lane, shard gone.
#[test]
fn orphan_lane_reaps_a_quiet_fingerprinted_dir_under_the_fallback_base() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("orphan", "never-broken");
    let orphan = plant(&env.fb_base, "00", "cafefe12", seven_h(), true);

    let rep = sweep(&env.root, true, SystemTime::now());

    assert_eq!(rep.bases, 2, "fno base + fallback base");
    assert!(rep.orphan_lane.is_none());
    assert_eq!(rep.orphans, 1);
    assert_eq!(rep.reaped, 1);
    assert!(!orphan.exists(), "the orphan is gone");
    assert!(
        !orphan.parent().unwrap().exists(),
        "the emptied shard dir is removed"
    );
    assert!(rep
        .lines
        .iter()
        .any(|l| l.contains("lane=orphan") && l.contains("reaped lane=orphan")));
    let summary = rep.lines.last().unwrap();
    assert!(summary.contains("orphans=1"), "{summary}");
    assert!(summary.contains("orphan_lane=on"), "{summary}");
}

/// A budget that dies before the first tree resolution leaves the sweep
/// honest: the orphan lane disables itself, named, and no byte reads
/// run, so the cap lane skips.
#[test]
fn an_expired_budget_disables_the_orphan_lane_and_skips_bytes() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("budget", "never-broken");
    plant(&env.fb_base, "00", "cafefe12", seven_h(), true);
    let dead = crate::disk_report::WalkBudget::start(std::time::Duration::ZERO);
    let pass = Pass {
        apply: false,
        now: SystemTime::now(),
        budget: Some(&dead),
        cut_limit: None,
    };
    let rep = sweep_roots_bounded(&[env.root.clone()], &pass);
    let lane = rep.orphan_lane.as_deref();
    assert_eq!(lane, Some("walk budget hit"), "{lane:?}");
    assert_eq!(rep.before_bytes, None);
    let summary = rep.lines.last().unwrap();
    assert!(summary.contains("before_bytes=unread"), "{summary}");
    assert!(summary.contains("cap_held=unread:1"), "{summary}");
}

/// Two folders over a cap of half a folder. The older one's tree is in use.
#[test]
fn the_cap_leaves_a_tree_in_use_and_a_cut_over_the_limit_waits() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("capheld", "never-broken");
    let held = plant(&env.fno_base, "00", "aaaa11", 2 * 3600, false);
    let other = plant(&env.fno_base, "00", "other01", 3600, false);
    let unit = crate::reclaim::tree_bytes(&held);
    std::env::set_var("FNO_CARGO_FREE_BYTES", unit.to_string());
    // A readable live set with no cargo in this tree.
    std::env::set_var("FNO_TEST_LIVE_CARGO_CWDS", &env.fb_parent);
    let pass = |cut_limit| Pass {
        apply: true,
        now: SystemTime::now(),
        budget: None,
        cut_limit,
    };
    let session = |status| Holding {
        registry: Some(Ok(sj_registry(vec![sj_entry(
            "w", &env.root, None, status,
        )]))),
        claimed: |_| false,
    };
    let roots = [env.root.clone()];
    let store = env.fb_parent.join("owners.json");

    let rep = sweep_roots_with(
        &roots,
        &pass(Some(unit / 2)),
        Some(store.clone()),
        &session(crate::AgentStatus::Live),
    );
    assert!(held.exists() && other.exists(), "nobody has seen this cut");
    assert_eq!((rep.reaped, rep.waiting_bytes), (0, unit));
    assert!(rep.lines.last().unwrap().contains("mode=waiting"));

    // A person reads the list first. That must not end the wait.
    let waiting = std::fs::read_to_string(&store).unwrap();
    assert!(waiting.contains(&format!("\"waiting_bytes\":{unit}")));
    let dry = Pass {
        apply: false,
        now: SystemTime::now() + Duration::from_secs(60),
        ..pass(None)
    };
    let live = session(crate::AgentStatus::Live);
    sweep_roots_with(&roots, &dry, Some(store.clone()), &live);
    assert_eq!(std::fs::read_to_string(&store).unwrap(), waiting);

    let rep = sweep_roots_with(
        &roots,
        &pass(None),
        None,
        &session(crate::AgentStatus::Live),
    );
    assert!(held.exists() && !other.exists(), "{rep:?}");
    let summary = rep.lines.last().unwrap();
    assert!(summary.contains("cap_held=session:1"), "{summary}");
    let over = format!("over_cap_bytes={}", unit - unit / 2);
    assert!(summary.contains(&over), "{summary}");

    // An ended session frees the tree. A claim or an unread registry does not.
    let mut holding = session(crate::AgentStatus::Exited);
    holding.claimed = |_| true;
    sweep_roots_with(&roots, &pass(None), None, &holding);
    assert!(held.exists(), "claimed");
    holding.claimed = |_| false;
    holding.registry = Some(Err(()));
    sweep_roots_with(&roots, &pass(None), None, &holding);
    assert!(held.exists(), "registry unread");
    let ended = session(crate::AgentStatus::Exited);
    sweep_roots_with(&roots, &pass(None), None, &ended);
    assert!(!held.exists());
}

/// An update and an install run the full cleanup, and nobody read a list: a
/// cut over the limit waits. The same command by name is a person's, and goes.
#[test]
fn an_update_leaves_a_cut_over_the_limit_to_a_person() {
    use crate::reclaim::tests::{install_fake_uv, ReclaimTestEnv};
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("update-limit", "never-broken");
    init_git_repo(&env.root);
    let _restore = ReclaimTestEnv::new();
    let state = env.fb_parent.join("state");
    let temp = env.fb_parent.join("temp");
    std::fs::create_dir_all(&temp).unwrap();
    install_fake_uv(&env.fb_parent);
    std::env::set_var("HOME", env.fb_parent.join("home"));
    std::env::set_var("CODEX_HOME", state.join("codex"));
    std::env::set_var("FNO_RECLAIM_STATE_ROOT", &state);
    std::env::set_var("FNO_RECLAIM_TEMP_ROOT", &temp);
    std::env::set_var("FNO_TEST_LIVE_CARGO_CWDS", &env.fb_parent);
    std::env::set_current_dir(&env.root).unwrap();
    let orphan = plant(&env.fb_base, "00", "cafefe12", seven_h(), true);
    // Sparse: over the limit in length, nothing on the disk.
    std::fs::File::options()
        .write(true)
        .open(orphan.join("debug/deps/payload"))
        .and_then(|file| file.set_len(CAP_CEILING_BYTES + (1 << 30)))
        .unwrap();
    age_every(&orphan, seven_h());
    let home = crate::paths::AgentsHome::at(state.join("agents"));
    let run = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        crate::reclaim::run_reclaim(&args, &home)
    };

    assert_eq!(run(&crate::reclaim::AFTER_INSTALL), 0);
    assert!(orphan.exists(), "nobody has seen this cut");
    let receipt = std::fs::read_to_string(state.join("state/reclaim/last-run.json")).unwrap();
    for part in [
        "mode=waiting",
        "25.0 GB of cargo build folders, over the 24 GB",
        "fno agent internal fleet reclaim cargo-build-dirs --apply",
    ] {
        assert!(receipt.contains(part), "{part}: {receipt}");
    }

    assert_eq!(run(&["cargo-build-dirs", "--apply"]), 0);
    assert!(!orphan.exists(), "a person asked for this lane by name");
}

/// AC2-EDGE: quiet 2h is fresh; no fingerprint under the fallback base is
/// foreign; a held `.cargo-lock` is build-in-progress. Nothing is reaped.
#[test]
fn fresh_foreign_and_locked_rows_are_kept() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("keeps", "never-broken");
    let fresh = plant(&env.fb_base, "00", "fresh01", 2 * 3600, true);
    let foreign = plant(&env.fb_base, "00", "foreig33", seven_h(), false);
    let locked = plant(&env.fb_base, "00", "locked44", seven_h(), true);
    std::fs::create_dir_all(locked.join("debug")).unwrap();
    let lock_path = locked.join("debug/.cargo-lock");
    std::fs::write(&lock_path, b"").unwrap();
    // A held lock file with a fresh mtime reads as an active build via the
    // quiet guard alone; age it so this test exercises the flock itself.
    age_every(&locked, seven_h());
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .open(&lock_path)
        .unwrap();
    unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX) };

    let rep = sweep(&env.root, true, SystemTime::now());

    assert_eq!(rep.reaped, 0, "nothing may go");
    assert!(fresh.exists());
    assert!(foreign.exists());
    assert!(locked.exists(), "a held cargo lock protects the row");
    assert!(rep
        .lines
        .iter()
        .any(|l| l.contains("lane=fresh") && l.contains("fresh01")));
    assert!(rep
        .lines
        .iter()
        .any(|l| l.contains("lane=foreign") && l.contains("foreig33")));
    assert!(rep
        .lines
        .iter()
        .any(|l| l.contains("lane=build-in-progress")));
    drop(lock);
}

/// The layout of cargo 1.100: `<profile>/build/<package>/<hash>`, and
/// `.cargo-build-lock` for a build that runs.
#[test]
fn the_cargo_1_100_layout_proves_membership_use_and_a_live_build() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("newlayout", "never-broken");
    let plant_new = |hash: &str, package: &str| {
        let dir = plant(&env.fb_base, "00", hash, 0, false);
        let unit = dir.join("debug/build").join(package).join("beef");
        std::fs::create_dir_all(unit.join("fingerprint")).unwrap();
        std::fs::create_dir_all(unit.join("out")).unwrap();
        std::fs::write(dir.join("debug/.cargo-build-lock"), b"").unwrap();
        age_every(&dir, seven_h());
        dir
    };
    let ours = plant_new("aa01", "fakepkg");
    let foreign = plant_new("aa02", "otherpkg");
    let locked = plant_new("aa03", "fakepkg");
    let busy = plant_new("aa04", "fakepkg");
    std::fs::write(busy.join("debug/build/fakepkg/beef/out/a.o"), b"").unwrap();
    let lock = std::fs::File::open(locked.join("debug/.cargo-build-lock")).unwrap();
    unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX) };

    let rep = sweep(&env.root, true, SystemTime::now());

    assert!(!ours.exists(), "{:?}", rep.lines);
    for (dir, lane) in [
        (foreign, "lane=foreign"),
        (locked, "lane=build-in-progress"),
        (busy, "lane=fresh"),
    ] {
        assert!(dir.exists(), "{lane}: {:?}", rep.lines);
        let path = dir.display().to_string();
        let kept = |l: &String| l.contains(lane) && l.ends_with(&path);
        assert!(rep.lines.iter().any(kept), "{lane}: {:?}", rep.lines);
    }
    drop(lock);
}

/// AC3-ERR: one tree whose cargo metadata exits non-zero disables the
/// orphan lane for the run and names the manifest in the summary.
#[test]
fn a_failing_manifest_disables_the_orphan_lane_and_names_itself() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("broken", "broken");
    std::fs::create_dir_all(env.root.join("crates/broken")).unwrap();
    std::fs::write(
        env.root.join("crates/broken/Cargo.toml"),
        "[package]\nname = 'broken'\nversion = '0.1.0'\n",
    )
    .unwrap();
    let orphan = plant(&env.fb_base, "00", "cafefe99", seven_h(), true);
    // Past the age limit, and it can be the folder of the tree that failed.
    let aged = plant(&env.fno_base, "00", "a9ed01", 2 * AGE_SECS, true);

    let rep = sweep(&env.root, true, SystemTime::now());

    assert_eq!(rep.orphans, 0);
    assert_eq!(rep.reaped, 0);
    assert!(aged.exists(), "{:?}", rep.lines);
    assert!(
        orphan.exists(),
        "a blind orphan sweep is the one mistake this lane cannot undo"
    );
    let named = env.root.join("crates/broken/Cargo.toml");
    assert!(
        rep.orphan_lane.as_deref() == Some(named.to_str().unwrap()),
        "{:?}",
        rep.orphan_lane
    );
    let summary = rep.lines.last().unwrap();
    assert!(
        summary.contains(&format!("orphan_lane=disabled:{}", named.display())),
        "{summary}"
    );
}

/// The CI incident this guards against: `cargo test` drops `.cargo-lock`
/// once compiling ends, so the gap between one test binary exiting and
/// the next one starting holds no lock and no open file - the cap lane
/// reaped the build dir a live `cargo test` was still running out of.
/// The live process's own tree stays off the cap lane's table even when
/// it is the only row standing between the sweep and the cap.
#[test]
fn cap_keeps_a_row_a_live_cargo_process_owns() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("caplive", "never-broken");
    // The fake cargo always answers CBD_FNO_ANSWER for this tree, so
    // this is the exact dir a live cargo process running from
    // `env.root` would own. Quiet past CAP_MIN_QUIET_SECS, and OLDER
    // than `other`, so the oldest-first sort would pick this row before
    // `other` if the live veto ever broke - at quiet 0 the floor alone
    // would save it, and the veto itself would go untested.
    let live = plant(&env.fno_base, "00", "aaaa11", 2 * 3600, false);
    let other = plant(&env.fno_base, "00", "other01", 3600, false);
    let unit = crate::reclaim::tree_bytes(&live);
    std::env::set_var("FNO_CARGO_FREE_BYTES", unit.to_string());
    std::env::set_var("FNO_TEST_LIVE_CARGO_CWDS", &env.root);

    let rep = sweep(&env.root, true, SystemTime::now());

    assert!(
        live.exists(),
        "a live cargo process's own build dir is never a cap candidate"
    );
    assert!(
        !other.exists(),
        "an unrelated row still goes under cap pressure"
    );
    assert_eq!(rep.reaped, 1, "{rep:?}");
    assert!(rep.lines.iter().any(|l| l.contains("kept lane=cargo-live")));
    assert!(rep.lines.iter().any(|l| l.contains("reaped lane=cap")));
    let summary = rep.lines.last().unwrap();
    assert!(summary.contains("cap_exceeded=true"), "{summary}");
    assert!(summary.contains("cap_held=cargo-live:1"), "{summary}");
}

/// AC-ERR: a live cargo cwd whose OWN tree cannot answer its manifests
/// makes the live read itself untrustworthy - an empty live set is then
/// not proof nothing is live. The cap lane must fail closed to
/// `FRESH_SECS`, not fall back to the far shorter `CAP_MIN_QUIET_SECS`
/// floor a trustworthy read would use.
#[test]
fn an_unreadable_live_tree_falls_the_cap_floor_back_to_fresh_secs() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("livefail", "broken");
    std::fs::create_dir_all(env.root.join("crates/broken")).unwrap();
    std::fs::write(
        env.root.join("crates/broken/Cargo.toml"),
        "[package]\nname = 'broken'\nversion = '0.1.0'\n",
    )
    .unwrap();
    // A live cargo cwd inside `env.root` itself: `answer_tree` cannot
    // answer this tree (the broken manifest), so `live_shards` comes
    // back `Err`, not an empty `Ok`.
    std::env::set_var("FNO_TEST_LIVE_CARGO_CWDS", &env.root);
    // Quiet past CAP_MIN_QUIET_SECS but short of FRESH_SECS: a
    // trustworthy live read would let the cap lane reap this row.
    let row = plant(&env.fno_base, "00", "cafe5678", 1000, false);
    std::env::set_var("FNO_CARGO_FREE_BYTES", "0");

    let rep = sweep(&env.root, true, SystemTime::now());

    assert!(
        row.exists(),
        "an unreadable live read must fail closed to FRESH_SECS, not CAP_MIN_QUIET_SECS"
    );
    assert_eq!(rep.reaped, 0, "{rep:?}");
}

fn sj_entry(
    name: &str,
    cwd: &Path,
    node: Option<&str>,
    status: crate::AgentStatus,
) -> crate::state::RegistryEntry {
    crate::state::RegistryEntry {
        name: name.to_string(),
        cwd: cwd.display().to_string(),
        node: node.map(str::to_string),
        status,
        ..Default::default()
    }
}

fn sj_registry(entries: Vec<crate::state::RegistryEntry>) -> crate::state::Registry {
    crate::state::Registry {
        entries,
        ..Default::default()
    }
}

/// AC2-ERR: an unread join prints `node=unread session=unread`, never
/// `none` - `none` is what the orphan lane and a person act on.
#[test]
fn an_unread_join_prints_unread_never_none() {
    let dir = temp_root("unread");
    std::fs::create_dir_all(&dir).unwrap();
    let row = Row {
        path: dir.join("base/00/cafe0001"),
        bytes: Some(1),
        quiet: Duration::from_secs(7 * 3600),
        under_fno: false,
        owner: None,
        held: None,
        membership: false,
    };

    let line = row_line("kept", "within-age", &row, &HolderView::Unread);

    assert!(line.contains("owner=none"), "{line}");
    assert!(line.contains("node=unread session=unread"), "{line}");
    assert!(!line.contains("node=none"), "{line}");
}

/// AC3-HP + AC3-ERR: source dirs named `target` that carry a CACHEDIR.TAG
/// survive a maximum-pressure apply sweep and remove_for, and no row line
/// names any of them.
#[test]
fn sweep_never_touches_a_source_dir_named_target() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = setup("safetargets", "never-broken");
    // Cap of 1 byte: every lane is under maximum pressure.
    std::env::set_var("FNO_CARGO_FREE_BYTES", "1");
    let sources = [
        env.root.join("cli/src/fno/target"),
        env.root.join("skills/target"),
        env.root.join("tests/target"),
    ];
    for src in &sources {
        std::fs::create_dir_all(src).unwrap();
        std::fs::write(
            src.join(CACHEDIR_TAG),
            b"Signature: 8a477f597d28d172789f068868ba2775\n",
        )
        .unwrap();
        std::fs::write(src.join("payload"), vec![0u8; 4096]).unwrap();
        age_every(src, seven_h());
    }
    // Real build rows so the lanes have work to do under the 1-byte cap.
    let under_fno = plant(&env.fno_base, "00", "aaaa11", seven_h(), true);
    let under_fb = plant(&env.fb_base, "00", "bbbb22", seven_h(), true);

    let rep = sweep(&env.root, true, SystemTime::now());
    let _ = remove_for(&env.root);

    for src in &sources {
        assert!(src.exists(), "{} must survive", src.display());
        assert!(
            src.join("payload").is_file(),
            "{} payload must survive",
            src.display()
        );
    }
    assert!(
        !under_fno.exists() && !under_fb.exists(),
        "the lanes actually ran under the 1-byte cap"
    );
    assert!(
        rep.lines.iter().all(|l| !l.contains("/target")),
        "no row line names a source dir named target: {:?}",
        rep.lines
    );
}

// --- footnote-checkout gate -------------------------------------------

/// A footnote-shaped fixture: wrapper-naming config plus the wrapper file.
fn plant_footnote(root: &Path) {
    std::fs::create_dir_all(root.join(".cargo")).unwrap();
    std::fs::write(
        root.join(".cargo/config.toml"),
        b"[build]\nrustc-wrapper = \"scripts/lib/cargo-rustc-wrapper.sh\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("scripts/lib")).unwrap();
    std::fs::write(
        root.join("scripts/lib/cargo-rustc-wrapper.sh"),
        b"#!/bin/sh\n",
    )
    .unwrap();
}

#[test]
fn is_fleet_cargo_checkout_requires_wrapper_config_and_file() {
    let root = temp_root("gate-fs");
    assert!(!is_fleet_cargo_checkout(&root), "no config earns no pass");
    std::fs::create_dir_all(root.join(".cargo")).unwrap();
    std::fs::write(
        root.join(".cargo/config.toml"),
        b"[build]\nincremental = false\n",
    )
    .unwrap();
    assert!(
        !is_fleet_cargo_checkout(&root),
        "config without the wrapper line earns no pass"
    );
    plant_footnote(&root);
    assert!(
        is_fleet_cargo_checkout(&root),
        "wrapper-naming config plus wrapper file passes"
    );
}

#[test]
fn fill_pane_env_footnote_fills_and_foreign_scrubs() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved_build = std::env::var_os("CARGO_BUILD_BUILD_DIR");
    let saved_scc = std::env::var_os("SCCACHE_DIR");
    let saved_idle = std::env::var_os("SCCACHE_IDLE_TIMEOUT");
    let saved_base = std::env::var_os("FNO_CARGO_TARGETS_BASE");
    let root = temp_root("pane-fn");
    plant_footnote(&root);
    let foreign = temp_root("pane-for");
    let base = temp_root("pane-base").join("bd");
    std::env::remove_var("CARGO_BUILD_BUILD_DIR");
    std::env::remove_var("SCCACHE_DIR");
    std::env::set_var("FNO_CARGO_TARGETS_BASE", &base);
    std::env::set_var("SCCACHE_IDLE_TIMEOUT", "60");
    fill_pane_env(&root);
    let v = std::env::var_os("CARGO_BUILD_BUILD_DIR");
    assert!(
        v.as_deref()
            .map(|s| s.to_string_lossy().ends_with("/{workspace-path-hash}"))
            == Some(true),
        "a footnote pane earns the fill: {v:?}"
    );
    std::env::remove_var("CARGO_BUILD_BUILD_DIR");
    std::env::set_var("CARGO_BUILD_BUILD_DIR", "/own/base/hash");
    std::env::set_var("SCCACHE_DIR", "/own/sccache");
    fill_pane_env(&root);
    assert_eq!(
        std::env::var_os("CARGO_BUILD_BUILD_DIR").as_deref(),
        Some(std::ffi::OsStr::new("/own/base/hash")),
        "a footnote pane honors a preset"
    );
    std::env::set_var("CARGO_BUILD_BUILD_DIR", "/own/base/hash");
    fill_pane_env(&foreign);
    assert_eq!(
        std::env::var_os("CARGO_BUILD_BUILD_DIR").as_deref(),
        None,
        "a foreign pane scrubs the inherited fill"
    );
    assert_eq!(
        std::env::var_os("SCCACHE_DIR").as_deref(),
        None,
        "a foreign pane scrubs SCCACHE_DIR too"
    );
    assert_eq!(
        std::env::var_os("SCCACHE_IDLE_TIMEOUT").as_deref(),
        Some(std::ffi::OsStr::new("60")),
        "the idle timeout default is untouched by the scrub"
    );
    for (k, v) in [
        ("CARGO_BUILD_BUILD_DIR", saved_build),
        ("SCCACHE_DIR", saved_scc),
        ("SCCACHE_IDLE_TIMEOUT", saved_idle),
    ] {
        match v {
            Some(v) => std::env::set_var(k, &v),
            None => std::env::remove_var(k),
        }
    }
    match saved_base {
        Some(v) => std::env::set_var("FNO_CARGO_TARGETS_BASE", &v),
        None => std::env::remove_var("FNO_CARGO_TARGETS_BASE"),
    }
    std::fs::remove_dir_all(&root).ok();
    std::fs::remove_dir_all(&foreign).ok();
    std::fs::remove_dir_all(&base).ok();
}
