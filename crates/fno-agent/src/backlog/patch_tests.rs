use super::*;
use crate::graph_store::CANONICAL_FIELD_ORDER;
use std::io::Write;

fn write_graph(entries: &[Value]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("graph.json");
    crate::graph_store::seed_rows(&path, entries).expect("seed graph.db");
    (dir, path)
}

/// A plan file whose frontmatter carries `status` (or none).
fn plan_file(dir: &tempfile::TempDir, name: &str, status: Option<&str>) -> String {
    let path = dir.path().join(name);
    let mut f = std::fs::File::create(&path).expect("create plan");
    let fm = match status {
        Some(s) => format!("status: {s}\n"),
        None => String::new(),
    };
    write!(f, "---\n{fm}---\n\n# plan\n").expect("write plan");
    path.to_string_lossy().to_string()
}

fn node(id: &str, extra: Value) -> Value {
    let mut base = serde_json::json!({
        "id": id,
        "slug": format!("slug-{id}"),
        "title": id,
        "status": "idea",
        "priority": "p2",
        "type": "feature",
    });
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        for (k, v) in extra {
            base.insert(k.clone(), v.clone());
        }
    }
    base
}

fn req(node: &str, status: Option<&str>, sets: &[(&str, &str)]) -> PatchRequest {
    PatchRequest {
        node: node.to_string(),
        status: status.map(str::to_string),
        leave: None,
        sets: sets
            .iter()
            .map(|(f, v)| (f.to_string(), v.to_string()))
            .collect(),
    }
}

fn refusal_of(graph: &Path, req: &PatchRequest) -> String {
    match apply(graph, req) {
        Err(e) => {
            assert_eq!(
                e.exit, 2,
                "expected a refusal, got exit {}: {}",
                e.exit, e.message
            );
            e.message
        }
        Ok(receipt) => panic!("expected a refusal, got {receipt:?}"),
    }
}

// AC1-ERR
#[test]
fn status_idea_on_a_node_whose_plan_reads_ready_refuses_naming_plan_path() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan_file(&dir, "ready-plan.md", Some("ready"));
    let victim = node(
        "x-bbbb",
        serde_json::json!({ "superseded_by": "x-aaaa", "plan_path": plan }),
    );
    let replacer = node("x-aaaa", serde_json::json!({ "supersedes": ["x-bbbb"] }));
    let (_d, graph) = write_graph(&[replacer, victim]);
    let before = graph_store::base_version(&graph).unwrap();
    let message = refusal_of(&graph, &req("x-bbbb", Some("idea"), &[]));
    assert!(message.contains("plan_path"), "{message}");
    assert!(message.contains("plan_path=null"), "{message}");
    assert_eq!(graph_store::base_version(&graph).unwrap(), before);
}

// AC4-HP: every stored field maps to exactly one policy.
#[test]
fn the_field_policy_covers_every_canonical_and_model_key_exactly_once() {
    let mut seen = std::collections::BTreeSet::new();
    for (name, _) in FIELD_POLICY {
        assert!(seen.insert(*name), "duplicate policy for {name}");
    }
    for name in CANONICAL_FIELD_ORDER {
        assert!(seen.contains(name), "no policy for canonical field {name}");
    }
    for name in [
        "locked_by",
        "locked_by_harness",
        "locked_by_harness_session",
        "locked_at",
    ] {
        assert!(seen.contains(name), "no policy for claim key {name}");
    }
    for name in MODEL_EXTRA_KEYS {
        assert!(seen.contains(name), "no policy for model key {name}");
    }
    for name in [
        "source",
        "source_kind",
        "source_project",
        "source_session_id",
        "source_harness",
        "source_cwd",
        "source_model",
        "source_effort",
        "source_parent_session",
        "source_team",
        "source_node_id",
        "source_plan_path",
        "source_inbox_msg",
        "spawned_by_session",
        "spawned_by_harness",
        "spawned_by_cwd",
        "request_origin",
        "origin_evidence",
    ] {
        assert!(seen.contains(name), "no policy for provenance key {name}");
    }
    // And nothing beyond the union plus the two design-table names that
    // are not stored keys (blocked_reason is derived on read;
    // difficulty lives outside CANONICAL_FIELD_ORDER).
    let mut union = std::collections::BTreeSet::new();
    union.extend(CANONICAL_FIELD_ORDER.iter().copied());
    union.extend(MODEL_EXTRA_KEYS.iter().copied());
    union.insert("blocked_reason");
    union.insert("difficulty");
    for name in seen {
        assert!(union.contains(name), "policy for unknown field {name}");
    }
}

