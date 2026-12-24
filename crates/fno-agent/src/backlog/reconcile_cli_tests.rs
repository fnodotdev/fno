use super::*;
use serde_json::json;

#[test]
fn a_close_records_its_path_and_labels_an_outside_merge() {
    let journal = crate::merge_provenance::TestJournal::opt_in();
    let record = MergeDriftRecord {
        node_id: "ab-cccccccc".into(),
        plan_path: None,
        pr_number: 7,
        pr_url: Some("https://github.com/o/r/pull/7".into()),
        pr_state: "MERGED".into(),
        merged_at: Some("2026-10-04T00:00:00Z".into()),
        error: None,
        session_id: None,
        cwd: Some(journal.root().to_string_lossy().into_owned()),
        merge_sha: Some("deadbeef".into()),
        changed_files: vec![],
        files_truncated: false,
        closure_claims: vec![],
        error_kind: None,
        remedy: None,
    };
    let mut entry = json!({"id": "ab-cccccccc", "status": "in_review"});
    apply_completion_fields(&mut entry, true);
    close_provenance(&mut entry, &record);
    assert_eq!(entry["closed_by"]["path"], "reconcile");
    emit_outside_merge_label(&record);
    let rows = journal.rows();
    let outside: Vec<_> = rows
        .iter()
        .filter(|r| r["data"]["span_kind"] == "merged_outside_fno")
        .collect();
    assert_eq!(outside.len(), 1, "{rows:?}");
    assert_eq!(outside[0]["data"]["pr"], 7);
    assert_eq!(outside[0]["data"]["repo"], "o/r");
    assert_eq!(outside[0]["data"]["merged_at"], "2026-10-04T00:00:00Z");
    assert_eq!(outside[0]["data"]["merge_sha"], "deadbeef");
    // A journal that already carries the merge records nothing more.
    let seed = json!({
        "ts": "2026-10-04T00:00:00Z",
        "type": "decision_span",
        "source": "target",
        "data": {"span_kind": "merge_landed", "pr": 9, "repo": "o/r", "trace": {
            "trace_id": "none", "span_id": "s-seed", "actor_kind": "sweep", "comms": "mail"
        }}
    });
    crate::event_store::append_envelope(&journal.journal(), &seed.to_string(), None)
        .expect("seed row");
    let mut entry = json!({"id": "ab-cccccccc", "status": "in_review"});
    apply_completion_fields(&mut entry, true);
    let mut record = record.clone();
    record.pr_number = 9;
    emit_outside_merge_label(&record);
    let rows = journal.rows();
    let outside: Vec<_> = rows
        .iter()
        .filter(|r| r["data"]["span_kind"] == "merged_outside_fno" && r["data"]["pr"] == 9)
        .collect();
    assert!(outside.is_empty(), "{rows:?}");
}

