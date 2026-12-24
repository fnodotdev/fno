use super::*;
use serde_json::json;

#[test]
fn a_draft_plan_doc_reads_the_design_rung() {
    // The lead's re-plan word: a hand-stamped `status: draft` must land
    // on the design rung (blueprint's input), never the unreadable
    // refusal the spawn door fails closed on.
    for spelling in ["draft", "Draft", "'draft'", "\"draft\""] {
        assert_eq!(plan_rung_from_status(spelling), "design");
    }
    assert_eq!(plan_rung_from_status("drafty"), "unreadable");
}

#[test]
fn python_json_matches_reference_shapes() {
    // Byte-compat with json.dumps(indent=2, ensure_ascii=True), verified
    // against fixtures the differential parity corpus also drives through
    // the Python leg.
    let v = json!({"entries": [{"id": "ab-1", "n": 2, "ok": true, "none": null,
            "nested": {"a": [1, 2]}, "uni": "h\u{e9}llo", "emoji": "\u{1f600}"}]});
    let out = to_python_pretty_json(&v);
    assert!(out.contains("\"uni\": \"h\\u00e9llo\""), "{out}");
    assert!(out.contains("emoji\": \"\\ud83d\\ude00\""), "{out}");
    assert!(out.starts_with("{\n  \"entries\": [\n    {\n      \"id\": \"ab-1\","));
}

#[test]
fn an_evidence_less_close_is_refused_at_the_publication_seam() {
    // The whole-graph seam refuses the write outright and the store keeps
    // its rows: a refusal leaves no trace.
    let root = tempfile::tempdir().unwrap();
    let graph = root.path().join("graph.json");
    let original = json!({
        "id": "ab-evid0001", "title": "no record", "slug": "no-record",
        "type": "feature", "status": "ready", "priority": "p2",
    });
    seed_rows(&graph, &[original]).unwrap();
    let before = read_rows(&graph).unwrap();
    let entries = vec![json!({
        "id": "ab-evid0001", "title": "no record", "slug": "no-record",
        "type": "feature", "status": "done", "priority": "p2",
        "completed_at": "2026-09-23T00:00:00+00:00",
    })];
    let input = MutateInput {
        entries,
        canonical_path: None,
        base_version: crate::backlog::version(&graph).unwrap(),
        plan_rungs: None,
    };
    let err = locked_mutate(&graph, input, std::time::Duration::from_secs(5))
        .err()
        .expect("an evidence-less close must refuse");
    assert!(
        matches!(&err, StoreError::Invalid(text) if text.contains("ab-evid0001")),
        "expected an Invalid naming the id, got {err:?}"
    );
    assert_eq!(read_rows(&graph).unwrap(), before);
}

#[test]
fn a_leaky_title_is_refused_at_the_publication_seam() {
    // The render gate fires at PUBLISH time, so a leaking title
    // killed the live push instead of the write. The seam refuses a NEW
    // leaky title and leaves the store untouched; a stored leaky title
    // passes an unrelated update untouched by this gate.
    let root = tempfile::tempdir().unwrap();
    let graph = root.path().join("graph.json");
    let original = json!({
        "id": "ab-titl0001", "title": "a clean title", "slug": "a-clean-title",
        "type": "feature", "status": "idea", "priority": "p2",
    });
    seed_rows(&graph, &[original]).unwrap();
    let before = read_rows(&graph).unwrap();

    let input = MutateInput {
        entries: vec![
            json!({
                "id": "ab-titl0001", "title": "a clean title", "slug": "a-clean-title",
                "type": "feature", "status": "ready", "priority": "p2",
            }),
            json!({
                "id": "ab-titl0002", "title": "fix the bug in /home/u/notes",
                "slug": "fix-the-bug",
                "type": "feature", "status": "idea", "priority": "p2",
            }),
        ],
        canonical_path: None,
        base_version: crate::backlog::version(&graph).unwrap(),
        plan_rungs: None,
    };
    let err = locked_mutate(&graph, input, std::time::Duration::from_secs(5))
        .err()
        .expect("a leaky title must refuse at write time");
    assert!(
        matches!(&err, StoreError::Invalid(text)
                if text.contains("ab-titl0002") && text.contains("home-path") && text.contains("--details")),
        "expected a refusal naming the id, class and rule, got {err:?}"
    );
    assert_eq!(read_rows(&graph).unwrap(), before);

    // A stored leaky title passes an unrelated update: the gate refuses
    // only titles this write introduces.
    let root = tempfile::tempdir().unwrap();
    let graph = root.path().join("graph.json");
    let legacy = json!({
        "id": "ab-titl0003", "title": "legacy title about /home/u/notes",
        "slug": "legacy-title", "type": "feature", "status": "idea", "priority": "p2",
    });
    seed_rows(&graph, &[legacy]).unwrap();
    let input = MutateInput {
        entries: vec![json!({
            "id": "ab-titl0003", "title": "legacy title about /home/u/notes",
            "slug": "legacy-title", "type": "feature", "status": "in_progress",
            "priority": "p2",
        })],
        canonical_path: None,
        base_version: crate::backlog::version(&graph).unwrap(),
        plan_rungs: None,
    };
    locked_mutate(&graph, input, std::time::Duration::from_secs(5))
        .expect("an unrelated update on a stored leaky title must pass");
}