// AC3-ERR
#[test]
fn derived_and_owned_fields_refuse_naming_their_owner() {
    let (_d, graph) = write_graph(&[node("x-1", json!({}))]);
    let status = refusal_of(&graph, &req("x-1", None, &[("status", "done")]));
    assert!(status.contains("--status"), "{status}");
    let before = graph_store::base_version(&graph).unwrap();
    for (field, remedy) in [
        ("done_means", "done_means"),
        ("audience", "audience"),
        ("why", "why"),
        ("context", "details"),
    ] {
        let message = refusal_of(&graph, &req("x-1", None, &[(field, "green")]));
        assert!(message.contains("Omit --set"), "{message}");
        assert!(
            message.contains(&format!("fno backlog update x-1 '{remedy}=<text>'")),
            "{message}"
        );
    }
    assert_eq!(graph_store::base_version(&graph).unwrap(), before);
    let children = refusal_of(&graph, &req("x-1", None, &[("children", "[]")]));
    assert!(children.contains("parent=<id>"), "{children}");
    let completed = refusal_of(&graph, &req("x-1", None, &[("completed_at", "2026-09-13")]));
    assert!(completed.contains("fno backlog done"), "{completed}");
}

// AC7-HP (door half)
#[test]
fn status_deferred_clears_the_lock_and_needs_a_reason() {
    let victim = node(
        "x-3",
        serde_json::json!({ "status": "ready", "locked_by": "sess-1", "locked_at": "2026-01-01T00:00:00+00:00" }),
    );
    let (_d, graph) = write_graph(&[victim]);
    let message = refusal_of(&graph, &req("x-3", Some("deferred"), &[]));
    assert!(message.contains("deferred_reason"), "{message}");
    let receipt = apply(
        &graph,
        &req(
            "x-3",
            Some("deferred"),
            &[("deferred_reason", "waiting on x")],
        ),
    )
    .expect("applied");
    assert_eq!(receipt.status.to, "deferred");
    let rows = crate::graph_store::read_rows(&graph).unwrap();
    let row = rows.iter().find(|e| field_eq(e, "id", "x-3")).unwrap();
    // Canonical store form: a cleared field is absent or null, never stale.
    assert!(row.get("locked_by").map_or(true, Value::is_null));
    assert!(row.get("locked_at").map_or(true, Value::is_null));
    assert!(row.get("deferred_at").and_then(Value::as_str).is_some());
    let (author, _) = crate::claims::resolve_identity();
    assert_eq!(
        row.get("deferred_by").and_then(Value::as_str),
        author.as_deref()
    );
    let mut leave = req("x-3", None, &[]);
    leave.leave = Some("deferred".into());
    apply(&graph, &leave).expect("undeferred");
    let rows = crate::graph_store::read_rows(&graph).unwrap();
    let row = rows.iter().find(|e| field_eq(e, "id", "x-3")).unwrap();
    assert!(row.get("deferred_by").map_or(true, Value::is_null));
}