#[test]
fn a_parent_closed_by_a_childs_cascade_still_gets_the_merge_stamp() {
    // The parent shares its children's PR. The child's record processes
    // first and its cascade closes the parent (the cascade contract
    // leaves merge_status unset); the parent's own record then hits the
    // idempotency skip and must still stamp what the pass resolved.
    let mut entries = vec![
        json!({"id": "ab-par001", "status": "in_progress", "pr_number": 7,
                   "pr_url": "https://github.com/o/r/pull/7"}),
        json!({"id": "ab-chil001", "status": "in_progress", "parent": "ab-par001",
                   "pr_number": 7, "pr_url": "https://github.com/o/r/pull/7"}),
    ];
    let record = |nid: &str| MergeDriftRecord {
        node_id: nid.into(),
        plan_path: None,
        pr_number: 7,
        pr_url: Some("https://github.com/o/r/pull/7".into()),
        pr_state: "MERGED".into(),
        merged_at: Some("2026-10-04T00:00:00Z".into()),
        error: None,
        session_id: None,
        cwd: None,
        merge_sha: None,
        changed_files: vec![],
        files_truncated: false,
        closure_claims: vec![],
        error_kind: None,
        remedy: None,
    };
    let closeable = vec![record("ab-chil001"), record("ab-par001")];
    let sweep = Sweep {
        closeable: Vec::new(),
        closed_unmerged: Vec::new(),
        failures: Vec::new(),
        strandable_epics: Vec::new(),
        strandable_contained: Vec::new(),
        strandable_orphans: Vec::new(),
        owed_evidence: Vec::new(),
        owed_failures: Vec::new(),
        settlement: json!({}),
    };
    let result = std::cell::RefCell::new(CloseResult {
        actually_closed: Vec::new(),
        cascade_closed: Vec::new(),
        contained_closed: Vec::new(),
        contained_released: Vec::new(),
        contained_held: Vec::new(),
        carried_stamped: Vec::new(),
        reparented: Vec::new(),
        supersession_unverified: Vec::new(),
        settlement_receipts: Vec::new(),
        contained_errors: Vec::new(),
        held_recheck: Vec::new(),
    });
    let mut stderr_log = Vec::new();
    close_mutator(
        &mut entries,
        &closeable,
        &HashMap::new(),
        &HashMap::new(),
        &sweep,
        &[],
        false,
        &Default::default(),
        &HashMap::new(),
        &result,
        &mut stderr_log,
    );
    let result = result.into_inner();
    // The child closed on its own record; the parent closed on the cascade.
    assert_eq!(result.actually_closed.len(), 1);
    assert_eq!(result.cascade_closed, vec!["ab-par001".to_string()]);
    // And the parent still reads merged: the stamp the cascade skips is
    // the parent's own record's leftover duty.
    assert_eq!(entries[0]["merge_status"], "merged");
    assert_eq!(entries[1]["merge_status"], "merged");
}
#[test]
fn an_epics_own_merge_record_holds_while_a_child_is_open() {
    // The epic-hold shape: the epic's own multi-wave plan PR merged
    // wave 1 while four of its five children were still open. Neither
    // the pre-lock gate nor the locked recheck may close the epic, and
    // no child may move off it; once every child closes, the same
    // record closes the epic.
    let epic = json!({
        "id": "x-aaaa", "status": "in_progress",
        "plan_path": "/plans/20261120-worker-model-by-difficulty.md",
    });
    let kid = |id: &str, done: bool| {
        if done {
            json!({"id": id, "status": "done", "parent": "x-aaaa",
                       "completed_at": "2026-11-20T00:00:00Z"})
        } else {
            json!({"id": id, "status": "ready", "parent": "x-aaaa"})
        }
    };
    let mut entries = vec![
        epic,
        kid("x-bbbb", true),
        kid("x-cccc", false),
        kid("x-dddd", false),
        kid("x-eeee", false),
        kid("x-ffff", false),
    ];
    let record = MergeDriftRecord {
        node_id: "x-aaaa".into(),
        plan_path: Some("/plans/20261120-worker-model-by-difficulty.md".into()),
        pr_number: 450,
        pr_url: Some("https://github.com/o/r/pull/450".into()),
        pr_state: "MERGED".into(),
        merged_at: Some("2026-11-21T04:02:00Z".into()),
        error: None,
        session_id: None,
        cwd: None,
        merge_sha: None,
        changed_files: vec![],
        files_truncated: false,
        closure_claims: vec![],
        error_kind: None,
        remedy: None,
    };
    // Pre-lock: the gate holds the epic and names the open children.
    let mut held: Vec<HeldRow> = Vec::new();
    let gated = epic_children_gate(&[record.clone()], &entries, &mut held);
    assert!(gated.is_empty(), "{gated:?}");
    assert_eq!(held.len(), 1, "{held:?}");
    let held_row = held.first().expect("one held row");
    assert_eq!(held_row.0, "x-aaaa");
    assert_eq!(held_row.2, "epic_children_open");
    assert!(held_row.1.contains("4 open child(ren)"), "{}", held_row.1);
    assert!(held_row.1.contains("x-cccc"), "{}", held_row.1);
    // Locked recheck: the record reaches the mutator anyway (a race
    // between the scan and the lock) and must not close the epic or
    // move a child off it.
    let closeable = vec![record.clone()];
    let sweep = Sweep {
        closeable: Vec::new(),
        closed_unmerged: Vec::new(),
        failures: Vec::new(),
        strandable_epics: Vec::new(),
        strandable_contained: Vec::new(),
        strandable_orphans: Vec::new(),
        owed_evidence: Vec::new(),
        owed_failures: Vec::new(),
        settlement: json!({}),
    };
    let result = std::cell::RefCell::new(CloseResult {
        actually_closed: Vec::new(),
        cascade_closed: Vec::new(),
        contained_closed: Vec::new(),
        contained_released: Vec::new(),
        contained_held: Vec::new(),
        carried_stamped: Vec::new(),
        reparented: Vec::new(),
        supersession_unverified: Vec::new(),
        settlement_receipts: Vec::new(),
        contained_errors: Vec::new(),
        held_recheck: Vec::new(),
    });
    let mut stderr_log = Vec::new();
    close_mutator(
        &mut entries,
        &closeable,
        &HashMap::new(),
        &HashMap::new(),
        &sweep,
        &[],
        false,
        &Default::default(),
        &HashMap::new(),
        &result,
        &mut stderr_log,
    );
    let result = result.into_inner();
    assert!(
        result.actually_closed.is_empty(),
        "the hold path closed a node: {}",
        result.actually_closed.len()
    );
    assert!(
        result.reparented.is_empty(),
        "the hold path moved a child: {:?}",
        result.reparented
    );
    assert_eq!(result.held_recheck.len(), 1, "{:?}", result.held_recheck);
    let recheck_row = result.held_recheck.first().expect("one recheck row");
    assert_eq!(recheck_row.2, "epic_children_open");
    let epic_row = entries.first().expect("epic row");
    assert!(epic_row["completed_at"].is_null());
    for entry in entries.iter().skip(1) {
        assert_eq!(entry["parent"], "x-aaaa", "{entry}");
    }
    // Admit arm: every child closed, so the same record closes the epic.
    for entry in entries.iter_mut().skip(1) {
        entry["status"] = json!("done");
        entry["completed_at"] = json!("2026-11-21T00:00:00Z");
    }
    let result = std::cell::RefCell::new(CloseResult {
        actually_closed: Vec::new(),
        cascade_closed: Vec::new(),
        contained_closed: Vec::new(),
        contained_released: Vec::new(),
        contained_held: Vec::new(),
        carried_stamped: Vec::new(),
        reparented: Vec::new(),
        supersession_unverified: Vec::new(),
        settlement_receipts: Vec::new(),
        contained_errors: Vec::new(),
        held_recheck: Vec::new(),
    });
    close_mutator(
        &mut entries,
        &closeable,
        &HashMap::new(),
        &HashMap::new(),
        &sweep,
        &[],
        false,
        &Default::default(),
        &HashMap::new(),
        &result,
        &mut stderr_log,
    );
    let result = result.into_inner();
    assert_eq!(
        result.actually_closed.len(),
        1,
        "closed {} node(s) once the children were done",
        result.actually_closed.len()
    );
    assert!(result.held_recheck.is_empty(), "{:?}", result.held_recheck);
    let epic_row = entries.first().expect("epic row");
    assert!(!epic_row["completed_at"].is_null());
    assert_eq!(epic_row["merge_status"], "merged");
}
#[test]
fn a_shared_pr_child_does_not_hold_its_parent_in_the_gate() {
    // The shared-PR shape through the epic gate: the child's own record
    // is in the same gated set, so it closes this pass and must not
    // hold the parent that shares its PR.
    let entries = vec![
        json!({"id": "ab-par001", "status": "in_progress", "pr_number": 7}),
        json!({"id": "ab-chil001", "status": "in_progress", "parent": "ab-par001",
                   "pr_number": 7}),
    ];
    let record = |nid: &str| MergeDriftRecord {
        node_id: nid.into(),
        plan_path: None,
        pr_number: 7,
        pr_url: Some("https://github.com/o/r/pull/7".into()),
        pr_state: "MERGED".into(),
        merged_at: Some("2026-10-04T00:00:00Z".into()),
        error: None,
        session_id: None,
        cwd: None,
        merge_sha: None,
        changed_files: vec![],
        files_truncated: false,
        closure_claims: vec![],
        error_kind: None,
        remedy: None,
    };
    let mut held: Vec<HeldRow> = Vec::new();
    let gated = epic_children_gate(
        &[record("ab-chil001"), record("ab-par001")],
        &entries,
        &mut held,
    );
    assert_eq!(gated.len(), 2, "{gated:?}");
    assert!(held.is_empty(), "{held:?}");
}
/// The bind reads and writes a few rows, and leaves the store a write of the
/// whole backlog would: the node, its epics and the rows it blocks.
#[test]
fn a_scoped_bind_leaves_the_store_a_whole_write_would() {
    use crate::backlog::write_scope::tests::{stored, World};
    let world = World::new();
    let heal = |node: &str, pr: i64| OpenBindingHeal {
        node_id: node.into(),
        pr_number: pr,
        pr_url: Some(format!("https://github.com/o/r/pull/{pr}")),
        rebind: false,
        followup: false,
    };
    let (scoped, whole) = (world.graph("scoped"), world.graph("whole"));
    // This one waits for x-000b, and its stored status does not say so.
    for graph in [&scoped, &whole] {
        graph_store::mutate_rows(graph, Duration::from_secs(5), None, None, |rows| {
            let waits = rows
                .iter_mut()
                .find(|row| RowFacts::id_of(row) == Some("x-000c"))
                .and_then(Value::as_object_mut)
                .unwrap();
            waits.insert("blocked_by".into(), json!(["x-000b"]));
            Ok(true)
        })
        .unwrap();
    }
    let seeded = stored(&scoped);
    // A planned node with dependents, a blocked sibling, a node under no epic.
    for (node, pr) in [("x-000a", 7), ("x-000b", 8), ("x-0010", 9)] {
        let mut entries = read_rows(&scoped).unwrap();
        let kept = heals_leg_persist(&mut entries, &scoped, vec![heal(node, pr)], None, false);
        assert_eq!(kept.len(), 1, "{node}: {kept:?}");
        assert_eq!(entries, read_rows(&scoped).unwrap(), "{node}: healed rows");
        graph_store::mutate_rows(&whole, Duration::from_secs(5), None, None, |rows| {
            Ok(bind_heal(rows, &heal(node, pr)).is_some())
        })
        .unwrap();
        assert_eq!(stored(&scoped), stored(&whole), "{node}");
    }
    let bound = stored(&scoped);
    assert_ne!(bound, seeded);

    // The caller's rows still read unbound. The fresh rows hold a PR, so a
    // second PR does not bind; two PRs for one node never do.
    let mut stale = seeded;
    let late = vec![heal("x-000a", 70), heal("x-000c", 71), heal("x-000c", 72)];
    assert!(heals_leg_persist(&mut stale, &scoped, late, None, false).is_empty());
    assert_eq!(stored(&scoped), bound);
}

