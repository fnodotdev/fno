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
