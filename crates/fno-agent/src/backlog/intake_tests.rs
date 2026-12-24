use super::*;

#[test]
fn title_ladder_prefers_frontmatter_then_h1_then_slug() {
    let dir = std::env::temp_dir().join("intake_rs_tests");
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("01-remove-the-wheel.md");
    std::fs::write(
        &p,
        "---\ntitle: Doc Title\n---\n\n# Heading Title\n\nbody\n",
    )
    .unwrap();
    assert_eq!(derive_title(&p, None), "Doc Title");
    std::fs::write(&p, "---\n---\n\n# Heading Title\n\nbody\n").unwrap();
    assert_eq!(derive_title(&p, None), "Heading Title");
    std::fs::write(&p, "body only\n").unwrap();
    assert_eq!(derive_title(&p, None), "Remove The Wheel");
    assert_eq!(derive_title(&p, Some("Override")), "Override");
    let _ = std::fs::remove_file(&p);
}

#[test]
fn collect_depends_prefers_blocked_by_and_names_the_legacy_key() {
    let dir = std::env::temp_dir().join("intake_rs_tests2");
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("both-keys.md");
    std::fs::write(
        &p,
        "---\nblocked_by:\n  - ab-33333333\ndepends_on:\n  - ab-44444444\n---\n",
    )
    .unwrap();
    let (values, plan_dir) = collect_frontmatter_depends(&p.display().to_string());
    assert_eq!(values, vec!["ab-33333333".to_string()]);
    assert_eq!(plan_dir, PathBuf::from(&dir));
    let _ = std::fs::remove_file(&p);
}

#[test]
#[allow(clippy::indexing_slicing)]
fn intake_vision_fit_paths() {
    // AC4 both paths through one injected-spawn harness: a visioned
    // parent grades mission_fit, a node with no vision home skips with
    // no spawn at all.
    let dir = tempfile::tempdir().unwrap();
    let vision = dir.path().join("vision.md");
    std::fs::write(&vision, "ship the idea-to-PR toolchain").unwrap();
    let entries = vec![
        serde_json::json!({
            "id": "e-vi",
            "slug": "slug-e-vi",
            "title": "the visioned epic",
            "vision_path": "vision.md",
            "parent": Value::Null,
        }),
        serde_json::json!({
            "id": "x-vi",
            "slug": "slug-x-vi",
            "title": "the visioned child",
            "type": "feature",
            "parent": "e-vi",
        }),
        serde_json::json!({
            "id": "x-vo",
            "slug": "slug-x-vo",
            "title": "the orphan child",
            "type": "feature",
            "parent": Value::Null,
        }),
    ];
    let seen = std::cell::Cell::new(0u32);
    let spawn = |_: &str, _: &str, _: &Path, _: u64, _: &crate::reader_route::ReaderRoute| {
        seen.set(seen.get() + 1);
        Ok((0, "VERDICT: pass".to_string(), String::new()))
    };
    let lenses = (
        String::new(),
        crate::blueprint_judge::JUDGE_DIMENSIONS
            .iter()
            .map(|d| (d.to_string(), "grade it".to_string()))
            .collect(),
    );

    // Happy path: the visioned child grades through the filter.
    let row = crate::blueprint_judge::vision_fit_row(
        "the child text",
        Some("x-vi"),
        &entries,
        dir.path(),
        &lenses,
        &spawn,
        600,
    );
    let row = row.expect("visioned child grades");
    assert_eq!(row["dimension"], "mission_fit");
    assert_eq!(row["verdict"], "pass");
    assert_eq!(seen.get(), 1, "exactly one spawn for the graded node");

    // Skip path: the orphan node finds no vision source, no spawn.
    let row = crate::blueprint_judge::vision_fit_row(
        "the orphan text",
        Some("x-vo"),
        &entries,
        dir.path(),
        &lenses,
        &spawn,
        600,
    );
    assert!(row.is_none());
    assert_eq!(seen.get(), 1, "the skip path spawns nothing");
}