#[test]
fn a_followup_heal_persists_for_a_done_node_in_the_dry_run() {
    let mut entries = vec![json!({
        "id": "x-aaaa",
        "status": "done",
        "completed_at": "2026-09-12T00:00:00Z",
        "pr_number": 1720,
        "pr_url": "https://github.com/o/r/pull/1720",
        "merge_status": "merged",
    })];
    let heals = vec![OpenBindingHeal {
        node_id: "x-aaaa".into(),
        pr_number: 1813,
        pr_url: Some("https://github.com/o/r/pull/1813".into()),
        rebind: false,
        followup: true,
    }];
    let kept = heals_leg_persist(&mut entries, Path::new("/nonexistent"), heals, None, true);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["node"], "x-aaaa");
    assert_eq!(kept[0]["pr"], 1813);
    assert_eq!(kept[0]["would"], true);
    // The dry-run preview carries the append; the finished row's primary
    // and closure facts stay untouched.
    assert_eq!(entries[0]["additional_prs"][0]["number"], 1813);
    assert_eq!(entries[0]["pr_number"], 1720);
    assert_eq!(entries[0]["merge_status"], "merged");
}

/// The merge_close floor, on the store: a node reading in_review whose PR
/// merged is closed by the sweep's own decision - scan, partition, the
/// same locked mutate the command persists through - with no hand reconcile
/// and no --pr-number scope: the record the scan built decides.
#[test]
fn the_sweep_closes_a_merged_node_and_leaves_a_closed_pr_open() {
    let _journal = crate::merge_provenance::TestJournal::opt_in();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("graph.json");
    let rows = vec![
        json!({
            "id": "x-aaaa001", "slug": "sweep-closes-merged",
            "title": "merged node", "type": "feature", "status": "in_review",
            "priority": "p2", "domain": "code",
            "created_at": "2026-11-20T00:00:00Z",
            "pr_number": 910, "pr_url": "https://github.com/o/r/pull/910",
        }),
        json!({
            "id": "x-bbbb002", "slug": "closed-unmerged-control",
            "title": "control node", "type": "feature", "status": "in_review",
            "priority": "p2", "domain": "code",
            "created_at": "2026-11-20T00:00:00Z",
            "pr_number": 911, "pr_url": "https://github.com/o/r/pull/911",
        }),
    ];
    graph_store::seed_rows(&path, &rows).expect("seed lands");
    let entries = read_rows(&path).expect("read back");
    let state =
        |pr: i64, state: &str, merged_at: Option<&str>| crate::backlog::merge_state::PrMergeState {
            number: pr,
            state: state.to_string(),
            url: Some(format!("https://github.com/o/r/pull/{pr}")),
            merged_at: merged_at.map(str::to_string),
            merge_sha: None,
            changed_files: vec![],
            files_truncated: false,
            body: None,
        };
    let stub_query = |pr: i64, _repo: Option<&str>, _cwd: Option<&str>, _files: bool| {
        let mut s = match pr {
            910 => state(910, "MERGED", Some("2026-11-20T00:05:00Z")),
            _ => state(pr, "CLOSED", None),
        };
        // The scan records a merged PR only when its body's closure
        // line names the node: that naming is the binding evidence.
        s.body = Some("Fixes x-aaaa001".to_string());
        Ok(s)
    };
    let records = scan_merge_drift_prefetched(&entries, None, None, stub_query);
    assert_eq!(records.len(), 2, "{records:?}");
    let sweep = partition_and_probe(records, &entries, false, false);
    assert_eq!(
        sweep.closeable.len(),
        1,
        "closeable should hold only the merged node"
    );
    assert_eq!(
        sweep.closeable.first().map(|r| r.node_id.as_str()),
        Some("x-aaaa001")
    );
    assert_eq!(
        sweep.closed_unmerged.first().map(|r| r.node_id.as_str()),
        Some("x-bbbb002"),
        "the CLOSED-PR control lands in closed_unmerged, left in_review"
    );

    let result = std::cell::RefCell::new(CloseResult {
        actually_closed: Vec::new(),
        cascade_closed: Vec::new(),
        contained_closed: Vec::new(),
        contained_released: Vec::new(),
        contained_held: Vec::new(),
        carried_stamped: Vec::new(),
        reparented: Vec::new(),
        supersession_unverified: Vec::new(),
        settlement_receipts: Vec::new(),
        contained_errors: Vec::new(),
        held_recheck: Vec::new(),
    });
    let mut stderr_log = Vec::new();
    graph_store::mutate_rows(
        &path,
        std::time::Duration::from_secs(60),
        None,
        None,
        |rows| {
            close_mutator(
                rows,
                &sweep.closeable,
                &HashMap::new(),
                &HashMap::new(),
                &sweep,
                &[],
                false,
                &Default::default(),
                &HashMap::new(),
                &result,
                &mut stderr_log,
            );
            Ok(true)
        },
    )
    .expect("the close persists");

    let rows = read_rows(&path).expect("read back");
    let a = rows.iter().find(|r| r["id"] == "x-aaaa001").unwrap();
    let b = rows.iter().find(|r| r["id"] == "x-bbbb002").unwrap();
    assert_eq!(a["status"], "done", "the merged node closed: {a}");
    assert_eq!(a["merge_status"], "merged", "{a}");
    assert!(a["completed_at"].is_string(), "{a}");
    assert_eq!(b["status"], "in_review", "the control stays open: {b}");
}