fn count_prefixed(dir: &Path, prefix: &str) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .count()
}

#[test]
fn rotate_backups_pins_the_last_good_copy_on_a_collapse() {
    // AC1-HP: a 10,000-byte backup followed by a 64-byte one pins the
    // good copy out of rotation, and 12 further small writes cannot
    // delete the pin. The 2026-09-06 wipe shape.
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("backups");
    std::fs::create_dir(&dir).unwrap();
    let good = dir.join("graph.db.20260914T000000000000");
    std::fs::write(&good, vec![b'x'; 10_000]).unwrap();
    std::fs::write(dir.join("graph.db.20260914T000001000000"), vec![b'y'; 64]).unwrap();

    let pin = rotate_backups(&dir, "graph.db.").expect("pin on collapse");

    let expected = dir.join("pre-shrink.graph.db.20260914T000000000000");
    assert_eq!(pin, expected);
    assert_eq!(std::fs::read(&expected).unwrap().len(), 10_000);
    assert!(!good.exists(), "good copy moved out of rotation");

    for i in 2..14 {
        std::fs::write(
            dir.join(format!("graph.db.20260914T0000{i:02}000000")),
            vec![b'z'; 64],
        )
        .unwrap();
        rotate_backups(&dir, "graph.db.");
    }
    assert_eq!(count_prefixed(&dir, "graph.db."), 10);
    assert_eq!(std::fs::read(&expected).unwrap().len(), 10_000);

    // AC1-EDGE: exactly one tenth is the collapse boundary (now <= was/10).
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("backups");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("graph.db.20260914T100000000000"),
        vec![b'x'; 10_000],
    )
    .unwrap();
    std::fs::write(
        dir.join("graph.db.20260914T100001000000"),
        vec![b'y'; 1_000],
    )
    .unwrap();
    assert!(rotate_backups(&dir, "graph.db.").is_some());
    assert_eq!(count_prefixed(&dir, "pre-shrink."), 1);
}

#[test]
fn presence_type_refuses_the_measured_wipe() {
    // The 2026-09-02 defect: `--details ""` wiped 3,036 characters. The
    // type cannot express it.
    assert!(TextField::parse("details", "").is_err());
    assert!(TextField::parse("details", "   ").is_err());
    assert!(FieldUpdate::from_cli("details", Some("")).is_err());
    assert!(matches!(
        FieldUpdate::from_cli("details", Some("real content")),
        Ok(FieldUpdate::Set(_))
    ));
    assert!(matches!(
        FieldUpdate::from_cli("details", None),
        Ok(FieldUpdate::Keep)
    ));
}

/// Every spelling of one store derives the one lockfile an older binary
/// holding the anchor spelling also takes.
#[test]
fn every_spelling_of_a_store_shares_one_lock() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("db")).unwrap();
    std::fs::write(root.join("db/graph.db"), b"").unwrap();
    let want = root.join("db/graph.json.lock");
    for spelling in ["db/graph.db", "db/graph.json", "graph.json"] {
        assert_eq!(
            graph_lock_path(&root.join(spelling)).file_name(),
            want.file_name(),
            "{spelling}"
        );
        assert_eq!(
            graph_lock_path(&root.join(spelling))
                .parent()
                .map(|p| p.ends_with("db")),
            Some(true),
            "{spelling}"
        );
    }
    // A sibling lock that is not a graph spelling stays its own file.
    assert_eq!(
        graph_lock_path(&root.join("db/graph.share")).file_name(),
        Some(std::ffi::OsStr::new("graph.share.lock"))
    );
}