// AC12-EDGE: contention across every attempt exhausts the retries and
// refuses without a partial write. Deterministic via the lock: a holder
// keeps `<graph>.lock` past every retry deadline, so all three attempts
// time out and the exhaustion arm fires.
#[test]
fn a_graph_that_keeps_changing_refuses_after_three_attempts() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let plan = plan_file(&dir, "ready-plan.md", Some("ready"));
    let target = node(
        "x-1",
        json!({
            "plan_path": plan,
            "deferred_at": "2026-01-01T00:00:00+00:00",
            "deferred_reason": "waiting",
            "status": "deferred",
            // The row is scoped so plan() passes and the test exercises
            // the commit-cycle lock, not the scoping gate.
            "audience": "internal",
            "done_means": "the merge check reads the acceptance",
        }),
    );
    graph_store::seed_rows(&graph, &[target]).expect("seed graph.db");
    // Hold the store's own lock well past three 100ms deadlines.
    let holder = {
        let graph = graph.clone();
        std::thread::spawn(move || {
            let lock = graph_store::BoundedLock::acquire(&graph, Duration::from_secs(10))
                .expect("test lock");
            std::thread::sleep(Duration::from_millis(1500));
            drop(lock);
        })
    };
    std::thread::sleep(Duration::from_millis(50));
    let result = apply_with_timeout(
        &graph,
        &req("x-1", Some("ready"), &[]),
        Duration::from_millis(100),
    );
    holder.join().expect("holder finished");
    match result {
        Err(e) => {
            assert_eq!(e.exit, 2);
            assert!(e.message.contains("stayed busy"), "{e:?}");
        }
        Ok(receipt) => panic!("expected contention refusal, got {receipt:?}"),
    }
}

// The scoping gate: the move to ready refuses an unscoped node, naming
// the stage and the flag that supplies the missing fact; a scoped node
// lands; an already-ready stored row takes a field write ungated.
#[test]
fn the_move_to_ready_refuses_a_node_without_done_means() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan_file(&dir, "ready-plan.md", Some("ready"));
    let victim = node(
        "x-s1",
        json!({
            "plan_path": plan,
            "audience": "internal",
        }),
    );
    let (_d, graph) = write_graph(&[victim]);
    let message = refusal_of(&graph, &req("x-s1", Some("ready"), &[]));
    assert!(message.contains("done-means"), "{message}");
    assert!(message.contains("the move to ready"), "{message}");
    assert!(message.contains("done_means=<text>"), "{message}");
}

// A container rolls up to ready from its children, so an ordinary field
// write on an epic with a ready child lands ungated.
#[test]
fn a_container_with_a_ready_child_takes_a_field_write_ungated() {
    let epic = node("x-e1", json!({ "audience": "internal" }));
    let dir = tempfile::tempdir().unwrap();
    let plan = plan_file(&dir, "ready-plan.md", Some("ready"));
    let child = node(
        "x-c1",
        json!({
            "plan_path": plan,
            "parent": "x-e1",
            "audience": "internal",
            "done_means": "the merge check reads the acceptance",
        }),
    );
    let (_d, graph) = write_graph(&[epic, child]);
    let receipt = apply(&graph, &req("x-e1", None, &[("priority", "p1")]))
        .expect("an epic with a ready child takes a field write ungated");
    assert_eq!(receipt.status.to, "ready");
}

#[test]
fn the_move_to_ready_refuses_a_coarse_customers_audience_without_persona() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan_file(&dir, "ready-plan.md", Some("ready"));
    let victim = node(
        "x-s2",
        json!({
            "plan_path": plan,
            "audience": "customers",
            "done_means": "the merge check reads the acceptance",
            // An absolute project id names its own persona directory.
            "project": dir.path(),
        }),
    );
    std::fs::write(dir.path().join("solo-operator.md"), "persona").unwrap();
    let (_d, graph) = write_graph(&[victim]);
    let message = refusal_of(&graph, &req("x-s2", Some("ready"), &[]));
    assert!(message.contains("customer:<persona>"), "{message}");
    assert!(message.contains("the move to ready"), "{message}");
}

#[test]
fn a_scoped_node_moves_to_ready_and_a_ready_row_writes_ungated() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan_file(&dir, "ready-plan.md", Some("ready"));
    let scoped = node(
        "x-s3",
        json!({
            "plan_path": plan,
            "audience": "customer:solo-operator",
            "done_means": "the merge check reads the acceptance",
        }),
    );
    let (_d, graph) = write_graph(&[scoped]);
    let receipt = apply(&graph, &req("x-s3", Some("ready"), &[])).expect("scoped move lands");
    assert_eq!(receipt.status.to, "ready");
    apply(&graph, &req("x-s3", None, &[("details", "a note")]))
        .expect("an already-ready row takes a field write ungated");
}

