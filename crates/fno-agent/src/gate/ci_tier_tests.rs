use super::*;

fn pr(number: u64, priority: u8) -> Rank {
    (true, false, priority, number)
}

fn head(f: &[u64], c: &[u64], failed: bool, passed: usize, total: usize) -> Head {
    let (in_flight, cancelled) = (f.to_vec(), c.to_vec());
    Head {
        cancellable_in_flight: in_flight.clone(),
        in_flight,
        cancelled,
        failed,
        passed,
        total,
        ..Head::default()
    }
}

#[test]
fn a_head_folds_to_its_latest_run_per_workflow_and_skips_the_queue_gate() {
    let run = |id: u64, wf: &str, status: &str, conclusion: &str| json!({"id": id, "name": wf, "status": status, "conclusion": conclusion});
    let runs = vec![
        run(10, "a", "completed", "cancelled"),
        run(11, "a", "in_progress", ""),
        run(12, "b", "completed", "success"),
        run(13, "c", "completed", "cancelled"),
        json!({"id": 14, "name": "merge-queue-gate", "status": "queued"}),
        // A dynamic run fires on no workflow file and GitHub refuses its
        // retry, so neither its cancel nor its rerun may reach the plan.
        json!({"id": 15, "name": "PR #4471", "path": "dynamic/github-code-scanning/codeql",
                "event": "dynamic", "status": "completed", "conclusion": "cancelled"}),
        json!({"id": 16, "name": "PR #4470", "path": "dynamic/github-code-scanning/codeql",
                "event": "dynamic", "status": "in_progress"}),
    ];
    assert_eq!(
        head_of(&runs, "merge-queue-gate.yml"),
        head(&[11], &[13], false, 1, 3)
    );
    // A held head: the aggregate fails on the pr-hold label alone, so the
    // head is not failed and its cancelled code run stays rerunnable. A
    // real code failure beside it still fails the head.
    let held = vec![
        run(30, "ci-required", "completed", "failure"),
        run(31, "rust-ci", "completed", "cancelled"),
    ];
    let held_head = Head {
        aggregate_red: Some(30),
        ..head(&[], &[31], false, 0, 2)
    };
    assert_eq!(head_of(&held, "merge-queue-gate.yml"), held_head);
    let mut red = held.clone();
    red.push(run(32, "cli-ci", "completed", "failure"));
    assert!(head_of(&red, "merge-queue-gate.yml").failed);
    // A custom gate name from config keeps its runs out of the fold too.
    assert_eq!(
        head_of(&[run(20, "my-gate", "completed", "success")], "my-gate.yml"),
        head(&[], &[], false, 0, 0)
    );
}

#[test]
fn ci_required_does_not_block_cancelled_code_reruns_or_enter_cancellations() {
    let run = |id: u64, name: &str, status: &str, conclusion: &str| json!({"id": id, "name": name, "status": status, "conclusion": conclusion});
    let aggregate_only = head_of(
        &[run(10, "ci-required", "in_progress", "")],
        "merge-queue-gate.yml",
    );
    let code_running = head_of(
        &[run(20, "rust-ci", "in_progress", "")],
        "merge-queue-gate.yml",
    );
    let tier = plan(
        &[(pr(1, 0), aggregate_only), (pr(2, 1), code_running)],
        1,
        &HashSet::new(),
        &HashSet::new(),
    );
    assert_eq!(tier.active, vec![2]);
    assert!(tier.rerun.is_empty());

    let aggregate_with_cancelled = head_of(
        &[
            run(30, "ci-required", "in_progress", ""),
            run(31, "rust-ci", "completed", "cancelled"),
        ],
        "merge-queue-gate.yml",
    );
    let rerun = plan(
        &[(pr(3, 0), aggregate_with_cancelled)],
        1,
        &HashSet::new(),
        &HashSet::new(),
    );
    assert_eq!(rerun.active, vec![3]);
    assert_eq!(rerun.rerun, vec![(3, vec![31])]);

    let aggregate_with_failed_and_cancelled = head_of(
        &[
            run(50, "ci-required", "in_progress", ""),
            run(51, "rust-ci", "completed", "failure"),
            run(52, "cli-ci", "completed", "cancelled"),
        ],
        "merge-queue-gate.yml",
    );
    let failed = plan(
        &[(pr(5, 0), aggregate_with_failed_and_cancelled)],
        1,
        &HashSet::new(),
        &HashSet::new(),
    );
    assert!(failed.active.is_empty());
    assert!(failed.rerun.is_empty());

    let code_with_cancelled = head_of(
        &[
            run(40, "ci-required", "in_progress", ""),
            run(41, "rust-ci", "in_progress", ""),
            run(42, "cli-ci", "completed", "cancelled"),
        ],
        "merge-queue-gate.yml",
    );
    let busy = plan(
        &[(pr(4, 0), code_with_cancelled.clone())],
        1,
        &HashSet::new(),
        &HashSet::new(),
    );
    assert!(busy.rerun.is_empty());
    let full = plan(
        &[(pr(4, 0), code_with_cancelled)],
        0,
        &HashSet::new(),
        &HashSet::new(),
    );
    assert_eq!(full.cancel, vec![(4, vec![41])]);
}