#[test]
fn recompute_derives_the_ladder_and_the_rollup() {
    let mut entries = vec![
        json!({"id": "parent", "parent": null}),
        json!({"id": "kid", "parent": "parent", "completed_at": "2026-01-01T00:00:00+00:00"}),
        // Own plan work: the parent's own deliverables are unverified, so
        // the children rollup never closes it.
        json!({"id": "plan-parent", "parent": null, "status": "ready",
                   "plan_path": "plans/p.md"}),
        json!({"id": "plan-kid", "parent": "plan-parent",
                   "completed_at": "2026-01-01T00:00:00+00:00"}),
        // An additional-PR list is PR evidence too: the plan parent with
        // one closes like a PR-shipped parent.
        json!({"id": "plan2-parent", "parent": null, "status": "ready",
                   "plan_path": "plans/p2.md",
                   "additional_prs": [{"number": 9, "url": null}]}),
        json!({"id": "plan2-kid", "parent": "plan2-parent",
                   "completed_at": "2026-01-01T00:00:00+00:00"}),
        // A deliberate reopen postdating every child's close holds.
        json!({"id": "reopened-parent", "parent": null, "status": "idea",
                   "reopened_at": "2026-02-01T00:00:00+00:00"}),
        json!({"id": "reopened-kid", "parent": "reopened-parent",
                   "completed_at": "2026-01-01T00:00:00+00:00"}),
        // A reopen that a child filed before it closes after expires:
        // re-close. The child stamp is the naive spelling the graph also
        // carries.
        json!({"id": "stale-parent", "parent": null, "status": "idea",
                   "reopened_at": "2026-01-01T00:00:00+00:00"}),
        json!({"id": "stale-kid", "parent": "stale-parent",
                   "created_at": "2025-12-01T00:00:00+00:00",
                   "completed_at": "2026-03-01T00:00:00"}),
        // A child filed after the reopen proves nothing about the work
        // the reopen named: its close leaves the epic open.
        json!({"id": "epic-parent", "parent": null, "status": "idea",
                   "reopened_at": "2026-01-01T00:00:00+00:00"}),
        json!({"id": "late-kid", "parent": "epic-parent",
                   "created_at": "2026-02-01T00:00:00+00:00",
                   "completed_at": "2026-03-01T00:00:00+00:00"}),
    ];
    recompute_statuses(&mut entries);
    // Parent with all-done children and no live work of its own -> done.
    assert_eq!(
        entries
            .get(0)
            .and_then(RowFacts::of)
            .and_then(|f| f.status().as_str()),
        Some("done")
    );
    assert_eq!(
        entries
            .get(2)
            .and_then(RowFacts::of)
            .and_then(|f| f.status().as_str()),
        Some("ready"),
        "own plan work holds against the rollup"
    );
    assert_eq!(
        entries
            .get(4)
            .and_then(RowFacts::of)
            .and_then(|f| f.status().as_str()),
        Some("done"),
        "an additional PR is evidence: the plan parent closes"
    );
    assert_eq!(
        entries
            .get(6)
            .and_then(RowFacts::of)
            .and_then(|f| f.status().as_str()),
        Some("idea"),
        "a deliberate reopen outranks the child closes"
    );
    assert_eq!(
        entries
            .get(8)
            .and_then(RowFacts::of)
            .and_then(|f| f.status().as_str()),
        Some("done"),
        "a naive child close postdating the reopen re-closes"
    );
    assert_eq!(
        entries
            .get(10)
            .and_then(RowFacts::of)
            .and_then(|f| f.status().as_str()),
        Some("idea"),
        "a child filed after the reopen never re-arms the close"
    );
}

