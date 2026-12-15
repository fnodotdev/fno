use super::*;

fn call(cwd: &Path, path: &str) -> Payload {
    serde_json::from_value(json!({
        "hook_event_name": "PermissionRequest",
        "cwd": cwd.to_string_lossy(),
        "tool_name": "EnterWorktree",
        "tool_input": {"path": path}
    }))
    .unwrap()
}

#[test]
fn allows_only_the_workers_own_claimed_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("worktrees");
    let wt = base.join("repo").join("node");
    let sibling = base.join("repo").join("other");
    let outside = tmp.path().join("elsewhere");
    for dir in [&wt, &sibling, &outside, &tmp.path().join("repo")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let repo = tmp.path().join("repo");

    assert!(allows(&call(&repo, &wt.to_string_lossy()), &wt));
    // Relative paths resolve against the payload cwd.
    assert!(allows(&call(&base, "repo/node"), &wt));
    // A sibling under the same base, the base, an outside dir, a missing
    // dir: the prompt stays.
    assert!(!allows(&call(&repo, &sibling.to_string_lossy()), &wt));
    assert!(!allows(&call(&repo, &base.to_string_lossy()), &wt));
    assert!(!allows(&call(&repo, &outside.to_string_lossy()), &wt));
    assert!(!allows(
        &call(&repo, &base.join("gone").to_string_lossy()),
        &wt
    ));
    // A `..` escape canonicalizes out of the worktree.
    let escape = format!("{}/repo/node/../other", base.display());
    assert!(!allows(&call(&repo, &escape), &wt));
    // Another tool, or the create form with no path, never allows.
    let mut other = call(&repo, &wt.to_string_lossy());
    other.tool_name = "Bash".into();
    assert!(!allows(&other, &wt));
    let create: Payload =
        serde_json::from_value(json!({"tool_name": "EnterWorktree", "tool_input": {"name": "x"}}))
            .unwrap();
    assert!(!allows(&create, &wt));

    // Every path answer leaves a row with a reason, so a stalled worker
    // tells a declined path (ask) from a hook that never answered (no
    // row), and a later reader classifies the residual asks.
    let inside = call(&repo, &wt.to_string_lossy());
    let declined = call(&repo, &outside.to_string_lossy());
    let gone = call(&repo, &base.join("gone").to_string_lossy());
    assert_eq!(
        classify(&inside, Some((wt.as_path(), "own_worktree")), false),
        Some(("allow", "own_worktree"))
    );
    // The manifest source answers allow with its own tag, so a later
    // reader tells which claim source resolved.
    assert_eq!(
        classify(&inside, Some((wt.as_path(), "own_manifest")), false),
        Some(("allow", "own_manifest"))
    );
    assert_eq!(
        classify(&inside, Some((wt.as_path(), "own_claim")), false),
        Some(("allow", "own_claim"))
    );
    assert_eq!(
        classify(&declined, Some((wt.as_path(), "own_manifest")), false),
        Some(("ask", "not_own"))
    );
    assert_eq!(
        classify(&declined, None, false),
        Some(("ask", "own_unresolved"))
    );
    assert_eq!(
        classify(&gone, Some((wt.as_path(), "own_worktree")), false),
        Some(("deny", "nonexistent"))
    );
    assert_eq!(classify(&gone, None, false), Some(("deny", "nonexistent")));
    assert_eq!(
        classify(&other, Some((wt.as_path(), "own_worktree")), false),
        None
    );
    assert_eq!(
        classify(&create, Some((wt.as_path(), "own_worktree")), false),
        None
    );

    // The deadline arm: an existing target whose claim never resolved
    // denies loudly with the retry message instead of parking a prompt
    // nobody can answer. A resolved claim wins the allow however late;
    // a missing target still reads nonexistent, not timeout.
    assert_eq!(classify(&declined, None, true), Some(("deny", "timeout")));
    assert_eq!(
        classify(&declined, Some((wt.as_path(), "own_manifest")), true),
        Some(("ask", "not_own")),
        "a resolved-but-mismatched claim stays ask: the session knows the target is not its own"
    );
    assert_eq!(classify(&gone, None, true), Some(("deny", "nonexistent")));
    let message = timeout_message(&declined);
    assert!(message.contains("exists"));
    assert!(message.contains("retry EnterWorktree"));
    assert!(!message.contains("does not exist"));
}