#[test]
fn wait_cancelled_run_returns_only_after_its_cause_is_clear() {
    let cause = vec!["check-pr-node-closure".to_string()];
    assert!(wait_cause_is_clear(
        &cause,
        &[json!({"name": "check-pr-node-closure", "bucket": "pass"})]
    ));
    assert!(!wait_cause_is_clear(
        &cause,
        &[json!({"name": "check-pr-node-closure", "bucket": "fail"})]
    ));
    assert!(!wait_cause_is_clear(&cause, &[]));
    assert!(!wait_cause_is_clear(&[], &[]));
    assert!(!wait_cause_is_clear(
        &cause,
        &[json!({"name": "check-pr-node-closure", "bucket": "pending"})]
    ));
    assert!(wait_cause_is_clear(
        &[
            "check-pr-node-closure".into(),
            crate::pr_status::AGGREGATE_JOB.into()
        ],
        &[
            json!({"name": "check-pr-node-closure", "bucket": "pass"}),
            json!({"name": crate::pr_status::AGGREGATE_JOB, "bucket": "pending"})
        ]
    ));
}

#[test]
fn the_tier_fills_by_rank_cancels_the_rest_spares_near_green_and_reruns_on_entry() {
    let ranked = vec![
        (pr(1, 0), head(&[], &[], false, 4, 4)),
        (pr(2, 0), head(&[20], &[], false, 0, 3)),
        (pr(3, 1), head(&[], &[70], false, 1, 2)),
        (pr(4, 1), head(&[], &[80], true, 0, 2)),
        (pr(5, 2), head(&[50], &[], false, 4, 5)),
        (pr(6, 2), head(&[60], &[], false, 1, 5)),
        (pr(7, 3), head(&[], &[90], false, 0, 1)),
    ];
    let result = plan(&ranked, 2, &HashSet::new(), &HashSet::new());
    let holders = HashSet::from([6]);
    let retained = plan(&ranked, 2, &HashSet::new(), &holders);
    assert_eq!(retained.active, vec![6, 2]);
    let mut repair = ranked.clone();
    if let Some((rank, _)) = repair.get_mut(1) {
        rank.0 = false;
    }
    assert_eq!(plan(&repair, 1, &HashSet::new(), &holders).active, vec![2]);
    // Green 1 and idle red 4 hold no slot.
    assert_eq!(result.active, vec![2, 3]);
    assert_eq!(result.rerun, vec![(3, vec![70])]);
    // 5 has 80 percent passed; 7 waits with nothing to cancel.
    assert_eq!(result.cancel, vec![(6, vec![60])]);
    // The rerun ledger: a cancel no hold row names reruns wherever it
    // was made; a hold-named run stays owned by its hold.
    let named: HashSet<u64> = [70u64].into();
    assert!(rerunnable(80, &named));
    assert!(!rerunnable(70, &named));
    assert!(rerunnable(70, &HashSet::new()));
    // The wait-row precedence: both rows name run 70, and the tier only
    // cancels live runs, so its own cancel took the run away and the
    // wait's row is the later, no-op claim. A run only the wait row
    // names stays off the ledger. A look row owns its rerun
    // unconditionally: even with the keeper's cancel beside it, the
    // look arm restores its own on release.
    let ours: HashSet<u64> = [70u64].into();
    let wait_named: HashSet<u64> = [70u64].into();
    let full_named: HashSet<u64> = [70u64, 90u64].into();
    assert!(stays_on_ledger(70, &full_named, &wait_named, &ours));
    assert!(!stays_on_ledger(90, &full_named, &wait_named, &ours));
    assert!(stays_on_ledger(80, &full_named, &wait_named, &ours));
    let look_only: HashSet<u64> = [90u64].into();
    assert!(!stays_on_ledger(90, &look_only, &HashSet::new(), &ours));
    let look_names_ours: HashSet<u64> = [70u64].into();
    assert!(!stays_on_ledger(
        70,
        &look_names_ours,
        &HashSet::new(),
        &ours
    ));
    // Each rerun post names who cancelled the run: the journal's own
    // cancel reads tier, any other reads unattributed.
    let posts = vec![json!({"pr": 3, "runs": [
        json!({"run": 70, "ok": true}),
        json!({"run": 80, "ok": true}),
    ]})];
    let stamped = attribute_reruns(posts, &ours);
    let post = stamped.first().expect("one post");
    let marks: Vec<&str> = post
        .pointer("/runs")
        .and_then(Value::as_array)
        .expect("runs array")
        .iter()
        .filter_map(|run| run.pointer("/cancelled_by").and_then(Value::as_str))
        .collect();
    assert_eq!(marks, ["tier", "unattributed"]);
}

