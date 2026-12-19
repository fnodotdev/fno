use super::*;

fn row(id: &str, extra: Value) -> Value {
    let mut v = json!({"id": id, "status": "in_review"});
    for (k, val) in extra.as_object().unwrap() {
        v[k] = val.clone();
    }
    v
}

#[test]
fn follow_up_binding_reads_scope_delivery_and_adoption_proof() {
    let rows = vec![
        row(
            "x-aaaa",
            json!({"pr_number": 2868, "plan_path": "/p/plan.md"}),
        ),
        row("x-bbbb", json!({})),
    ];
    // Scope is the prose beside the node, modifiers and spellings dropped.
    assert_eq!(
        scope_of(
            "beast mode x-aaaa watch-expiry recovery only",
            "x-aaaa",
            &rows
        ),
        Some("watch-expiry recovery only".into())
    );
    assert_eq!(scope_of("xaaaa", "x-aaaa", &rows), None);
    assert_eq!(scope_of("L --no-merge x-aaaa \"\"", "x-aaaa", &rows), None);
    // A modifier word inside the prose is scope, not a modifier.
    assert_eq!(
        scope_of("x-aaaa clean up roots", "x-aaaa", &rows),
        Some("clean up roots".into())
    );

    // Delivered: a PR is bound and the node is not closed.
    assert!(is_delivered(&rows[0]));
    assert!(!is_delivered(&rows[1]));
    assert!(!is_delivered(&row(
        "x-d0ne",
        json!({"pr_number": 1, "completed_at": "t"})
    )));

    // Adoption needs an OPEN PR whose head is this worktree's branch.
    let open = PrFact {
        state: "OPEN".into(),
        head_ref: "feature/a".into(),
    };
    let merged = PrFact {
        state: "MERGED".into(),
        head_ref: "feature/a".into(),
    };
    assert!(adoption_proven(Some(&open), Some("feature/a")));
    assert!(!adoption_proven(Some(&open), Some("feature/b")));
    assert!(!adoption_proven(Some(&merged), Some("feature/a")));
    assert!(!adoption_proven(None, Some("feature/a")));
    assert!(!adoption_proven(Some(&open), None));

    // Retry dedupe: same parent, source and normalized scope; a set-aside
    // child or a different scope stays distinct.
    let child = row(
        "x-cccc",
        json!({"parent": "x-aaaa", "source_node_id": "x-aaaa",
            "details": "watch-expiry  recovery only"}),
    );
    assert!(is_follow_up_of(
        &child,
        "x-aaaa",
        "watch-expiry recovery only"
    ));
    assert!(!is_follow_up_of(&child, "x-aaaa", "another scope"));
    let shelved = row(
        "x-dddd",
        json!({"parent": "x-aaaa", "source_node_id": "x-aaaa",
            "details": "watch-expiry recovery only", "superseded_by": "x-9"}),
    );
    assert!(!is_follow_up_of(
        &shelved,
        "x-aaaa",
        "watch-expiry recovery only"
    ));

    // The child copies identity fields, never the parent's plan or PR.
    let args = child_args(&rows[0], "watch-expiry recovery only");
    assert_eq!(args.parent.as_deref(), Some("x-aaaa"));
    assert_eq!(args.source_node.as_deref(), Some("x-aaaa"));
    assert_eq!(args.details.as_deref(), Some("watch-expiry recovery only"));
    assert!(args.title.starts_with("Follow-up to x-aaaa: "));
    // A parent with no why still births its child, and a named why carries.
    assert_eq!(args.why.as_deref(), Some("watch-expiry recovery only"));
    let named = row("x-eeee", json!({"why": "keep the fleet busy"}));
    assert_eq!(
        child_args(&named, "some scope").why.as_deref(),
        Some("keep the fleet busy")
    );

    // Source resolution: exactly one confirmed id, else no node.
    let req = |input: &str| Request {
        input: input.into(),
        node: None,
        plan_path: None,
        phase: Phase::Init,
        allow_in_review: false,
    };
    assert_eq!(
        resolve_source(&req("x-aaaa more"), &rows).map(id_of),
        Some("x-aaaa".into())
    );
    assert!(resolve_source(&req("x-aaaa x-bbbb"), &rows).is_none());
    assert!(resolve_source(&req("fix the login bug"), &rows).is_none());

    // The forked remedy names --no-merge only when the parent manifest
    // holds no grant. The grant is read from the bound parent's manifest.
    assert_eq!(
        fork_remedy("x-child", false),
        "fno do target start x-child --no-merge"
    );
    assert_eq!(fork_remedy("x-child", true), "fno do target start x-child");
    let granted = "graph_node_id: x-par\nauto_merge_approved: true\nauto_merge_source: config\n";
    assert!(manifest_grants(granted, "x-par"));
    // A refused or --no-merge parent records approved false and keeps the refusal.
    let refused =
        "graph_node_id: x-par\nauto_merge_approved: false\nauto_merge_source: flag-no-merge\n";
    assert!(!manifest_grants(refused, "x-par"));
    // A manifest bound to another node never grants this parent.
    assert!(!manifest_grants(granted, "x-other"));
    // No manifest fields at all reads as not granted.
    assert!(!manifest_grants("", "x-par"));

    // Exit codes the hook reads.
    let mut r = receipt("forked", "new_child", Some("x-aaaa"));
    assert_eq!(r.exit_code(), 3);
    r.verdict = "refused";
    assert_eq!(r.exit_code(), 1);
    r.verdict = "adopt";
    assert_eq!(r.exit_code(), 0);
}
