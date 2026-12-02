use super::*;
use serde_json::json;

fn seed(id: &str, parent: Option<&str>) -> Value {
    let mut row = json!({"id": id});
    if let Some(p) = parent {
        row["parent"] = json!(p);
    }
    row
}

#[test]
fn the_sweep_closes_ready_epics_to_a_fixpoint() {
    let mut entries = vec![
        seed("x-mission", None as Option<&str>),
        seed("x-epic", Some("x-mission")),
        json!({"id": "x-cccc", "parent": "x-epic", "status": "done", "completed_at": "2026-10-01T00:00:00Z"}),
    ];
    let closed = sweep_close_done_epics(&mut entries, &Default::default());
    assert_eq!(closed, vec!["x-epic".to_string(), "x-mission".to_string()]);
    assert_eq!(entries[0]["status"], "done");
    let note = entries[0]["completion_note"].as_str().unwrap_or_default();
    assert!(note.contains("all children complete"), "{note}");
}

#[test]
fn a_plan_plus_pr_parent_with_an_unmet_promise_holds_the_rollup() {
    // The multi-slice shape: plan expected_url_count 4, one slice PR merged
    // on the parent itself, every child done. has_own_plan_work reads
    // false (the PR clears it), so only the pre-lock rollup hold keeps
    // the parent open; without it the epic sweep closed a 4-slice node
    // on its one child's close.
    let mut entries = vec![
        json!({
            "id": "x-multi", "plan_path": "plans/multi-slice.md",
            "pr_number": 3606, "status": "in_progress",
        }),
        json!({
            "id": "x-slice2", "parent": "x-multi", "status": "done",
            "completed_at": "2026-10-01T00:00:00Z",
        }),
    ];
    assert!(
        strandable_epic_ids(&entries).contains("x-multi"),
        "the plan+PR parent is a rollup candidate: its own hold is cleared"
    );
    let verdict = |outcome, reason: &str| super::super::promise::PromiseVerdict {
        outcome,
        reason: (!reason.is_empty()).then(|| reason.to_string()),
        warning: None,
    };
    let held: super::super::promise::RollupVerdicts = [(
        "x-multi".to_string(),
        verdict(
            super::super::promise::PromiseOutcome::Unmet,
            "promised 4 ships; only 1 merged",
        ),
    )]
    .into();
    assert_eq!(
        sweep_close_done_epics(&mut entries, &held),
        Vec::<String>::new()
    );
    assert!(entries[0].get("completed_at").is_none());
    assert_eq!(entries[0]["status"], "in_progress");
}

#[test]
fn a_surface_match_or_a_shared_pr_holds_and_a_bare_number_never_binds() {
    // The owner PR touched the child's declared surface but never named
    // it: the child holds and the report names the owner PR.
    let mut entries = vec![
        json!({"id": "x-owner", "pr_number": 9}),
        json!({
            "id": "x-carried",
            "contained_in": "x-owner",
            "containment_surfaces": ["scripts/ci/check-file-budget.sh"]
        }),
    ];
    let files = vec!["scripts/ci/check-file-budget.sh".to_string()];
    let ev = CascadeEvidence {
        changed_files: &files,
        named_ids: &[],
    };
    let out = cascade_close_contained(
        &mut entries,
        "x-owner",
        Some("2026-10-01T00:00:00Z"),
        Some(&ev),
    );
    assert!(out.closed.is_empty(), "{out:?}");
    assert_eq!(
        out.held,
        vec![("x-carried".to_string(), "x-owner".to_string(), 9)]
    );
    assert!(entries
        .get(1)
        .and_then(|e| e.pointer("/completed_at"))
        .is_none_or(Value::is_null));
    // A shared (number, repo) ref holds too: the bind is a hint, not a name.
    let url = "https://github.com/o/r/pull/9";
    let mut entries = vec![
        json!({"id": "x-owner", "pr_number": 9, "pr_url": url}),
        json!({"id": "x-carried", "contained_in": "x-owner", "pr_number": 9, "pr_url": url}),
    ];
    let out = cascade_close_contained(
        &mut entries,
        "x-owner",
        Some("2026-10-01T00:00:00Z"),
        Some(&ev),
    );
    assert!(out.closed.is_empty(), "{out:?}");
    assert_eq!(out.held.len(), 1);
    // PR 12 in two repos: a bare number on either side never binds.
    let owner: BTreeSet<(i64, String)> = [(12, "o/r".to_string())].into();
    assert!(!binds_to_owner_pr(&[(12, None)], &owner));
    let bare_owner: BTreeSet<(i64, String)> = [(12, String::new())].into();
    let child = [(12, Some("https://github.com/o/other/pull/12".to_string()))];
    assert!(!binds_to_owner_pr(&child, &bare_owner));
}