#[test]
fn the_deny_message_names_the_claimed_worktree() {
    let repo = Path::new("/repo");
    let wt = Path::new("/base/repo/node");
    let gone = call(repo, "/base/repo/gone");
    assert_eq!(
            deny_message(&gone, Some(wt)),
            "EnterWorktree target /base/repo/gone does not exist; this session's claimed worktree is /base/repo/node"
        );
    let unresolved = deny_message(&gone, None);
    assert!(unresolved.contains("no claimed worktree resolves"));
    assert!(unresolved.contains("does not exist"));
}

#[cfg(unix)]
#[test]
fn a_symlink_under_the_base_pointing_out_is_not_the_claimed_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("worktrees/repo/node");
    let outside = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let link = tmp.path().join("worktrees/link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    assert!(!allows(&call(tmp.path(), &link.to_string_lossy()), &wt));
}

/// One checkout under `base/<folder>/<node>` whose record sits in
/// `repo/.git/worktrees/<node>`, with the record's back-pointer set by
/// `back`.
fn checkout(base: &Path, repo: &Path, folder: &str, node: &str, back: bool) -> PathBuf {
    let record = repo.join(".git/worktrees").join(node);
    std::fs::create_dir_all(&record).unwrap();
    let wt = base.join(folder).join(node);
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", record.display())).unwrap();
    if back {
        let git = wt.canonicalize().unwrap().join(".git");
        std::fs::write(record.join("gitdir"), format!("{}\n", git.display())).unwrap();
    }
    wt
}

#[test]
fn the_claim_names_the_worktree_by_the_repo_and_its_back_pointer() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("checkout");
    let state = tmp.path().join("state");
    let base = crate::paths_cli::legacy_worktrees_base(&state);
    // The folder name differs from the repo's name on purpose.
    let wt = checkout(&base, &repo, "renamed", "node", true);
    // A planted folder names a real record, but the record does not name it.
    let planted = base.join("renamed/planted");
    std::fs::create_dir_all(&planted).unwrap();
    std::fs::write(
        planted.join(".git"),
        format!("gitdir: {}\n", repo.join(".git/worktrees/node").display()),
    )
    .unwrap();
    // A checkout of a different repo.
    let foreign = base.join("renamed/foreign");
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(
        foreign.join(".git"),
        "gitdir: /elsewhere/.git/worktrees/foreign\n",
    )
    .unwrap();
    let unrecorded = checkout(&base, &repo, "renamed", "unrecorded", false);
    let configured = tmp.path().join("custom");
    std::fs::create_dir_all(&configured).unwrap();
    let all = bases_for(configured, &state);
    assert_eq!(
        own_worktree_in(&all, &repo, "node"),
        Some(wt.canonicalize().unwrap())
    );
    // A spawn's cwd names a worktree only through the same record check.
    let real = wt.canonicalize().unwrap();
    assert_eq!(
        candidate_under(&all, &real.join("src")),
        Some((real.clone(), "node".to_string()))
    );
    assert_eq!(candidate_under(&all, tmp.path()), None);
    assert!(names_this_node(None, "node") && names_this_node(Some(""), "node"));
    assert!(names_this_node(Some("node"), "node"));
    assert!(!names_this_node(Some("other"), "node"));
    // The child's node comes from the spawn payload: a worker spawned into
    // `node` gets its folder whatever the spawner's own env names.
    assert_eq!(
        verified_in(&all, &repo, &real, Some("node")),
        Some(real.clone())
    );
    assert_eq!(verified_in(&all, &repo, &real, None), Some(real.clone()));
    assert_eq!(verified_in(&all, &repo, &real, Some("other")), None);
    assert_eq!(own_worktree_in(&all, &repo, "planted"), None);
    assert_eq!(own_worktree_in(&all, &repo, "foreign"), None);
    assert_eq!(own_worktree_in(&all, &repo, "unrecorded"), None);
    assert!(unrecorded.exists());
}