#[test]
fn mutate_rows_retries_when_a_row_lands_between_read_and_publish() {
    // First acceptance line: a concurrent writer lands
    // between the cycle's read and publish; the loop conflicts, re-reads,
    // and both rows persist.
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    seed_rows(&graph, &[]).unwrap();
    let mut apply_runs = 0usize;
    let outcome = mutate_rows(&graph, Duration::from_secs(5), None, None, |rows| {
        apply_runs += 1;
        if apply_runs == 1 {
            // The concurrent idea: a fresh-base whole publish of a row
            // this cycle's snapshot does not hold.
            let base = base_version(&graph).unwrap();
            let mut foreign = read_rows(&graph).unwrap();
            foreign.push(json!({"id": "x-fresh", "title": "landed mid-cycle"}));
            locked_mutate(
                &graph,
                MutateInput {
                    entries: foreign,
                    canonical_path: None,
                    base_version: base,
                    plan_rungs: None,
                },
                Duration::from_secs(5),
            )
            .unwrap();
        }
        rows.push(json!({"id": "x-mine", "title": "mine"}));
        Ok(true)
    })
    .unwrap();
    assert!(outcome.is_some(), "the cycle landed on its second attempt");
    assert_eq!(apply_runs, 2, "apply ran once per attempt, exactly twice");
    // The stale base is refused before the plan, not only at the commit.
    let stale = MutateInput {
        entries: read_rows(&graph).unwrap(),
        canonical_path: None,
        base_version: "an older version".into(),
        plan_rungs: None,
    };
    assert!(matches!(
        prepare_mutate(&graph, stale, true, None),
        Err(StoreError::Conflict)
    ));
    let ids: Vec<String> = read_rows(&graph)
        .unwrap()
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    assert!(ids.contains(&"x-fresh".to_string()), "ids: {ids:?}");
    assert!(ids.contains(&"x-mine".to_string()), "ids: {ids:?}");
}

#[test]
fn the_whole_graph_seam_refuses_a_child_past_the_epic_cap() {
    // A 16th-child write through locked_mutate is refused, the version
    // is unchanged, and the same
    // child aimed at a fresh epic lands.
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let mut rows = vec![json!({"id": "e-1", "slug": "e-1", "title": "the full epic",
                                   "type": "epic", "status": "in_progress",
                                   "priority": "p1", "domain": "code"})];
    for i in 1..=15 {
        rows.push(
            json!({"id": format!("c-{i:02}"), "slug": format!("c-{i:02}"),
                             "title": format!("child {i}"), "type": "feature",
                             "status": "idea", "priority": "p2", "domain": "code",
                             "parent": "e-1"}),
        );
    }
    seed_rows(&graph, &rows).unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[backlog]\nepic_max_open_children = 15\n",
    )
    .unwrap();
    let before = crate::backlog::version(&graph).unwrap();
    let pre = read_rows(&graph).unwrap();
    let mut entries = pre.clone();
    entries.push(json!({"id": "c-16", "slug": "c-16", "title": "child 16",
                            "type": "feature", "status": "idea", "priority": "p2",
                            "domain": "code", "parent": "e-1"}));
    let error = locked_mutate(
        &graph,
        MutateInput {
            entries,
            canonical_path: None,
            base_version: base_version(&graph).unwrap(),
            plan_rungs: None,
        },
        Duration::from_secs(5),
    )
    .unwrap_err();
    let StoreError::Invalid(message) = error else {
        panic!("want Invalid, got {error:?}");
    };
    assert!(message.contains("epic cap: refusing to add"), "{message}");
    assert!(
        message.contains("backlog.epic_max_open_children"),
        "{message}"
    );
    assert_eq!(
        crate::backlog::version(&graph).unwrap(),
        before,
        "version unchanged"
    );
    // The same child under a fresh epic lands.
    let pre = read_rows(&graph).unwrap();
    let mut entries = pre.clone();
    entries.push(json!({"id": "e-2", "slug": "e-2", "title": "the new epic",
                            "type": "epic", "status": "idea", "priority": "p2",
                            "domain": "code"}));
    entries.push(json!({"id": "c-16", "slug": "c-16", "title": "child 16",
                            "type": "feature", "status": "idea", "priority": "p2",
                            "domain": "code", "parent": "e-2"}));
    locked_mutate(
        &graph,
        MutateInput {
            entries,
            canonical_path: None,
            base_version: base_version(&graph).unwrap(),
            plan_rungs: None,
        },
        Duration::from_secs(5),
    )
    .unwrap();
    let rows = read_rows(&graph).unwrap();
    assert!(
        rows.iter().any(|r| RowFacts::id_of(r) == Some("c-16")),
        "the child landed under the fresh epic"
    );
}

