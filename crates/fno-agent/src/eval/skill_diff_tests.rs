use super::*;

fn ev(ty: &str, data: Value) -> Value {
    json!({"type": ty, "data": data})
}

fn rc(run_id: &str, top: &str, fails: i64) -> Value {
    ev(
        "skill_eval_run_complete",
        json!({"run_id": run_id, "skill_id": "fno:blueprint",
                   "failure_ranking": [{"dimension": top, "fail_count": fails}]}),
    )
}

fn finding(run_id: &str, verdict: &str) -> Value {
    ev(
        "skill_eval_finding",
        json!({"run_id": run_id, "skill_id": "fno:blueprint", "dimension": "collision_free",
                   "verdict": verdict, "corpus_item_id": format!("{run_id}-item")}),
    )
}

fn proposed(run_id: &str, pr: i64) -> Value {
    ev(
        "skill_diff_proposed",
        json!({"run_id": run_id, "skill_id": "fno:blueprint", "pr_number": pr,
                   "branch": format!("skill-diff-{run_id}"), "cited_finding_ids": [],
                   "added_lines": 1, "removed_lines": 0}),
    )
}

fn hunk(cites: &[&str]) -> Hunk {
    Hunk {
        file: "skills/blueprint/SKILL.md".into(),
        old_text: String::new(),
        new_text: "x".into(),
        cited_finding_ids: cites.iter().map(|s| s.to_string()).collect(),
        rationale: String::new(),
    }
}

fn dry_tick_deps<'a>(events: Vec<Value>, level: &str) -> TickDeps<'a> {
    TickDeps {
        events,
        paused: false,
        level: level.into(),
        skill_files: vec![],
        blob_hash: "aaa".into(),
        synthesize: Box::new(|prompt| {
            assert!(prompt.contains("OBSERVED failures"));
            Err("not called".into())
        }),
        open_pr: Box::new(|_| panic!("no PR at report level")),
        file_node: Box::new(|_, _, _| panic!("no node at report level")),
        lines: Vec::new(),
    }
}

#[test]
fn tick_local_maxima_files_the_node_and_emits_once() {
    let events = vec![
        rc("r1", "collision_free", 1),
        rc("r2", "collision_free", 1),
        rc("r3", "collision_free", 1),
        finding("r3", "fail"),
        proposed("r1", 1),
        proposed("r2", 2),
    ];
    let mut deps = dry_tick_deps(events, "assisted");
    deps.file_node = Box::new(|_, _, _| Some("fno-dead".into()));
    assert_eq!(tick_core(&mut deps, &[], "blueprint", "fno:blueprint"), 0);
    assert!(deps.lines[0].starts_with("no-diff-helps r3 (local_maxima, node=fno-dead)"));
}

#[test]
fn tick_redaction_refusal_is_terminal_not_transient() {
    let mut deps = dry_tick_deps(
        vec![rc("r1", "collision_free", 1), finding("r1", "fail")],
        "assisted",
    );
    deps.synthesize = Box::new(|_| {
        Ok(Proposal {
            verdict: "propose_pr".into(),
            hunks: vec![hunk(&["s1"])],
            justification: None,
            no_diff_reason: None,
        })
    });
    deps.open_pr = Box::new(|_| {
        Err(OpenError::Redaction(
            "redaction guard refused open: ['internal/']".into(),
        ))
    });
    assert_eq!(tick_core(&mut deps, &[], "blueprint", "fno:blueprint"), 0);
    assert!(deps.lines[0].starts_with("no-diff-helps r1 (redaction refused:"));
}