/// A missing link is written once. The second call names no graph at all, so
/// it passes only if it asks for no lock.
#[test]
fn a_link_is_written_once_and_then_left_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("graph.json");
    let row = json!({
        "id": "x-aaaa001", "slug": "a-node", "title": "a node", "type": "feature",
        "status": "in_progress", "priority": "p2", "domain": "code",
        "created_at": "2026-11-20T00:00:00Z",
    });
    graph_store::seed_rows(&path, &[row]).expect("seed lands");
    let claims = ["x-aaaa001".to_string()];
    let url = "https://github.com/o/r/pull/7";
    let bind = |graph: &Path| {
        let mut entries = read_rows(&path).expect("read back");
        bind_claims(
            &mut entries,
            graph,
            &claims,
            7,
            Some(url),
            Some("o/r"),
            false,
        )
    };
    assert_eq!(bind(&path), (None, claims.to_vec()));
    let stored = read_rows(&path).expect("read back");
    let links: Vec<_> = stored
        .iter()
        .flat_map(crate::backlog::merge_evidence::node_pr_refs)
        .collect();
    assert_eq!(links, [(7, Some(url.to_string()))]);
    let nowhere = dir.path().join("no/graph.json");
    assert_eq!(bind(&nowhere), (None, Vec::new()));
    assert!(!nowhere.parent().expect("a parent").exists());
}

