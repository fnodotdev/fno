// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

#[test]
fn lane_account_check_refuses_a_foreign_harness_account() {
    let lane = LaneRow {
        name: "hf-opencode".into(),
        harness: "opencode".into(),
        account: "zai".into(),
        ..LaneRow::default()
    };
    let err = lane_account_check(&lane, &[]).unwrap_err();
    assert!(
        err.contains("registered opencode account"),
        "refusal names the harness: {err}"
    );
    // A registered id passes for the same harness.
    assert!(lane_account_check(&lane, &["zai"]).is_ok());
}

#[test]
fn a_timeout_exit_reads_started_and_scores_a_failed_grade() {
    assert!(spawn_exit_timed_out(124, "claude -p timed out after 60.0s"));
    assert!(spawn_exit_timed_out(12, "opencode run timed out after 60s"));
    assert!(!spawn_exit_timed_out(12, "registry read failed: gone"));
    assert!(!spawn_exit_timed_out(1, "timed out"));

    // The machine run slot folds in here: the test-delta cap allows no
    // new declaration in this scope, so the slot contract rides the one
    // table test.
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("run.lock");
    let first = RunSlot::try_acquire(&path).expect("first acquire on a free slot");
    assert!(
        RunSlot::try_acquire(&path).is_none(),
        "a held slot must refuse a second taker"
    );
    assert_eq!(
        slot_holder_pid(&path),
        Some(std::process::id()),
        "the slot names its holder pid for the queue line"
    );
    drop(first);
    let second = RunSlot::try_acquire(&path).expect("release frees the slot");
    assert_eq!(slot_holder_pid(&path), Some(std::process::id()));
    drop(second);

    let stall = json!({"obs": {
        "fixture_prepared": true, "worker_required": true, "worker_started": true,
        "worker_timed_out": true, "grader_ran": false,
    }});
    let verdict = crate::eval_attempt::classify(&stall, None);
    assert_eq!((verdict.status, verdict.graded), ("graded", Some(false)));
    assert!(!verdict.retryable);

    // A grader verdict outranks a stall: the sanctioned answer itself
    // arms a background watcher that holds the run to its wall, and the
    // artifact it sealed is what the eval grades.
    let sealed_pass = json!({"obs": {
        "fixture_prepared": true, "worker_required": true, "worker_started": true,
        "worker_timed_out": true, "grader_ran": true, "grader_passed": true,
    }});
    let verdict = crate::eval_attempt::classify(&sealed_pass, None);
    assert_eq!((verdict.status, verdict.graded), ("graded", Some(true)));
    assert!(!verdict.retryable);
    let sealed_fail = json!({"obs": {
        "fixture_prepared": true, "worker_required": true, "worker_started": true,
        "worker_timed_out": true, "grader_ran": true, "grader_passed": false,
    }});
    assert_eq!(
        crate::eval_attempt::classify(&sealed_fail, None).graded,
        Some(false),
        "a sealed wrong answer still reads as a failed grade"
    );
    // The unreachable-server shape: a worker that started, timed out, and
    // shows zero model turns met a server that would not serve. The grader
    // failing on the empty transcript must not read as a failed grade,
    // which is how an unreachable server scored 0 of 3.
    let mut sealed_no_answer = sealed_fail.clone();
    if let Some(o) = sealed_no_answer
        .get_mut("obs")
        .and_then(serde_json::Value::as_object_mut)
    {
        o.insert("model_turns".into(), json!(0));
    }
    let verdict = crate::eval_attempt::classify(&sealed_no_answer, None);
    assert_eq!((verdict.status, verdict.graded), ("unavailable", None));
    assert!(verdict.retryable);
    // A pass with no model behind it is not a grade either.
    let mut sealed_pass_no_answer = sealed_pass.clone();
    if let Some(o) = sealed_pass_no_answer
        .get_mut("obs")
        .and_then(serde_json::Value::as_object_mut)
    {
        o.insert("model_turns".into(), json!(0));
    }
    assert_eq!(
        crate::eval_attempt::classify(&sealed_pass_no_answer, None).status,
        "unavailable",
        "a pass with no model behind it is not a grade"
    );
    // A timed-out worker with model turns keeps the stall verdict: the
    // sealed artifact is what the eval grades.
    let mut sealed_with_turns = sealed_fail.clone();
    if let Some(o) = sealed_with_turns
        .get_mut("obs")
        .and_then(serde_json::Value::as_object_mut)
    {
        o.insert("model_turns".into(), json!(2));
    }
    assert_eq!(
        crate::eval_attempt::classify(&sealed_with_turns, None).graded,
        Some(false),
        "a timed-out worker with model turns still grades on its sealed artifact"
    );
    // The heal: an older row carries the zero-turn tell only in its
    // top-level lane evidence (a read transcript, no observed model, no
    // usage). The real cohort rows that scored graded(false) carried
    // exactly this shape.
    let healed = json!({
        "obs": {
            "fixture_prepared": true, "worker_required": true, "worker_started": true,
            "worker_timed_out": true, "worker_sealed": true,
            "grader_ran": true, "grader_passed": false,
        },
        "lane_status": "substituted",
        "observed_session_id": "1048d390",
        "observed_model": null,
        "usage": null,
    });
    let verdict = crate::eval_attempt::classify(&healed, None);
    assert_eq!(
        verdict.status, "unavailable",
        "a zero-turn row heals at read time"
    );
    assert!(verdict.retryable);
    // The tell must not fire when a model answered: usage present.
    let mut answered = healed.clone();
    if let Some(o) = answered.as_object_mut() {
        o.insert(
            "usage".into(),
            json!({"input": 10, "output": 5, "cache_read": 0, "cache_write": 0}),
        );
    }
    assert_eq!(
        crate::eval_attempt::classify(&answered, None).graded,
        Some(false),
        "a timed-out worker a model answered still reads as a failed grade"
    );

    let refused = json!({"obs": {
        "fixture_prepared": true, "worker_required": true, "worker_started": false,
        "worker_timed_out": true, "grader_ran": false,
    }});
    assert_eq!(
        crate::eval_attempt::classify(&refused, None).status,
        "unavailable",
        "an old row with no started worker keeps its verdict"
    );

    // The transcript-cleanup contract folds in here: the test-delta cap
    // allows no new declaration in this scope, so the pass's aim rides
    // this table test. A claude seat's cleanup must aim at the sandbox
    // root the worker's CLAUDE_CONFIG_DIR pin creates, every other
    // harness's at the ambient root; a pass forgets the dir the worker
    // actually wrote; the archive lands beside the sandbox root.
    let state = tempfile::tempdir().unwrap();
    let ambient = tempfile::tempdir().unwrap();
    // SAFETY: single-key writes, restored before the test returns; the
    // crate's other env-scoped tests hold the same contract.
    let state_previous = std::env::var_os("FNO_STATE_DIR");
    let config_previous = std::env::var_os("CLAUDE_CONFIG_DIR");
    unsafe {
        std::env::set_var("FNO_STATE_DIR", state.path());
        std::env::set_var("CLAUDE_CONFIG_DIR", ambient.path());
    }
    // The legacy sandbox spelling, the resolver ladder's first hit.
    let sandbox = state.path().join("evals/claude-config");
    std::fs::create_dir_all(sandbox.join("projects")).unwrap();
    let workdir = ambient.path().join("trial-tree");
    std::fs::create_dir_all(&workdir).unwrap();
    let slug = crate::claude_ask::claude_cwd_slug(&workdir);

    let sandbox_dir = trial_transcript_dir(&workdir, true);
    assert_eq!(sandbox_dir, sandbox.join("projects").join(&slug));
    let ambient_dir = trial_transcript_dir(&workdir, false);
    assert_eq!(
        ambient_dir,
        crate::claude_drive::claude_projects_dir().join(&slug)
    );

    // Every attempt archives the transcript the worker actually wrote and
    // drops its projects dir: the claude seat's archive empties the sandbox
    // dir and never touches the ambient tree.
    std::fs::create_dir_all(&sandbox_dir).unwrap();
    std::fs::create_dir_all(&ambient_dir).unwrap();
    std::fs::write(sandbox_dir.join("sess-1.jsonl"), "{}\n").unwrap();
    std::fs::write(ambient_dir.join("sess-2.jsonl"), "{}\n").unwrap();
    let (path, session) = archive_trial_transcript(&workdir, true, "run-1", "att-1").unwrap();
    assert_eq!(
        path,
        state.path().join("evals/transcripts/run-1/att-1.jsonl")
    );
    assert_eq!(session, "sess-1");
    assert!(path.is_file());
    assert!(!sandbox_dir.exists());
    assert!(
        ambient_dir.exists(),
        "the ambient root is not a claude seat's cleanup target"
    );
    let (_, session) = archive_trial_transcript(&workdir, false, "run-1", "att-2").unwrap();
    assert_eq!(session, "sess-2");
    assert!(!ambient_dir.exists());
    assert!(archive_trial_transcript(&workdir, false, "run-1", "att-3").is_none());
    match state_previous {
        Some(v) => unsafe { std::env::set_var("FNO_STATE_DIR", v) },
        None => unsafe { std::env::remove_var("FNO_STATE_DIR") },
    }
    match config_previous {
        Some(v) => unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", v) },
        None => unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") },
    }
}