#[test]
fn a_defer_reason_that_says_the_work_is_resolved_is_refused_unless_the_kind_names_the_wait() {
    for reason in [
        "already fixed on main",
        "Duplicate of x-1",
        "moot now",
        "premise void",
        "done in PR 9",
    ] {
        let message = resolved_reason_refusal("x-4", reason, None).expect(reason);
        assert!(
            message.contains("fno backlog update x-4 --status done"),
            "{message}"
        );
    }
    assert!(resolved_reason_refusal("x-4", "waits for the x-2 PR", None).is_none());
    assert!(resolved_reason_refusal("x-4", "stale >60d, drained by maintain", None).is_none());
    assert!(resolved_reason_refusal("x-4", "blocked until x-2 is done", Some("blocked")).is_none());
    assert!(resolved_reason_refusal("x-4", "premise void", Some("retracted")).is_none());
    assert!(resolved_reason_refusal("x-4", "undone", None).is_none());
    let breaker = "auto-failure: 3 consecutive failed drains (last: duplicate lock, done twice)";
    assert!(resolved_reason_refusal("x-4", breaker, None).is_none());
}

#[test]
fn wave_projection_accepts_only_positive_integer_or_clear() {
    assert_eq!(
        coerce("node", "current_wave", Kind::PositiveInteger, "2").unwrap(),
        serde_json::json!(2)
    );
    assert_eq!(
        coerce("node", "current_wave", Kind::PositiveInteger, "null").unwrap(),
        Value::Null
    );
    for invalid in ["0", "-1", "1.5", "unknown"] {
        assert!(coerce("node", "current_wave", Kind::PositiveInteger, invalid).is_err());
    }
}

#[test]
fn deferral_uses_session_identity_for_guard_and_authorship() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _vendor_guards: Vec<_> = crate::claims::AMBIENT_IDENTITY_NAMES
        .iter()
        .map(|key| crate::claims::EnvVarGuard::set(key, ""))
        .collect();
    let _harness = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "codex");
    let _session = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", "worker");
    for (holder, refuse) in [("worker", true), ("lead", false)] {
        let mut row = node(
            "x-aaaa",
            json!({"locked_by":holder, "deferred_reason":"waiting"}),
        );
        let result = stamp_deferred(&mut row, "x-aaaa", &mut Vec::new());
        if refuse {
            assert!(result
                .unwrap_err()
                .message
                .contains("may not defer the node it holds"));
            assert!(row.get("deferred_at").is_none());
        } else {
            result.unwrap();
            assert_eq!(row.get("deferred_by"), Some(&json!("worker")));
        }
    }
}

/// The door's scoped plan stores what a plan over every row stores, for a park,
/// both ways of leaving one, and a plain field.
#[test]
fn a_scoped_patch_stores_the_same_rows_as_the_whole_graph_recompute() {
    use super::write_scope::tests::{stored, World};
    let world = World::new();
    let whole = world.graph("whole");
    let scoped = world.graph("scoped");
    let leave = |node: &str, direction: &str| PatchRequest {
        leave: Some(direction.to_string()),
        ..req(node, None, &[])
    };
    let steps = [
        req(
            "x-000a",
            Some("deferred"),
            &[("deferred_reason", "waits on a vendor")],
        ),
        leave("x-000a", "deferred"),
        leave("x-000e", "superseded"),
        req("x-000b", None, &[("size", "S")]),
    ];
    for step in &steps {
        let before = stored(&scoped);
        let (base_version, snapshot) = graph_store::read_snapshot(&whole).unwrap();
        let planned = plan(snapshot.rows, None, step).unwrap();
        let input = MutateInput {
            entries: planned.working,
            canonical_path: None,
            base_version,
            plan_rungs: Some(planned.rungs),
        };
        graph_store::locked_mutate(&whole, input, DEFAULT_LOCK_TIMEOUT).unwrap();
        let ask = write_scope::ScopeAsk {
            node: &step.node,
            ..Default::default()
        };
        assert!(write_scope::read_scoped(&scoped, &ask).unwrap().is_some());
        apply(&scoped, step).unwrap();
        let clean = |graph: &Path| {
            let mut rows = stored(graph);
            for row in &mut rows {
                row.as_object_mut().unwrap().remove("deferred_at");
            }
            rows
        };
        assert_ne!(stored(&scoped), before, "{step:?}: the write landed");
        assert_eq!(clean(&scoped), clean(&whole), "{step:?}");
    }
}