#[test]
fn an_unnamed_child_holds_and_naming_evidence_closes() {
    fn field<'a>(e: &'a Value, k: &str) -> Option<&'a Value> {
        e.get(k)
    }
    fn row_at(entries: &[Value], index: usize) -> &Value {
        entries.iter().nth(index).expect("fixture row")
    }
    let child = |extra: &str, v: Value| {
        let mut row = json!({
            "id": "x-carried",
            "contained_in": "x-owner",
        });
        if !extra.is_empty() {
            row.as_object_mut()
                .expect("row is an object")
                .insert(extra.to_string(), v);
        }
        row
    };
    // No surfaces, no bind, no name: the merge holds the child open and
    // reports it with the owner PR, touching no completion field.
    let mut entries = vec![
        json!({"id": "x-owner", "pr_number": 9}),
        child("", Value::Null),
    ];
    let files = vec!["crates/fno/src/ui/theme.rs".to_string()];
    let ev = CascadeEvidence {
        changed_files: &files,
        named_ids: &[],
    };
    let out = cascade_close_contained(
        &mut entries,
        "x-owner",
        Some("2026-10-01T00:00:00Z"),
        Some(&ev),
    );
    assert!(out.closed.is_empty() && out.released.is_empty());
    assert_eq!(
        out.held,
        vec![("x-carried".to_string(), "x-owner".to_string(), 9)]
    );
    assert!(field(row_at(&entries, 1), "completed_at").is_none());

    // A commit message or the body naming the child closes it.
    let mut entries = vec![
        json!({"id": "x-owner", "pr_number": 9}),
        child("", Value::Null),
    ];
    let named = vec!["x-carried".to_string()];
    let ev = CascadeEvidence {
        changed_files: &files,
        named_ids: &named,
    };
    let out = cascade_close_contained(
        &mut entries,
        "x-owner",
        Some("2026-10-01T00:00:00Z"),
        Some(&ev),
    );
    assert_eq!(out.closed, vec!["x-carried".to_string()]);
    assert!(out.held.is_empty());

    // A declared child with no match, no bind and no name still
    // releases instead of holding: its surfaces prove the PR is not
    // its vehicle at all.
    let mut entries = vec![
        json!({"id": "x-owner", "pr_number": 9}),
        child("containment_surfaces", json!(["docs/guide.md"])),
    ];
    let ev = CascadeEvidence {
        changed_files: &files,
        named_ids: &[],
    };
    let out = cascade_close_contained(
        &mut entries,
        "x-owner",
        Some("2026-10-01T00:00:00Z"),
        Some(&ev),
    );
    assert_eq!(out.released, vec!["x-carried".to_string()]);
    assert!(out.held.is_empty());
    assert!(field(row_at(&entries, 1), "contained_in").is_none());

    // The stranded sweep has no gh evidence, so no name: a bound child
    // holds like an unnamed one.
    let mut entries = vec![
        json!({
            "id": "x-owner", "pr_number": 9,
            "status": "done", "completed_at": "2026-10-01T00:00:00Z",
        }),
        json!({"id": "x-unnamed", "contained_in": "x-owner"}),
        json!({"id": "x-bound", "contained_in": "x-owner", "pr_number": 9}),
    ];
    let out = sweep_close_stranded_contained(&mut entries);
    assert!(out.closed.is_empty(), "{out:?}");
    assert_eq!(out.held.len(), 2);
    assert!(field(row_at(&entries, 1), "completed_at").is_none());
    assert!(field(row_at(&entries, 2), "completed_at").is_none());
}

#[test]
fn the_orphan_sweep_moves_kids_to_the_nearest_live_ancestor() {
    let mut entries = vec![
        seed("x-eeee", None as Option<&str>),
        json!({"id": "x-dddd", "parent": "x-eeee", "status": "done", "completed_at": "2026-10-01T00:00:00Z"}),
        seed("x-cccc", Some("x-dddd")),
    ];
    let moved = sweep_reparent_stranded_orphans(&mut entries);
    assert_eq!(
        moved,
        vec![("x-cccc".to_string(), Some("x-eeee".to_string()))]
    );
    assert_eq!(entries[2]["parent"], "x-eeee");
    assert!(sweep_reparent_stranded_orphans(&mut entries).is_empty());
}