#[test]
fn settle_prunes_rewires_and_holds_blocked_by_edges() {
    let entries = vec![
        json!({"id": "ab-1", "blocked_by": ["ab-done"]}),
        json!({"id": "ab-done", "completed_at": "2026-09-01T00:00:00Z"}),
        json!({"id": "ab-2", "blocked_by": ["ab-old"]}),
        json!({"id": "ab-old", "superseded_by": "ab-new"}),
        json!({"id": "ab-new"}),
        json!({"id": "ab-3", "blocked_by": ["ab-old2"]}),
        json!({"id": "ab-old2", "superseded_by": "ab-done2"}),
        json!({"id": "ab-done2", "completed_at": "2026-09-01T00:00:00Z"}),
        json!({"id": "ab-4", "blocked_by": ["ab-def"]}),
        json!({"id": "ab-def", "deferred_at": "2026-08-01T00:00:00Z"}),
        // A record-less superseded row is itself closed: never settled.
        json!({"id": "ab-9", "superseded_by": "ab-new", "blocked_by": ["ab-done"]}),
    ];
    let (entries, receipts, _) = settle_blocked_by_edges(entries);
    let by_id = index_by_id(&entries);
    let edge = |id: &str| {
        by_id
            .get(id)
            .map(|e| e.get("blocked_by").cloned())
            .unwrap_or(None)
    };
    assert_eq!(edge("ab-1"), Some(json!([])));
    assert_eq!(edge("ab-2"), Some(json!(["ab-new"])));
    assert_eq!(edge("ab-3"), Some(json!([])));
    assert_eq!(edge("ab-4"), Some(json!(["ab-def"])));
    // ab-9 is closed (superseded, no record): its edge is untouched.
    assert_eq!(edge("ab-9"), Some(json!(["ab-done"])));
    let kinds: Vec<&str> = receipts
        .iter()
        .filter_map(|r| r.get("kind").and_then(Value::as_str))
        .collect();
    assert_eq!(
        kinds,
        vec![
            "blocked_by_pruned",
            "blocked_by_rewired",
            "blocked_by_pruned",
            "blocked_by_held",
        ]
    );
    let pruned2 = receipts
        .iter()
        .find(|r| r.get("blocker").and_then(Value::as_str) == Some("ab-old2"))
        .unwrap();
    assert!(pruned2["reason"]
        .as_str()
        .unwrap()
        .contains("superseded by ab-done2"));
}

#[test]
fn an_epic_with_unchanged_blocked_children_keeps_one_status_across_both_derivations() {
    let status_of = |rows: &[Value], at: usize| {
        rows.get(at)
            .and_then(RowFacts::of)
            .and_then(|f| f.status().as_str().map(str::to_string))
    };
    let mut rows = vec![
        json!({"id": "epic", "type": "epic", "parent": null}),
        json!({"id": "blocker", "parent": null, "status": "idea"}),
        json!({"id": "kid", "parent": "epic", "status": "blocked",
               "blocked_by": ["blocker"]}),
        json!({"id": "done-kid", "parent": "epic",
               "completed_at": "2026-01-01T00:00:00+00:00"}),
    ];
    recompute_statuses_with_plan_rungs(&mut rows, None);
    let without_rungs = (status_of(&rows, 0), status_of(&rows, 2));
    recompute_statuses_with_plan_rungs(&mut rows, Some(&BTreeMap::new()));
    let with_rungs = (status_of(&rows, 0), status_of(&rows, 2));
    recompute_statuses_with_plan_rungs(&mut rows, None);
    let again = (status_of(&rows, 0), status_of(&rows, 2));
    assert_eq!(without_rungs, with_rungs, "the two derivations disagree");
    assert_eq!(
        with_rungs, again,
        "the status moved on a pass that changed nothing"
    );
    assert_eq!(without_rungs.1.as_deref(), Some("blocked"));

    // Once the blocker is done, the rung derivation releases the leaf.
    *rows.get_mut(1).unwrap() = json!({"id": "blocker", "parent": null,
                                       "completed_at": "2026-01-01T00:00:00+00:00"});
    recompute_statuses_with_plan_rungs(&mut rows, Some(&BTreeMap::new()));
    assert_eq!(status_of(&rows, 2).as_deref(), Some("idea"));
}

/// A daemon sweep's id view answers rows out of the shared Arc, never a
/// copy. A repeated id answers its last row, and an empty id is not
/// indexed, as the watchdog map did; the old pr_nudge map held empty ids.
#[test]
fn rows_by_id_answers_from_the_shared_rows() {
    let rows = std::sync::Arc::new(vec![
        json!({"id": "x-a", "status": "ready"}),
        json!({"id": "", "status": "ready"}),
        json!({"id": "x-a", "status": "done"}),
        json!("not a row"),
    ]);
    let view = RowsById::new(rows.clone());
    assert!(std::ptr::eq(view.get("x-a").unwrap(), rows.get(2).unwrap()));
    assert!(view.get("").is_none());
    assert!(view.get("x-missing").is_none());
    assert_eq!(std::sync::Arc::strong_count(&rows), 2);
}