/// One manifest in a spaces worktrees dir, with the fields the claim
/// reads. The real manifest carries frontmatter and a body; the reader
/// scans lines, so a flat body stands in for both.
fn manifest(dir: &Path, name: &str, session: &str, owner: &str, node: &str) {
    let wt_dir = dir.join(name);
    std::fs::create_dir_all(&wt_dir).unwrap();
    std::fs::write(
        wt_dir.join("target-state.md"),
        format!("harness_session_id: {session}\nowner_cwd: \"{owner}\"\ngraph_node_id: {node}\n"),
    )
    .unwrap();
}

#[test]
fn the_session_manifest_claims_its_worktree_through_the_records() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("checkout");
    let state = tmp.path().join("state");
    let base = crate::paths_cli::legacy_worktrees_base(&state);
    let wt = checkout(&base, &repo, "renamed", "node", true);
    let real = wt.canonicalize().unwrap();
    let all = vec![base.clone()];

    // Admit arm: the session's own manifest naming the recorded
    // worktree in owner_cwd resolves the claim.
    let spaces = tmp.path().join("spaces-a");
    manifest(&spaces, "x-node", "s-a", &real.to_string_lossy(), "node");
    assert_eq!(
        manifest_claim_in("s-a", &spaces, &all, &repo),
        Some(real.clone())
    );

    // Withhold arm, foreign session: another caller with no manifest of
    // its own is not admitted by one naming a different session.
    assert_eq!(manifest_claim_in("s-b", &spaces, &all, &repo), None);

    // Withhold arm, planted owner_cwd: the node resolves to the real
    // worktree, but owner_cwd names an unrecorded existing dir, so the
    // equality check refuses.
    let planted = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&planted).unwrap();
    let spaces = tmp.path().join("spaces-c");
    manifest(&spaces, "x-c", "s-c", &planted.to_string_lossy(), "node");
    assert_eq!(manifest_claim_in("s-c", &spaces, &all, &repo), None);

    // Withhold arm, unrecorded node: the record round-trip fails, so an
    // existing but unrecorded checkout admits nothing.
    let unrecorded = checkout(&base, &repo, "renamed", "unrecorded2", false);
    let spaces = tmp.path().join("spaces-d");
    manifest(
        &spaces,
        "x-d",
        "s-d",
        &unrecorded.canonicalize().unwrap().to_string_lossy(),
        "unrecorded2",
    );
    assert_eq!(manifest_claim_in("s-d", &spaces, &all, &repo), None);

    // Withhold arm, charset: a graph_node_id with a path separator is
    // skipped before any record probe.
    let spaces = tmp.path().join("spaces-e");
    manifest(
        &spaces,
        "x-e",
        "s-e",
        &real.to_string_lossy(),
        "node/../../escape",
    );
    assert_eq!(manifest_claim_in("s-e", &spaces, &all, &repo), None);

    // Withhold arm, no manifest at all.
    let spaces = tmp.path().join("spaces-f");
    std::fs::create_dir_all(&spaces).unwrap();
    assert_eq!(manifest_claim_in("s-a", &spaces, &all, &repo), None);
}

/// Claude's job record for `session`: the `--name` the session was launched
/// under, in the shape `target start` reads.
fn job_record(home: &Path, session: &str, name: &str) {
    let dir = home.join(".claude/jobs").join(session);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("state.json"),
        format!(r#"{{"respawnFlags":["--name","{name}"]}}"#),
    )
    .unwrap();
}

/// One claim in a private claims root, held by `holder`. With
/// `unavailable`, the row carries no pid, so its verdict reads from the
/// TTL alone and the clock arm can expire it cleanly. Claims live in
/// the store the read path opens, so the seed goes through the store's
/// own acquire, never a hand-written lockfile.
fn seed_claim(root: &Path, node: &str, holder: &str, unavailable: bool) {
    let opts = crate::claims::AcquireOpts {
        pid: (!unavailable).then(std::process::id),
        pid_unavailable: unavailable,
        ttl_ms: Some(900_000),
        reason: Some("test window".into()),
        root: Some(root.to_path_buf()),
        ..Default::default()
    };
    assert!(matches!(
        crate::claims::acquire(&format!("node:{node}"), holder, opts),
        crate::claims::AcquireOutcome::Acquired(_)
    ));
}

