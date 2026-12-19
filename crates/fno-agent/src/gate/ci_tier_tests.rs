use super::*;

#[test]
fn held_push_wait_ends_only_after_its_wake() {
    let held =
        json!({"ts":"2026-12-19T00:00:00Z", "data":{"branch":"work", "session_id":"s1", "pr":4}});
    let other = json!({"data":{"branch":"work", "held_ms":1}});
    let wake = json!({"data":{"branch":"work", "held_ms":1797638400000_i64}});
    assert!(session_waits_for_wake(&[held.clone()], &[], "s1", 4));
    assert!(!session_waits_for_wake(&[held.clone()], &[], "s2", 4));
    assert!(!session_waits_for_wake(&[held.clone()], &[], "s1", 5));
    assert!(session_waits_for_wake(&[held.clone()], &[other], "s1", 4));
    assert!(!session_waits_for_wake(&[held], &[wake], "s1", 4));
}

fn pr(number: u64, priority: u8) -> Rank {
    (true, false, priority, number)
}

fn head(f: &[u64], c: &[u64], failed: bool, passed: usize, total: usize) -> Head {
    let (in_flight, cancelled) = (f.to_vec(), c.to_vec());
    Head {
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
    assert_eq!(
        head_of(&held, "merge-queue-gate.yml"),
        head(&[], &[31], false, 0, 2)
    );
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
    let plan = plan(&ranked, 2, &HashSet::new());
    // Green 1 and idle red 4 hold no slot.
    assert_eq!(plan.active, vec![2, 3]);
    assert_eq!(plan.rerun, vec![(3, vec![70])]);
    // 5 has 80 percent passed; 7 waits with nothing to cancel.
    assert_eq!(plan.cancel, vec![(6, vec![60])]);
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