/// The kill window the merge door's detach closes: a worker that dies
/// right after spawning its close leg cannot take the closer with it.
/// The re-invoked test binary below plays the worker. It enters its own
/// session first (a supervisor-spawned worker owns a process group),
/// spawns the leg through `run_leg`, then kills its own process group one
/// second in, the way a reap takes a worker down. The detached leg's
/// grandchild sits in a session of its own and finishes; the attached
/// withhold arm shares the worker's group and dies with it, proving the
/// detach is what carries the guarantee.
#[test]
#[cfg(unix)]
fn a_killed_worker_leaves_its_detached_close_leg_alive() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;
    use std::time::{Duration, Instant};

    // Child mode: the parent phase below re-invokes this test binary.
    if std::env::var("FNO_TEST_LEG_WORKER").is_ok() {
        worker_phase(
            &std::env::var("FNO_TEST_LEG_STUB").expect("stub path"),
            &std::env::var("FNO_TEST_LEG_MARKERS").expect("marker dir"),
            std::env::var("FNO_TEST_LEG_DETACHED").is_ok_and(|v| v == "1"),
        );
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let markers = dir.path().join("markers");
    std::fs::create_dir_all(&markers).unwrap();
    // write_exec_stub, not a bare write: a sibling test's fork can hold
    // the write fd open and the exec dies with Text file busy.
    let stub = crate::write_exec_stub(
            dir.path(),
            "close_leg_stub.sh",
            "#!/bin/sh\nprintf started > \"$MARKER_DIR/started\"\nprintf $$ > \"$MARKER_DIR/leg-pid\"\nwhile [ ! -f \"$MARKER_DIR/release\" ]; do sleep 0.1; done\nprintf done > \"$MARKER_DIR/done\"\n",
        );

    let run_worker = |detached: bool| {
        for m in ["started", "done", "release", "leg-pid", "worker-returned"] {
            let _ = std::fs::remove_file(markers.join(m));
        }
        let exe = std::env::current_exe().expect("test exe");
        Command::new(exe)
            .args([
                // A substring filter, not --exact: the harness matches
                // the full module path, and the bare name is a suffix of
                // it, so --exact would run zero tests and exit 0.
                "a_killed_worker_leaves_its_detached_close_leg_alive",
                "--nocapture",
            ])
            .env("FNO_TEST_LEG_WORKER", "1")
            .env("FNO_TEST_LEG_STUB", &stub)
            .env("FNO_TEST_LEG_MARKERS", &markers)
            .env("FNO_TEST_LEG_DETACHED", if detached { "1" } else { "0" })
            .env("MARKER_DIR", &markers)
            .env("FNO_BIN", &stub)
            .status()
            .expect("the worker child runs")
    };
    let leg_pid = |markers: &Path| -> u32 {
        let raw = std::fs::read_to_string(markers.join("leg-pid")).expect("leg pid file");
        raw.trim().parse().expect("leg pid parses")
    };
    let alive = |pid: u32| unsafe { libc::kill(pid as libc::pid_t, 0) == 0 };

    // The detach arm: the worker dies, the leg still finishes. Release
    // only after the worker is confirmed dead, so a done marker proves
    // the grandchild ran PAST its spawner's death.
    let status = run_worker(true);
    assert_eq!(
        status.signal(),
        Some(libc::SIGKILL),
        "the worker child must die to SIGKILL, got {status:?}"
    );
    assert!(
        markers.join("started").exists(),
        "the detached leg never launched"
    );
    std::fs::write(markers.join("release"), "go").unwrap();
    let done = markers.join("done");
    let deadline = Instant::now() + Duration::from_secs(8);
    while !done.exists() {
        assert!(
            Instant::now() < deadline,
            "the detached leg never finished its close"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // The withhold arm: attached, the leg dies with the worker's group.
    // The leg's death is read directly through its pid, never inferred
    // from an absence.
    let status = run_worker(false);
    assert_eq!(
        status.signal(),
        Some(libc::SIGKILL),
        "the worker child must die to SIGKILL, got {status:?}"
    );
    assert!(
        !markers.join("worker-returned").exists(),
        "the worker's group kill never landed"
    );
    let pid = leg_pid(&markers);
    let deadline = Instant::now() + Duration::from_secs(8);
    while alive(pid) {
        assert!(
            Instant::now() < deadline,
            "an attached leg must die with its worker's group; pid {pid} still alive"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !markers.join("worker-returned").exists(),
        "the worker's group kill never landed"
    );
}

/// The child half of the kill-window test. Reached as a real worker only
/// when the group kill fails; the success path dies inside `run_leg`.
#[cfg(unix)]
fn worker_phase(stub: &str, markers: &str, detached: bool) {
    use std::time::Duration;
    // Own session + group, like a supervisor-spawned worker.
    unsafe {
        libc::setsid();
    }
    let argv = vec![stub.to_string()];
    let watchdog = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(1));
        // A group kill, the way a reap takes a worker down.
        unsafe {
            libc::kill(-libc::getpid(), libc::SIGKILL);
        }
    });
    let outcome = crate::gate::post_merge::ritual::run_leg(
        &argv,
        std::path::Path::new(markers),
        Duration::from_secs(20),
        detached,
    );
    let _ = watchdog.join();
    // Only a failed group kill reaches this line; name it for the parent.
    let _ = std::fs::write(
        Path::new(markers).join("worker-returned"),
        format!(
            "run_leg returned: code={} timed_out={} spawn_error={:?}",
            outcome.code, outcome.timed_out, outcome.spawn_error
        ),
    );
}