#[test]
fn a_push_waits_only_below_a_full_fresh_tier() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-10-27T12:00:00Z")
        .unwrap()
        .timestamp_millis();
    let row = |age_min: i64, slots: u64, active: &[u64]| {
        let ts = chrono::DateTime::from_timestamp_millis(now - age_min * 60_000).unwrap();
        let ranked: Vec<Value> = (1..=4)
            .map(|n| json!({"pr": n, "branch": format!("b{n}")}))
            .collect();
        json!({"ts": ts.to_rfc3339(), "data": {"slots": slots, "active": active, "ranked": ranked}})
    };
    let full = row(5, 2, &[1, 3]);
    let (pr, sentence) = hold_reason(&full, "b4", now).unwrap();
    assert_eq!(pr, 4);
    // The held session must see the promote escape; the wake text is the
    // only other message it is guaranteed to read.
    assert!(sentence.contains("fno do ci tier promote 4"), "{sentence}");
    // 2 outranks member 3; 3 is a member; b9 has no open PR.
    for branch in ["b2", "b3", "b9"] {
        assert_eq!(hold_reason(&full, branch, now), None, "{branch}");
    }
    assert_eq!(hold_reason(&row(5, 3, &[1, 3]), "b4", now), None);
    assert_eq!(hold_reason(&row(20, 2, &[1, 3]), "b4", now), None);
    let held = json!({"ts": "2026-10-27T12:00:00Z", "data": {"branch": "b4", "session_id": "s", "pr": 4, "head": "old"}});
    assert!(session_waits_for_wake(&[held.clone()], &[], "s", 4, "old"));
    assert!(!session_waits_for_wake(&[held], &[], "s", 4, "new"));
}

#[test]
fn a_recancelled_rerun_holds_because_a_fleet_keeper_is_live() {
    // A rerun already went out and something took it away inside the
    // window: rerunning again repeats the specimen loop, so the remedy
    // reads hold and the ids stay on the fact for the keeper to rerun.
    let fact = stranded_fact_pure(false, false, &[70, 71], &[], &[70]);
    assert_eq!(fact["remedy"], "hold");
    assert_eq!(fact["live"], json!(true));
    assert_eq!(fact.pointer("/enabled"), Some(&json!(false)));
    assert_eq!(fact["cancelled_runs"], json!([70, 71]));
    let note = fact["note"].as_str().unwrap();
    assert!(note.contains("rerun"), "{note}");
    assert!(note.contains("again"), "{note}");
    assert!(note.contains("fleet"), "{note}");
    // Only a recancelled orphaned run flips the remedy. A look-named
    // recancel is the look arm's own economy, not a keeper's, so the
    // orphaned remainder keeps the rerun remedy.
    let fact = stranded_fact_pure(false, false, &[70, 71], &[70], &[70]);
    assert_eq!(fact["remedy"], "rerun");
    assert_eq!(fact["cancelled_runs"], json!([71]));
    let note = fact["note"].as_str().unwrap();
    assert!(note.contains("gh run rerun"), "{note}");
}

