use super::*;

fn strategy(yaml: &str) -> ReadyStrategy {
    let raw = crate::plan_doc::brief::parse_execution_strategy(yaml).unwrap();
    from_raw(&raw, None)
}

const THREE_WAVES: &str = "waves:\n  - {wave: 1, tasks: ['1.1', '1.2']}\n  - {wave: 2, tasks: ['2.1']}\n  - {wave: 3, tasks: ['3.1']}\ntasks:\n  - {id: '1.1'}\n  - {id: '1.2'}\n  - {id: '2.1'}\n  - {id: '3.1', blocked_by: ['1.1']}\n";

#[test]
fn edgeless_waves_barrier_and_a_declared_edge_floats_its_task() {
    let s = strategy(THREE_WAVES);
    assert_eq!(ready_tasks(&s, &[], &[]), vec!["1.1", "1.2"]);
    // 3.1 declares only 1.1, so it floats past the open 1.2 and 2.1.
    let done = vec!["1.1".to_string()];
    assert_eq!(ready_tasks(&s, &done, &[]), vec!["1.2", "3.1"]);
    let payload = ready_payload(&s, done, vec!["1.2".into()], vec![], None);
    assert_eq!(payload["ready"], json!(["3.1"]));
    assert_eq!(payload["blocked_on"], json!({"2.1": ["1.2"]}));
}

#[test]
fn overlap_serializes_in_wave_order_and_cannot_pass_an_earlier_wave() {
    let yaml = "waves:\n  - {wave: 1, tasks: ['1.1']}\n  - {wave: 2, mode: parallel, tasks: ['2.1', '2.2', '2.3']}\ntasks:\n  - {id: '1.1', surface: ['a.rs']}\n  - {id: '2.1', surface: ['x.rs']}\n  - {id: '2.2', surface: ['x.rs']}\n  - {id: '2.3'}\n";
    let mut s = strategy(yaml);
    apply_partition_edges(&mut s, "");
    assert_eq!(s.blocked_by["2.2"], vec!["1.1", "2.1"]);
    // An unevaluated task waits on every evaluated sibling plus wave 1.
    assert_eq!(s.blocked_by["2.3"], vec!["1.1", "2.1", "2.2"]);
    assert_eq!(ready_tasks(&s, &["1.1".into()], &[]), vec!["2.1"]);
}

#[test]
fn band_splits_the_pull_highest_first() {
    let yaml = "waves:\n  - {wave: 1, difficulty: high, tasks: ['1.1']}\n  - {wave: 2, difficulty: low, tasks: ['2.1']}\ntasks:\n  - {id: '1.1', blocked_by: []}\n  - {id: '2.1', blocked_by: []}\n";
    let s = strategy(yaml);
    let p = ready_payload(&s, vec![], vec![], vec![], Some("medium"));
    assert_eq!(p["ready"], json!(["2.1"]));
    assert_eq!(p["above_band"], json!(["1.1"]));
    assert_eq!(p["bands"], json!({"1.1": "high", "2.1": "low"}));
}

#[test]
fn state_rows_and_prose_targets_parse() {
    let state = "- [x] 1.1: a\n- [x] 02b: b\n- [ ] 3.1: c\n- [x] nope: d\n";
    assert_eq!(completed_from_state(state), vec!["1.1", "02b"]);
    let plan = "### Task 1.1\n**Files:**\n- Modify: `src/a.rs`\n- b.rs\n**Steps:**\n- c.rs\n### Task 1.10\n";
    assert_eq!(prose_targets(plan, "1.1"), vec!["src/a.rs", "b.rs"]);
}

#[test]
fn outcome_vocabulary_is_closed() {
    assert_eq!(settle_status("SUCCESS"), Some("done"));
    assert_eq!(settle_status("DONE_WITH_CONCERNS"), Some("done"));
    assert_eq!(settle_status("BLOCKED"), Some("pending"));
    assert_eq!(settle_status(""), None);
    assert_eq!(settle_status("success"), None);
}

#[test]
fn manifest_walk_stops_at_the_repo_root() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(
        dir.path().join(".fno/target-state.md"),
        "graph_node_id: x-stranger\n",
    )
    .unwrap();
    let repo = dir.path().join("repo/sub");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(dir.path().join("repo/.git")).unwrap();
    assert_eq!(manifest_node(&repo), "");
    std::fs::create_dir_all(dir.path().join("repo/.fno")).unwrap();
    std::fs::write(
        dir.path().join("repo/.fno/target-state.md"),
        "graph_node_id: \"x-mine\"\n",
    )
    .unwrap();
    assert_eq!(manifest_node(&repo), "x-mine");
}

#[test]
fn product_md_staleness_and_constraints_section() {
    assert!(product_md_stale("short"));
    assert!(!product_md_stale(&"a".repeat(300)));
    assert!(product_md_stale(&format!(
        "{}{}",
        "[TODO]".repeat(20),
        "a".repeat(200)
    )));
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.yaml");
    std::fs::write(&settings, "project:\n  constraints:\n    - \"solo founder\"\n    - no new deps\n  vision: x\n    - not this\n").unwrap();
    assert_eq!(
        constraints_section(&[dir.path().join("absent.yaml"), settings]),
        "\n## Project Constraints\n\n- solo founder\n- no new deps"
    );
}

#[test]
fn wave_start_preserves_execution_state_and_replaces_only_frontmatter_position() {
    let original = "---\nplan: example.md\ncurrent_wave: 1\n---\n# Tasks\n- [x] 1.1: complete\n";
    let updated = stamp_state_wave(original, 2);
    assert_eq!(
        updated,
        "---\nplan: example.md\ncurrent_wave: 2\n---\n# Tasks\n- [x] 1.1: complete\n"
    );
    assert_eq!(stamp_state_wave(&updated, 2), updated);
    assert_eq!(
        stamp_state_wave("# Tasks\n", 1),
        "---\ncurrent_wave: 1\n---\n# Tasks\n"
    );
}