fn merged_record(node: &str, pr: i64) -> MergeDriftRecord {
    MergeDriftRecord {
        node_id: node.into(),
        plan_path: None,
        pr_number: pr,
        pr_url: None,
        pr_state: "MERGED".into(),
        merged_at: Some("2026-12-03T00:00:00Z".into()),
        error: None,
        session_id: None,
        cwd: None,
        merge_sha: None,
        changed_files: vec![],
        files_truncated: false,
        closure_claims: vec![],
        error_kind: None,
        remedy: None,
    }
}

/// A pass that would change no row never opens the store: here the path cannot
/// be opened at all. A pass that would change one judges again on the rows the
/// store holds by then.
#[test]
fn a_close_writes_only_when_a_row_changes_and_judges_the_fresh_row() {
    let dir = tempfile::tempdir().unwrap();
    let rows = |successor: &str| {
        vec![
            json!({"id": "x-aaaa", "slug": "the-successor", "title": "the successor",
                   "type": "feature", "status": "done", "priority": "p2", "domain": "code",
                   "created_at": "2026-11-20T00:00:00Z", "completed_at": "2026-11-21T00:00:00Z",
                   "pr_number": 9, "pr_url": "https://github.com/o/r/pull/9"}),
            json!({"id": "x-bbbb", "slug": "the-old-node", "title": "the old node",
                   "type": "feature", "status": "superseded", "priority": "p2", "domain": "code",
                   "created_at": "2026-11-20T00:00:00Z", "superseded_by": successor,
                   "supersession": {"cause": "same work", "surfaces": ["src/a.rs"]}}),
        ]
    };
    let close = |graph: &Path, changed: &str| {
        let sweep = Sweep {
            closeable: Vec::new(),
            closed_unmerged: Vec::new(),
            failures: Vec::new(),
            strandable_epics: Vec::new(),
            strandable_contained: Vec::new(),
            strandable_orphans: Vec::new(),
            owed_evidence: vec![(
                "x-aaaa".into(),
                json!({"changed_files": [changed], "files_truncated": false,
                       "pr_number": 9, "merged_at": "2026-11-21T00:00:00Z"}),
            )],
            owed_failures: Vec::new(),
            settlement: json!({}),
        };
        let none = HashMap::new();
        close_leg(
            graph,
            &rows("x-aaaa"),
            &[],
            &none,
            &none,
            &sweep,
            &[],
            true,
            &Default::default(),
            &mut Vec::new(),
        )
    };

    let file = dir.path().join("a-file");
    std::fs::write(&file, "").unwrap();
    let no_store = file.join("graph.json");
    let held = close(&no_store, "src/other.rs").expect("no write, so nothing to fail");
    assert_eq!(held.supersession_unverified.len(), 1);
    assert!(close(&no_store, "src/a.rs").is_none(), "a change writes");
    let mut stderr_log = Vec::new();
    let unmet: HeldRow = ("x-aaaa".into(), "docs".into(), "promise_unmet".into());
    let merged = [merged_record("x-aaaa", 9)];
    stamp_held_merges(
        &no_store,
        &rows("x-aaaa"),
        &merged,
        &[unmet],
        &mut stderr_log,
    );
    assert!(stderr_log.is_empty(), "{stderr_log:?}");

    for (stored, verified) in [("x-aaaa", true), ("x-cccc", false)] {
        let graph = dir.path().join(stored).join("graph.json");
        std::fs::create_dir_all(graph.parent().unwrap()).unwrap();
        graph_store::seed_rows(&graph, &rows(stored)).unwrap();
        assert!(close(&graph, "src/a.rs").is_some());
        let after = read_rows(&graph).unwrap();
        let old = after
            .iter()
            .find(|r| RowFacts::id_of(r) == Some("x-bbbb"))
            .unwrap();
        let stamp = old.pointer("/supersession/verified_at");
        assert_eq!(stamp.is_some(), verified, "{stored}: {old}");
    }
}

