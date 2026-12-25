use super::*;

/// Oracle: the deleted Python unfinished-work and stale-escalate lanes.
const GOLDEN: &str = include_str!("../../../tests/golden/watchdog/unfinished.json");

#[test]
fn classify_and_renders_match_the_python_leg() {
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    for case in golden["classify"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let obs: Observations = serde_json::from_value(case["observations"].clone()).unwrap();
        let snapshot = classify(&obs);
        assert_eq!(
            snapshot_payload(&snapshot).to_string(),
            case["payload"].to_string(),
            "{name}: payload"
        );
        assert_eq!(snapshot_digest(&snapshot), case["digest"], "{name}: digest");
        assert_eq!(
            snapshot_signature(&snapshot),
            case["signature"],
            "{name}: signature"
        );
        let identities: Vec<String> = unique_findings(&snapshot.findings)
            .iter()
            .map(|f| finding_identity(f))
            .collect();
        let key = dedupe_key(&identities);
        assert_eq!(key, case["key"], "{name}: key");
        if !snapshot.findings.is_empty() {
            let unknown: Vec<String> =
                serde_json::from_value(case["unknown_dimensions"].clone()).unwrap();
            assert_eq!(
                question_text(&snapshot.findings, &key, &unknown),
                case["question"],
                "{name}: question"
            );
            assert_eq!(ask_line(&snapshot.findings), case["ask"], "{name}: ask");
        }
    }
}

#[test]
fn partial_passes_go_on_where_the_last_one_stopped_and_forget_no_dirty_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let position = tmp.path().join("position");
    let store = tmp.path().join("questions.jsonl");
    let trees = ["/a", "/b", "/c"];
    // One pass that gets to `room` trees; `dirt` is what git would say.
    let pass = |room: usize, dirt: [i64; 3]| {
        // The first tree is read with no time left too.
        let left = std::cell::Cell::new(room - 1);
        let time_left = || left.replace(left.get().saturating_sub(1)) > 0;
        let count = |path: &Path| {
            let index = trees.iter().position(|tree| Path::new(tree) == path);
            let count = index.and_then(|i| dirt.get(i)).copied();
            assert_ne!(count, Some(-1), "killed here");
            count
        };
        collect::read_dirt(&trees, &position, &time_left, &count)
    };
    let report = |read: HashMap<String, Option<i64>>, seen_dirty: Vec<Finding>| {
        let worktrees = trees.iter().map(|path| WorktreeObs {
            path: path.to_string(),
            dirty_count: read.get(*path).copied().flatten(),
            ahead_count: Some(0),
            ..WorktreeObs::default()
        });
        classify(&Observations {
            graph_ok: true,
            claims_ok: true,
            registry_ok: true,
            github_ok: true,
            worktrees: worktrees.collect(),
            unread_trees: trees.len() - read.len(),
            seen_dirty,
            ..Observations::default()
        })
    };
    let subjects = |snapshot: &Snapshot| -> Vec<String> {
        let findings = snapshot.findings.iter();
        findings.map(|f| f.subject.clone()).collect()
    };
    let fresh = |snapshot: &Snapshot, told: &str| -> Vec<String> {
        let mut fresh: Vec<_> = fresh_identities(snapshot, told).into_iter().collect();
        fresh.sort();
        fresh
    };
    let id = |path: &str| format!("{KIND_DIRTY}:{path}");
    // An older build left one task for the folder it ran in.
    crate::fleet_task::reconcile(&store, MARKER, "k", "/old", "text", "run", false).unwrap();
    let task = |snapshot: &Snapshot| -> Vec<String> {
        reconcile_dirty_task(snapshot, &store).unwrap();
        let open = crate::fleet_task::open_tasks(&store).unwrap();
        open.into_iter().map(|t| t.text).collect()
    };

    let first = report(pass(2, [3, 0, 1]), Vec::new());
    assert_eq!(subjects(&first), ["/a"]);
    let dirty = first.dimension(KIND_DIRTY).unwrap();
    assert_eq!(dirty.state, UNKNOWN_DIM, "/c was not read");
    assert_eq!(fresh(&first, ""), [id("/a")]);
    let told = events_signature(&first, "");
    let open = task(&first);
    assert_eq!(open.len(), 1, "{open:?}");

    // The kill lands on /c, so the next pass wraps to the start.
    let killed = std::panic::AssertUnwindSafe(|| pass(2, [3, 0, -1]));
    assert!(std::panic::catch_unwind(killed).is_err());
    let again = pass(1, [3, 0, 1]);
    assert_eq!(again.into_keys().collect::<Vec<_>>(), ["/a"]);

    // /c alone is read: /a is kept, and only /c is news.
    std::fs::write(&position, "/b").unwrap();
    let second = report(pass(1, [3, 0, 1]), first.findings.clone());
    assert_eq!(subjects(&second), ["/a", "/c"]);
    assert_eq!(fresh(&second, &told), [id("/c")]);
    let told = events_signature(&second, &told);
    let open = task(&second);
    assert_eq!(open.len(), 1, "{open:?}");
    assert!(open.concat().contains("/a") && open.concat().contains("/c"));

    // A tree that grew is news again. All clean closes the task.
    let third = report(pass(1, [4, 0, 1]), second.findings.clone());
    assert_eq!(fresh(&third, &told), [id("/a")]);
    let clean = report(pass(3, [0, 0, 0]), third.findings.clone());
    assert!(clean.findings.is_empty() && clean.complete);
    assert!(task(&clean).is_empty());
}

#[test]
fn a_slow_owner_probe_stops_at_the_deadline_and_the_unprobed_read_unknown() {
    use std::time::{Duration, Instant};
    let started = Instant::now();
    let deadline = started + Duration::from_millis(120);
    let mut skipped = 0usize;
    let verdicts: Vec<&str> = (0..10)
        .map(|_| {
            let probes =
                super::collect::probe_in_time(Instant::now() < deadline, &mut skipped, || {
                    std::thread::sleep(Duration::from_millis(50));
                    Vec::new()
                });
            owner_set_verdict(&probes, true)
        })
        .collect();
    // A sleep never undershoots, so at most three probes start before the
    // deadline. Without the check the ten probes take 500 ms.
    let spent = started.elapsed();
    assert!(spent < Duration::from_millis(320), "{spent:?}");
    assert!(skipped >= 7, "{skipped} skipped");
    let probed = verdicts.len() - skipped;
    assert!(
        verdicts.iter().take(probed).all(|v| *v == GONE),
        "{verdicts:?}"
    );
    assert!(
        verdicts.iter().skip(probed).all(|v| *v == OWNER_UNKNOWN),
        "{verdicts:?}"
    );
}