#[test]
fn the_plan_filename_reads_a_sequential_id_in_sequential_mode_only() {
    use super::plan_filename_node_id_in;
    let seq = Some("t");
    // Sequential mode reads the configured prefix's digit tails.
    assert_eq!(
        plan_filename_node_id_in("plans/rust-node-id-readers-t-15.md", &[], seq),
        Some("t-15".to_string())
    );
    // Hex mode refuses the same basename.
    assert_eq!(
        plan_filename_node_id_in("plans/rust-node-id-readers-t-15.md", &[], None),
        None
    );
    // Hex ids still read in a sequential project.
    assert_eq!(
        plan_filename_node_id_in("plans/rust-node-id-readers-x-ffff.md", &[], seq),
        Some("x-ffff".to_string())
    );
    // Another prefix's token and a zero lead stay prose.
    assert_eq!(
        plan_filename_node_id_in("plans/rust-node-id-readers-u-9.md", &[], seq),
        None
    );
    assert_eq!(
        plan_filename_node_id_in("plans/rust-node-id-readers-t-07.md", &[], seq),
        None
    );
}

const SCOPED: &str = "status: ready\ncreated: 2026-12-21\ndifficulty: low\naudience: internal\nwhy: the goal behind the ask\ndone_means: the node carries the facts\n";

fn prepared(dir: &Path, frontmatter: &str, entries: &[Value]) -> Result<IntakeOutcome, String> {
    let plan = dir.join("scope-facts.md");
    std::fs::write(&plan, format!("---\n{frontmatter}---\n\n# Scope facts\n")).unwrap();
    let plan = plan.display().to_string();
    prepare_intake(
        &plan,
        entries,
        None,
        None,
        None,
        &[],
        None,
        Some("fno"),
        None,
    )
}

#[test]
fn a_mint_needs_every_scope_fact_and_carries_them() {
    let _lock = crate::claims::test_env_lock();
    let dir = tempfile::tempdir().unwrap();
    for (line, named) in [
        ("audience: internal\n", "--audience"),
        ("why: the goal behind the ask\n", "--why"),
        ("done_means: the node carries the facts\n", "--done-means"),
        (
            "audience: internal\nwhy: the goal behind the ask\n",
            "--why",
        ),
    ] {
        assert!(SCOPED.contains(line), "{line}");
        let refusal = prepared(dir.path(), &SCOPED.replace(line, ""), &[])
            .err()
            .unwrap_or_else(|| panic!("a plan without `{line}` must refuse"));
        assert!(refusal.contains(named), "{refusal}");
        assert!(refusal.contains("the plan's frontmatter"), "{refusal}");
    }
    for frontmatter in [
        SCOPED.to_string(),
        SCOPED.replace("done_means:", "done-means:"),
    ] {
        let Ok(IntakeOutcome::Ready { spec }) = prepared(dir.path(), &frontmatter, &[]) else {
            panic!("a scoped plan must mint: {frontmatter}");
        };
        let mut row = json!({});
        spec.scope.stage(&mut row);
        assert_eq!(
            row,
            json!({
                "audience": "internal",
                "why": "the goal behind the ask",
                "done_means": "the node carries the facts",
            })
        );
    }
}

#[test]
fn a_claim_that_lands_ready_needs_a_scoped_node() {
    let _lock = crate::claims::test_env_lock();
    let dir = tempfile::tempdir().unwrap();
    let mut rows = vec![json!({
        "id": "x-aaaa1111",
        "title": "filed with a coarse audience",
        "status": "idea",
        "project": "fno",
        "cwd": "/repo",
        "audience": "customers",
        "why": "the goal the node was filed with",
    })];
    let bare =
        "status: ready\ncreated: 2026-12-21\ndifficulty: low\nclaims: x-aaaa1111\n".to_string();

    let refusal = prepared(dir.path(), &bare, &rows)
        .err()
        .expect("an unscoped node must not land ready");
    assert!(
        refusal.contains("fno backlog update x-aaaa1111"),
        "{refusal}"
    );
    let design = bare.replace("status: ready", "status: design");
    assert!(
        prepared(dir.path(), &design, &rows).is_ok(),
        "a design plan does not make its node ready"
    );

    let scoped = format!("{SCOPED}claims: x-aaaa1111\n");
    let Ok(IntakeOutcome::Claim { id, spec, .. }) = prepared(dir.path(), &scoped, &rows) else {
        panic!("a scoped plan must bind its node");
    };
    apply_claim_in_place(&mut rows, &id, &spec.plan_path, &spec, None);
    let stored = Value::Array(rows);
    let at = |pointer: &str| stored.pointer(pointer).and_then(Value::as_str);
    assert_eq!(at("/0/done_means"), Some("the node carries the facts"));
    assert_eq!(at("/0/audience"), Some("internal"));
    assert_eq!(at("/0/audience_history/0/from"), Some("customers"));
    // The node's own goal stands; the plan only fills gaps.
    assert_eq!(at("/0/why"), Some("the goal the node was filed with"));
}