/// Point `FNO_STATE_DIR` at `state` for the scope. [`crate::claims::test_env_lock`]
/// serializes the pin, so a parallel test's state-root resolution never
/// flips mid-read, and the previous value survives a panicking assert.
struct StateDirGuard {
    previous: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl StateDirGuard {
    fn set(state: &Path) -> Self {
        let _lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var_os("FNO_STATE_DIR");
        std::env::set_var("FNO_STATE_DIR", state);
        Self { previous, _lock }
    }
}

impl Drop for StateDirGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(v) => std::env::set_var("FNO_STATE_DIR", v),
            None => std::env::remove_var("FNO_STATE_DIR"),
        }
    }
}

#[test]
fn the_live_claim_admits_the_entered_tree_for_its_holder() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("checkout");
    let state = tmp.path().join("state");
    let base = crate::paths_cli::legacy_worktrees_base(&state);
    let wt = checkout(&base, &repo, "renamed", "x-claim", true);
    let real = wt.canonicalize().unwrap();
    let root = tmp.path().join("claims-root");
    // The leg's bases(cwd) resolves the state root from the ambient
    // pins, so the pin names this test's own state dir; without it the
    // candidate walk would scan the machine's real bases and miss the
    // tmp tree.
    let _state = StateDirGuard::set(&state);
    let claude_home = tmp.path().join("claude-home");
    let claude = crate::claude_ask::ClaudeHome::at(&claude_home);

    // Admit arm: the holder's own live claim admits the recorded tree.
    seed_claim(&root, "x-claim", "target-session:s-claim", false);
    assert_eq!(
        claims_leg_in(
            "s-claim",
            None,
            0,
            &repo,
            &wt.to_string_lossy(),
            Some(&root),
            &claude
        ),
        Some((real, "own_claim"))
    );

    // The half-laid arm is the point: no .git file, no record, a bare
    // dir a killed worktree add left behind - the claim still admits it.
    let half = base.join("renamed").join("x-half");
    std::fs::create_dir_all(&half).unwrap();
    seed_claim(&root, "x-half", "target-session:s-claim", false);
    assert_eq!(
        claims_leg_in(
            "s-claim",
            None,
            0,
            &repo,
            &half.to_string_lossy(),
            Some(&root),
            &claude
        ),
        Some((half.canonicalize().unwrap(), "own_claim"))
    );

    // Withhold arm, another session's claim: the holder must name the
    // asking session. A fresh node, because the store never overwrites
    // a live row with a different holder.
    let other = checkout(&base, &repo, "renamed", "x-other", true);
    seed_claim(&root, "x-other", "target-session:s-other", false);
    assert_eq!(
        claims_leg_in(
            "s-claim",
            None,
            0,
            &repo,
            &other.to_string_lossy(),
            Some(&root),
            &claude
        ),
        None
    );

    // Withhold arm, expired claim: a stale TTL admits nobody. Acquire
    // refuses a sub-minimum ttl, so the seed acquires normally and then
    // drives the row's expiry into the past on the same store.
    let expired = checkout(&base, &repo, "renamed", "x-expired", true);
    seed_claim(&root, "x-expired", "target-session:s-claim", true);
    {
        let dir = crate::claims_root::claims_dir("node:x-expired", Some(&root)).unwrap();
        let conn = crate::claim_store::open_directory(&dir).unwrap();
        conn.execute(
            "UPDATE claims SET expires_at = acquired_at - 1000 WHERE key = 'node:x-expired'",
            [],
        )
        .unwrap();
    }
    assert_eq!(
        claims_leg_in(
            "s-claim",
            None,
            0,
            &repo,
            &expired.to_string_lossy(),
            Some(&root),
            &claude
        ),
        None
    );

    // Withhold arm, no claim at all.
    assert_eq!(
        claims_leg_in(
            "s-unclaimed",
            None,
            0,
            &repo,
            &wt.to_string_lossy(),
            Some(&root),
            &claude
        ),
        None
    );

    // Withhold arms, empty session or empty path: never admit.
    assert_eq!(
        claims_leg_in(
            "",
            None,
            0,
            &repo,
            &wt.to_string_lossy(),
            Some(&root),
            &claude
        ),
        None
    );
    assert_eq!(
        claims_leg_in("s-claim", None, 0, &repo, "", Some(&root), &claude),
        None
    );

    // Withhold arm, a path outside any base: no candidate, no claim ask.
    let outside = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    seed_claim(&root, "x-claim", "target-session:s-claim", false);
    assert_eq!(
        claims_leg_in(
            "s-claim",
            None,
            0,
            &repo,
            &outside.to_string_lossy(),
            Some(&root),
            &claude
        ),
        None
    );

    // Handover arms: start outran its bound, so the node still reads the
    // dispatch's TTL-expired `spawn-handover:<worker>` claim and no session
    // claim. The worker the spawn named admits; another name, or a handover
    // older than the admit window, keeps the ask.
    let handed = checkout(&base, &repo, "renamed", "x-handed", true);
    seed_claim(&root, "x-handed", "spawn-handover:t-worker", true);
    {
        let dir = crate::claims_root::claims_dir("node:x-handed", Some(&root)).unwrap();
        let conn = crate::claim_store::open_directory(&dir).unwrap();
        conn.execute(
            "UPDATE claims SET expires_at = acquired_at - 1000 WHERE key = 'node:x-handed'",
            [],
        )
        .unwrap();
    }
    let path = handed.to_string_lossy();
    let now = chrono::Utc::now().timestamp_millis();
    assert_eq!(
        claims_leg_in(
            "s-new",
            Some("t-worker"),
            now,
            &repo,
            &path,
            Some(&root),
            &claude
        ),
        Some((handed.canonicalize().unwrap(), "own_handover"))
    );
    assert_eq!(
        claims_leg_in(
            "s-new",
            Some("t-other"),
            now,
            &repo,
            &path,
            Some(&root),
            &claude
        ),
        None
    );
    assert_eq!(
        claims_leg_in("s-new", None, now, &repo, &path, Some(&root), &claude),
        None
    );
    // Second rung: a thread spawn sets `--name`, not the env var, so
    // claude's job record for the session names the worker instead.
    job_record(&claude_home, "s-job", "t-worker");
    job_record(&claude_home, "s-rival", "t-rival");
    assert_eq!(
        claims_leg_in("s-job", None, now, &repo, &path, Some(&root), &claude),
        Some((handed.canonicalize().unwrap(), "own_handover"))
    );
    assert_eq!(
        claims_leg_in("s-rival", None, now, &repo, &path, Some(&root), &claude),
        None
    );
    let later = now + super::HANDOVER_ADMIT_MS;
    assert_eq!(
        claims_leg_in("s-job", None, later, &repo, &path, Some(&root), &claude),
        None
    );
    assert_eq!(
        claims_leg_in(
            "s-new",
            Some("t-worker"),
            later,
            &repo,
            &path,
            Some(&root),
            &claude
        ),
        None
    );
}

#[test]
fn a_stale_registry_claim_falls_through_to_the_claims_leg() {
    let tmp = tempfile::tempdir().unwrap();
    let first = tmp.path().join("worktrees/repo/x-first");
    let second = tmp.path().join("worktrees/repo/x-second");
    for dir in [&first, &second] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let enter = call(tmp.path(), &second.to_string_lossy());
    // The row still names the first node, whose tree exists: the claims
    // leg answers for the entered tree.
    let stale = Some((first.clone(), "own_worktree"));
    let own = resolve_own(&enter, stale.clone(), || {
        Some((second.clone(), "own_claim"))
    });
    assert_eq!(own, Some((second.clone(), "own_claim")));
    // No claim names the entered tree: the stale claim stays for the deny.
    assert_eq!(resolve_own(&enter, stale.clone(), || None), stale);
    // A claim that allows never consults the claims store.
    let back = call(tmp.path(), &first.to_string_lossy());
    let kept = resolve_own(&back, stale.clone(), || panic!("claims leg ran"));
    assert_eq!(kept, stale);
}