#[test]
fn a_held_merged_node_gets_the_merge_stamp_and_stays_open() {
    let mut rows = vec![
        json!({"id": "n-1", "status": "in_review", "pr_number": 5}),
        json!({"id": "n-2", "status": "in_review", "pr_number": 6}),
        json!({"id": "n-3", "status": "in_review", "pr_number": 7}),
        json!({"id": "n-4", "status": "in_review", "pr_number": 99}),
    ];
    let records: Vec<_> = [("n-1", 5), ("n-2", 6), ("n-3", 7), ("n-4", 8)]
        .iter()
        .map(|(n, pr)| merged_record(n, *pr))
        .collect();
    let held: Vec<HeldRow> = vec![
        (
            "n-1".into(),
            "docs pair open".into(),
            "promise_unmet".into(),
        ),
        (
            "n-2".into(),
            "a child is open".into(),
            "epic_children_open".into(),
        ),
        ("n-3".into(), "reopened".into(), "reopen_held".into()),
        (
            "n-4".into(),
            "not its primary PR".into(),
            "promise_unmet".into(),
        ),
    ];
    let stamped = stamp_held_merged(&mut rows, &records, &held);
    assert_eq!(stamped, vec!["n-1", "n-2"]);
    assert!(stamp_held_merged(&mut rows, &records, &held).is_empty());
    let [promise, epic, reopen, foreign] = rows.as_slice() else {
        panic!("four rows in, four rows out");
    };
    assert_eq!(promise["merge_status"], "merged");
    assert_eq!(promise["status"], "in_review");
    assert!(!RowFacts::of(promise)
        .expect("object")
        .completed_at()
        .is_set());
    assert_eq!(epic["merge_status"], "merged");
    assert!(
        !RowFacts::of(reopen)
            .expect("object")
            .merge_status()
            .is_set(),
        "a reopen hold never re-stamps"
    );
    assert!(
        !RowFacts::of(foreign)
            .expect("object")
            .merge_status()
            .is_set(),
        "a foreign PR never stamps"
    );
}

#[test]
fn the_sweep_stores_a_status_its_plan_outran() {
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("plan.md");
    std::fs::write(&plan, "---\nstatus: ready\n---\n").unwrap();
    let graph = dir.path().join("graph.json");
    let row = json!({
        "id": "x-0001", "slug": "one", "title": "One", "status": "design",
        "type": "feature", "priority": "p2",
        "plan_path": plan.display().to_string(),
    });
    crate::graph_store::seed_rows(&graph, &[row]).unwrap();
    let read = || crate::graph_store::read_rows(&graph).unwrap();
    let drift = status_drift(&read());
    let named = ["x-0001", "design", "ready"].map(str::to_string);
    assert_eq!(drift, vec![<(String, String, String)>::from(named)]);
    let repaired = write_status_drift(&graph, &drift, &mut Vec::new());
    assert!(repaired.contains("x-0001"));
    assert!(status_drift(&read()).is_empty());
}
