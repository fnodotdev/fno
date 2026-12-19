use super::*;

#[test]
fn an_explicit_cap_over_the_ceiling_refuses() {
    let default = Some((4, "the default 4"));
    let flag = resolve_effective_cap(&MaxChildren::Unset, Some(25), default, None).unwrap_err();
    assert_eq!(flag.exit_code, 1);
    assert!(
        flag.message.contains("--max-prs asks for 25 PRs"),
        "{}",
        flag.message
    );
    assert!(
        flag.message.contains("ceiling 4 (the default 4)"),
        "{}",
        flag.message
    );
    assert!(
        flag.message.contains("config.blueprint.max_prs_per_epic"),
        "{}",
        flag.message
    );
    let mc =
        resolve_effective_cap(&MaxChildren::Value(6), None, default, Some("d.md")).unwrap_err();
    assert!(
        mc.message.contains("max_children=6 (from d.md) asks for 6"),
        "{}",
        mc.message
    );
    // A project ceiling of 6 lets the same caps through.
    let six = Some((6, "config.blueprint.max_prs_per_epic = 6"));
    assert_eq!(
        resolve_effective_cap(&MaxChildren::Value(6), None, six, None)
            .unwrap()
            .0,
        6
    );
    assert_eq!(
        resolve_effective_cap(&MaxChildren::Unset, Some(6), six, None)
            .unwrap()
            .0,
        6
    );
}

#[test]
fn validate_refuses_overflow_dup_undeclared_and_cycles() {
    let spec = serde_json::json!([
        {"slug": "a", "title": "A"},
        {"slug": "b", "title": "B"},
    ]);
    assert_eq!(
        validate_groups(&spec, Some(1), Some("--max-prs 1"), None)
            .unwrap_err()
            .exit_code,
        1
    );
    let dup = serde_json::json!([
        {"slug": "a", "title": "A"},
        {"slug": "a", "title": "A2"},
    ]);
    assert!(validate_groups(&dup, None, None, None).is_err());
    let undeclared = serde_json::json!([
        {"slug": "a", "title": "A", "blocked_by_groups": ["ghost"]},
    ]);
    assert!(validate_groups(&undeclared, None, None, None).is_err());
    let contract_no_blocker = serde_json::json!([
        {"slug": "a", "title": "A", "dep": "contract"},
    ]);
    assert!(validate_groups(&contract_no_blocker, None, None, None).is_err());
    let cycle = serde_json::json!([
        {"slug": "a", "title": "A", "blocked_by_groups": ["b"]},
        {"slug": "b", "title": "B", "blocked_by_groups": ["a"]},
    ]);
    assert_eq!(
        validate_groups(&cycle, None, None, None)
            .unwrap_err()
            .exit_code,
        2
    );
    let adopt_clash = serde_json::json!([
        {"slug": "a", "title": "A", "adopt": ["x-aaaa"]},
        {"slug": "b", "title": "B", "adopt": ["x-aaaa"]},
    ]);
    assert!(validate_groups(&adopt_clash, None, None, None).is_err());
    let ok = serde_json::json!([
        {"slug": "a", "title": "A"},
        {"slug": "b", "title": "B", "blocked_by_groups": ["a"]},
    ]);
    assert_eq!(validate_groups(&ok, None, None, None).unwrap().len(), 2);
}

#[test]
fn slice_carries_waves_and_drops_out_of_slice_blockers() {
    let strategy = serde_json::json!({
        "execution_mode": "sequential",
        "waves": [
            {"wave": 1, "mode": "parallel", "difficulty": "low", "tasks": ["t1", "t2"]},
            {"wave": 2, "mode": "sequential", "difficulty": "high", "tasks": ["t3"]},
        ],
        "tasks": [
            {"id": "t1", "title": "One", "surface": ["a.py"], "verify": "v1",
             "acceptance": ["ac1"], "blocked_by": [], "blocked_by_declared": false},
            {"id": "t2", "title": "Two", "surface": [], "verify": "",
             "acceptance": [], "blocked_by": ["t3"], "blocked_by_declared": true},
            {"id": "t3", "title": "Three", "surface": [], "verify": "",
             "acceptance": [], "blocked_by": [], "blocked_by_declared": false},
        ],
    });
    let (block, why) = epic_wave_slice(Some(&strategy), "1");
    assert!(why.is_none());
    assert!(block.contains("wave: 1"));
    assert!(!block.contains("wave: 2"));
    assert!(block.contains("'t2'"));
    // t3 ships in a sibling child; within this slice t2 is unblocked.
    assert!(block.contains("blocked_by: []"));
    // No wave in range names the reason instead of a block.
    let (empty, why) = epic_wave_slice(Some(&strategy), "9");
    assert!(empty.is_empty());
    assert!(why.unwrap().contains("no wave in range"));
}

#[test]
fn dead_owner_refusal_covers_deferred_and_superseded() {
    let deferred = serde_json::json!({"id": "ab-1", "deferred_at": "2026-01-01"});
    assert_eq!(
        refuse_dead_owner(&deferred, "group 'x'").unwrap().exit_code,
        2
    );
    let superseded = serde_json::json!({"id": "ab-1", "superseded_by": "ab-2"});
    let err = refuse_dead_owner(&superseded, "group 'x'").unwrap();
    assert!(err.message.contains("unsupersede"));
    assert!(refuse_dead_owner(&serde_json::json!({"id": "ab-1"}), "g").is_none());
    assert!(refuse_dead_owner(
        &serde_json::json!({"id": "ab-1", "completed_at": "2026-01-01"}),
        "g"
    )
    .is_none());
}

/// AC4-HP + AC4-ERR: the scaffold carries the consolidation block in the
/// ## Gate records body section (frontmatter stays scalar), and the
/// stub comment survives verbatim so validate-plan's refusal still fires.
#[test]
fn scaffold_writes_gate_records_and_keeps_the_stub_marker() {
    let group = NormalizedGroup {
        slug: "g1".into(),
        title: "Group one".into(),
        waves: "1".into(),
        blocked_by_groups: vec![],
        project: None,
        cwd: None,
        dep: String::new(),
        stub_against: None,
        needs_think: false,
        adopt: vec![],
    };
    let body = scaffold_separate_plan(
        &group,
        "x-epic",
        "\"d.md\"",
        "`d.md`",
        "",
        &[],
        Some("2026-11-10"),
        None,
    );
    let fm = &body[..body.find("\n---\n").unwrap()];
    assert!(!fm.contains("consolidation"), "{fm}");
    let records = body.find("## Gate records").unwrap();
    assert!(records > body.find("## Why (from epic)").unwrap());
    assert!(body[records..].contains("outcome: proceed_alone"), "{body}");
    assert!(
        body.contains("Consolidation: run the step 2d gate"),
        "stub marker must survive: {body}"
    );
}