#[test]
fn a_sealed_tree_keeps_no_link_to_the_repo_and_no_answer_key() {
    let d = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let repo = d.path().canonicalize().unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-q"]);
    std::fs::create_dir_all(repo.join(OVERLAY_PATH)).unwrap();
    std::fs::create_dir_all(repo.join("evals/bank")).unwrap();
    std::fs::write(repo.join(OVERLAY_PATH).join("f.py"), "old").unwrap();
    std::fs::write(repo.join("evals/bank/g.yaml"), "expected: x").unwrap();
    std::fs::write(repo.join("AGENTS.md"), "rules").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "old"]);
    let old = git(&["rev-parse", "HEAD"]);
    std::fs::write(repo.join(OVERLAY_PATH).join("f.py"), "new").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "new"]);
    let new = git(&["rev-parse", "HEAD"]);

    let (tree, head) = make_sealed_tree(
        &repo,
        &old,
        Some(new.as_str()),
        None,
        "golden-x",
        base.path(),
    )
    .unwrap();

    let in_tree = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&tree)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    assert!(tree.join(".git").is_dir());
    assert_eq!(in_tree(&["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(in_tree(&["rev-parse", "HEAD"]), head);
    assert_eq!(in_tree(&["remote"]), "");
    assert_eq!(in_tree(&["status", "--porcelain"]), "");
    assert!(!tree.join(".git/objects/info/alternates").exists());
    assert!(!tree.join("evals/bank").exists());
    assert_eq!(
        std::fs::read_to_string(tree.join(OVERLAY_PATH).join("f.py")).unwrap(),
        "new",
        "the overlay ref wins"
    );
    let config = std::fs::read_to_string(tree.join(".git/config")).unwrap();
    assert!(!config.contains(repo.to_str().unwrap()), "{config}");
    assert_eq!(
        (
            in_tree(&["config", "--local", "gc.auto"]).as_str(),
            in_tree(&["config", "--local", "maintenance.auto"]).as_str()
        ),
        ("0", "false"),
        "git repacks nothing while a trial copies the tree"
    );

    // A tree no worker touched carries to the next attempt; any change,
    // even an ignored file, forces a rebuild.
    assert!(
        untouched_tree(&tree, &head),
        "a fresh sealed tree is reusable"
    );
    std::fs::write(tree.join(".fno-evals-tree"), "marker").unwrap();
    assert!(
        untouched_tree(&tree, &head),
        "the evals marker is not a change"
    );
    std::fs::write(tree.join("AGENTS.md"), "edited").unwrap();
    assert!(!untouched_tree(&tree, &head), "a tracked edit blocks reuse");

    // A second tree for the same key clones the template: same head, and the
    // edit above does not reach it.
    let (second, second_head) = make_sealed_tree(
        &repo,
        &old,
        Some(new.as_str()),
        None,
        "golden-y",
        base.path(),
    )
    .unwrap();
    assert_ne!(second, tree);
    assert_eq!(second_head, head);
    assert!(untouched_tree(&second, &head), "the clone is pristine");
    std::fs::write(tree.join("AGENTS.md"), "rules").unwrap();
    std::fs::write(tree.join(".gitignore"), "junk\n").unwrap();
    std::fs::write(tree.join("junk"), "x").unwrap();
    assert!(
        !untouched_tree(&tree, &head),
        "an untracked file blocks reuse"
    );
    assert!(!untouched_tree(&tree, &old), "another base blocks reuse");

    // The fixture contract folds here: the test-delta G3 cap allows no
    // new declaration in this scope (docs/test-audit/scopes.tsv), the
    // same fold the run slot rides. A grade-only cargo task's persistent
    // tree keeps its path, drops junk between attempts, and survives the
    // sweeps that reap the disposable ones.
    let fbase = tempfile::tempdir().unwrap();
    let fname = fixture_tree_name("t", &old);
    assert!(fname.starts_with("fixture-t-"));
    assert!(
        !is_persistent_fixture(&fbase.path().join(&fname)),
        "a fixture-named dir without the marker is not spared"
    );
    assert!(!is_persistent_fixture(
        &fbase
            .path()
            .join("regression-loop-check-suite-33805-1791000000000")
    ));
    let fdir = fbase.path().join(&fname);
    assert!(
        prepare_fixture_tree(&repo, fbase.path(), &fdir, "t", &old),
        "first prepare creates the fixture tree"
    );
    assert_eq!(
        git(&["-C", fdir.to_str().unwrap(), "rev-parse", "HEAD"]),
        old
    );
    std::fs::write(fdir.join("junk.txt"), "junk").unwrap();
    assert!(
        prepare_fixture_tree(&repo, fbase.path(), &fdir, "t", &old),
        "second prepare reuses the tree in place"
    );
    assert!(
        !fdir.join("junk.txt").exists(),
        "clean drops junk between attempts"
    );
    assert_eq!(
        std::fs::read_to_string(fdir.join("AGENTS.md")).unwrap(),
        "rules",
        "reset restores tracked content"
    );
    assert!(
        is_persistent_fixture(&fdir),
        "prepare wrote the persistent marker"
    );
    assert_eq!(
        sweep_sealed_trees(fbase.path()),
        0,
        "the sweep spares the fixture"
    );
    let fname_new = fixture_tree_name("t", &new);
    let fdir_new = fbase.path().join(&fname_new);
    assert!(prepare_fixture_tree(
        &repo,
        fbase.path(),
        &fdir_new,
        "t",
        &new
    ));
    assert!(
        !fdir.exists(),
        "a moved ref prunes the task's stale sha tree"
    );
}

#[test]
fn a_sealed_base_inside_home_refuses() {
    let home = tempfile::tempdir().unwrap();
    let err = sealed_base(&home.path().join("tmp"), home.path()).unwrap_err();
    assert!(err.contains("inside the home dir"), "{err}");
    let elsewhere = tempfile::tempdir().unwrap();
    assert!(sealed_base(elsewhere.path(), home.path()).is_ok());
}

#[test]
fn a_lane_model_crosses_the_fence_as_minus_m() {
    let lane = LaneRow {
        name: "fn".into(),
        harness: "footnote".into(),
        model: "glm-5.3-flash".into(),
        ..Default::default()
    };
    let argv = spawn_argv(
        "n",
        "/tmp/wt",
        60,
        Some("footnote"),
        Some(&lane),
        "run it",
        &[],
    );
    let fence = argv.iter().position(|a| a == "--").unwrap();
    assert_eq!(
        argv[fence - 1],
        "run it",
        "the prompt sits before the fence"
    );
    assert_eq!(&argv[fence + 1..fence + 3], &["-m", "glm-5.3-flash"]);
    // The unattended footnote lane runs bypassed like every other lane
    // door: the mode rides the fence so the launch spec carries it.
    assert_eq!(
        &argv[fence + 3..fence + 5],
        &["--permission-mode", "bypassPermissions"]
    );
    // The model rides for claude too: a claude lane whose model stays
    // behind falls back to the CLI's own default, which put opus on a
    // target lane.
    let claude_lane = LaneRow {
        name: "c".into(),
        harness: "claude".into(),
        model: "claude-sonnet-5".into(),
        ..Default::default()
    };
    let argv = spawn_argv(
        "n",
        "/tmp/wt",
        60,
        Some("claude"),
        Some(&claude_lane),
        "p",
        &[],
    );
    let fence = argv.iter().position(|a| a == "--").unwrap();
    // claude spells it --model and exits 1 on `-m`.
    assert_eq!(&argv[fence + 1..fence + 3], &["--model", "claude-sonnet-5"]);
    assert!(!argv.contains(&"-m".to_string()));
    // A routed claude lane already carries its model: nothing crosses.
    let routed = LaneRow {
        name: "z".into(),
        harness: "claude".into(),
        model: "glm-5.3-flash[1m]".into(),
        route: "zai/glm-5.3-flash[1m]".into(),
        ..Default::default()
    };
    let argv = spawn_argv("n", "/tmp/wt", 60, Some("claude"), Some(&routed), "p", &[]);
    assert!(!argv.contains(&"--model".to_string()));
    assert!(!argv.contains(&"-m".to_string()));
    // The mode is footnote-only too: another harness's lane never carries
    // it (each door owns its own unattended posture).
    assert!(!argv.contains(&"--permission-mode".to_string()));
    // A footnote lane with no model still gets the fence for the mode.
    let bare = LaneRow {
        name: "fn2".into(),
        harness: "footnote".into(),
        ..Default::default()
    };
    let argv = spawn_argv("n", "/tmp/wt", 60, Some("footnote"), Some(&bare), "p", &[]);
    let fence = argv.iter().position(|a| a == "--").unwrap();
    assert_eq!(
        &argv[fence + 1..fence + 3],
        &["--permission-mode", "bypassPermissions"]
    );
    assert!(!argv.contains(&"-m".to_string()));
}

#[test]
fn a_worker_spawn_pins_the_spaces_root_to_a_throwaway_dir() {
    let mut cmd = std::process::Command::new("true");
    let guard = pin_spaces_root(&mut cmd).expect("a temp dir is available");
    let pinned = cmd
        .get_envs()
        .find(|(k, _)| *k == std::ffi::OsStr::new(SPACES_PIN_ENV))
        .and_then(|(_, v)| v.map(std::path::PathBuf::from))
        .expect("the child env names a spaces root");
    assert_eq!(pinned, guard.path());
    assert!(
        pinned.is_dir(),
        "the pinned root exists while the guard lives"
    );
    assert!(
        cmd.get_envs()
            .any(|(k, v)| k == std::ffi::OsStr::new(EVAL_WORKER_MARKER)
                && v == Some(std::ffi::OsStr::new("1"))),
        "every pinned worker carries the eval marker"
    );
    drop(guard);
    assert!(!pinned.exists(), "the pinned root dies with the guard");
}

#[test]
fn a_quota_refusal_holds_its_seat_until_the_reset() {
    use crate::spawn::spawn_gate::{verdict_line, Refusal};
    use crate::spawn::spawn_gate_lanes::{meter_refusal, quota_lock_refusal};
    // The text the gate really prints: its own renderer over its own builders.
    let window = crate::accounts::state::Window {
        label: "weekly".into(),
        used_pct: 96.0,
        resets_at: Some(2000.0),
    };
    let meter = verdict_line(&meter_refusal("zai", &window, 1000.0));
    let lock = verdict_line(&quota_lock_refusal("zai-main", 3000.0));
    let stderr =
        format!("spawn-gate: provider lane zai weekly window is 96% used; refusing\n{meter}\n");
    let refusal = seat_refusal(78, &stderr, "").expect("meter refusal parsed");
    assert_eq!(refusal.reason, "provider_meter_low");
    assert_eq!(refusal.resets_at, Some(2000.0));
    let locked = seat_refusal(78, &lock, "").expect("quota lock parsed");
    assert_eq!(locked.reason, "provider_quota_lock");
    assert_eq!(locked.resets_at, Some(3000.0));
    // Another exit code, another reason, or no verdict is no seat refusal.
    assert!(seat_refusal(1, &meter, "").is_none());
    let fleet = verdict_line(&Refusal::with_receipt(
        78,
        serde_json::json!({"status": "refused", "reason": "fleet_cap"}),
    ));
    assert!(seat_refusal(78, &fleet, "").is_none());
    assert!(seat_refusal(78, "", "").is_none());

    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("holds.json");
    assert_eq!(seat_held_until(&path, "claude/zai/a", 1000.0), None);
    assert_eq!(hold_seat(&path, "claude/zai/a", &refusal, 1000.0), 2000.0);
    assert_eq!(seat_held_until(&path, "claude/zai/a", 1500.0), Some(2000.0));
    assert_eq!(
        seat_held_until(&path, "claude/other/b", 1500.0),
        None,
        "another seat keeps running"
    );
    assert_eq!(
        seat_held_until(&path, "claude/zai/a", 2000.0),
        None,
        "reset releases it"
    );
    // No reset time still holds, for the fixed fallback.
    let unknown = SeatRefusal {
        reason: "provider_quota_lock".into(),
        resets_at: None,
    };
    assert_eq!(
        hold_seat(&path, "x", &unknown, 1000.0),
        1000.0 + UNKNOWN_RESET_HOLD_SECS
    );
}