/// The log and rows of ci-required run 51176871955, attempt 1: an apt
/// timeout failed the podman job, and its rerun passed later.
#[test]
fn a_stale_aggregate_reruns_once_after_its_named_cause_clears() {
    let run = |id: u64, wf: &str, conclusion: &str| json!({"id": id, "name": wf, "status": "completed", "conclusion": conclusion});
    let stale = |runs: &[Value]| head_of(runs, "merge-queue-gate.yml").stale_aggregate();
    let aggregate = run(30, "ci-required", "failure");
    let passed = run(31, "sandbox-e2e", "success");
    assert_eq!(stale(&[aggregate.clone(), passed.clone()]), Some(30));
    // Any other run that is red, cancelled or in flight withholds the rerun.
    let busy = json!({"id": 32, "name": "rust-ci", "status": "in_progress"});
    for other in [
        run(32, "rust-ci", "failure"),
        run(32, "rust-ci", "cancelled"),
        busy,
    ] {
        assert_eq!(stale(&[aggregate.clone(), passed.clone(), other]), None);
    }
    assert_eq!(stale(&[run(30, "ci-required", "success"), passed]), None);

    let log = "2026-12-22T21:40:20.1Z ci-required: waiting on 4 row(s) at a551\n\
               2026-12-22T22:01:51.5Z ci-required: FAILED at a551\n\
               2026-12-22T22:01:51.5Z   sandbox journey (podman): failure\n\
               2026-12-22T22:01:51.5Z ##[error]Process completed with exit code 1.\n";
    let row = |name: &str, bucket: &str| json!({"name": name, "bucket": bucket});
    let red = row("ci-required", "fail");
    let cleared = |log: &str, rows: &[Value]| cleared_causes(log, rows);
    let podman = "sandbox journey (podman)";
    assert_eq!(
        cleared(log, &[red.clone(), row(podman, "pass")]),
        Some(vec![podman.to_string()])
    );
    // The cause still red, still running, taken away, or gone from the head.
    for bucket in ["fail", "pending", "cancel"] {
        assert_eq!(cleared(log, &[red.clone(), row(podman, bucket)]), None);
    }
    assert_eq!(cleared(log, &[red.clone(), row("clippy", "pass")]), None);
    // A real failure beside the cleared cause.
    let real = [red.clone(), row(podman, "pass"), row("clippy", "fail")];
    assert_eq!(cleared(log, &real), None);
    // A hold label and a refused read name no job, so no rerun clears them.
    let hold = "t ci-required: FAILED at a551\n\
                t   pr-hold: a live pr-hold decision holds this pull request; release: fno x\n";
    for no_job in [hold, "t ci-required: GitHub refused a read\n", ""] {
        assert_eq!(cleared(no_job, &[red.clone(), row(podman, "pass")]), None);
    }

    // One accepted rerun is the only one: the pass row is the record.
    let pass =
        |ok: bool| json!({"data": {"aggregate": [{"pr": 1598, "runs": [{"run": 30, "ok": ok}]}]}});
    assert!(landed(&[pass(true)], "/data/aggregate").contains(&30));
    assert!(!landed(&[pass(false)], "/data/aggregate").contains(&30));

    // The parser reads what the script prints.
    let script = include_str!("../../../../scripts/ci/ci-required.sh");
    assert!(script.contains(r#"echo "ci-required: FAILED at $SHA""#));
    assert!(script.contains(r#""fail", ($failed[] | "  \(.name): \(.conclusion)")"#));
}

#[test]
fn a_slot_pause_names_only_runs_a_live_tier_cancelled() {
    let now = 1_797_000_000_000;
    let pass = |age_min: i64| {
        let ts = chrono::DateTime::from_timestamp_millis(now - age_min * 60_000).unwrap();
        json!({"ts": ts.to_rfc3339(), "data": {"cancelled": [
            {"pr": 1598, "runs": [{"run": 31, "ok": true}, {"run": 32, "ok": false}]}]}})
    };
    let paused = head(&[], &[31, 32], false, 1, 4);
    let sha = "a551e5f35114cbaf";
    let note = pause_note(1598, sha, &paused, &[pass(5)], now).unwrap();
    assert!(note.starts_with("Slot pause:"), "{note}");
    assert!(note.contains("cancelled 1 CI run at a551e5f3"), "{note}");
    assert!(note.contains("fno do ci tier promote 1598"), "{note}");
    // A dead keeper reruns nothing, a hand cancel is no pause, and a real
    // failure keeps the tier from rerunning the head.
    assert_eq!(pause_note(1598, sha, &paused, &[pass(20)], now), None);
    let by_hand = head(&[], &[40], false, 1, 4);
    assert_eq!(pause_note(1598, sha, &by_hand, &[pass(5)], now), None);
    let red = head(&[], &[31], true, 1, 4);
    assert_eq!(pause_note(1598, sha, &red, &[pass(5)], now), None);
}
