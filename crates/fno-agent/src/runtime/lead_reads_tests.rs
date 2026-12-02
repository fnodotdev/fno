use super::*;

/// The goldens were captured from the Python `_render` over this payload.
#[test]
fn the_board_page_matches_the_python_render() {
    let board: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/lead_reads/board.json")).unwrap();
    let golden = |key: &str| match key {
        "board_text_page.out" => {
            include_str!("../../tests/golden/lead_reads/board_text_page.out")
        }
        "board_text_page.err" => {
            include_str!("../../tests/golden/lead_reads/board_text_page.err")
        }
        "max.out" => {
            include_str!("../../tests/golden/lead_reads/board_text_page_max_rows_one.out")
        }
        "max.err" => {
            include_str!("../../tests/golden/lead_reads/board_text_page_max_rows_one.err")
        }
        _ => unreachable!("{key}"),
    };
    let page = render_board(&board, DEFAULT_BOARD_ROWS);
    assert_eq!(
        (page.0.as_str(), page.1.as_str()),
        (golden("board_text_page.out"), golden("board_text_page.err"))
    );
    let page = render_board(&board, 1);
    assert_eq!(
        (page.0.as_str(), page.1.as_str()),
        (golden("max.out"), golden("max.err"))
    );
}

/// The measured 2026-11-03 refusal: a lead stamped `exited` by the sweep
/// while still writing could not resolve its own manifest. A transcript
/// moving inside the attention window outranks the stored terminal word;
/// a quiet transcript or no transcript keeps the veto.
#[test]
fn a_terminal_row_with_a_writing_transcript_still_resolves_its_manifest() {
    let dir = tempfile::TempDir::new().unwrap();
    let sid = "41f999e9-d3ba-41cb-9647-501a0b77551d";
    let row = serde_json::json!({
        "name": "lead", "cwd": "/tmp/x", "created_at": "2026-09-01T00:00:00Z",
        "status": "exited", "harness": "claude", "harness_session_id": sid,
        "role_scope": "x-root",
    });
    let registry = dir.path().join("registry.json");
    crate::registry_store::seed_raw(
        &registry,
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [row],
        })
        .to_string(),
    );
    let root = dir.path().join("space");
    let manifest = root.join("leads/x-root.md");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, "---\nscope: x-root\nshape: pass\n---\n").unwrap();
    let fresh = |_: &str| Some(30);
    let quiet = |_: &str| Some(10_000);
    let resolved = resolve_manifest_path(sid, Some("claude"), Some(&root), &registry, &fresh);
    assert_eq!(resolved.ok().as_deref(), Some(manifest.as_path()));
    let err = resolve_manifest_path(sid, Some("claude"), Some(&root), &registry, &quiet)
        .expect_err("a quiet transcript keeps the stored word's veto");
    assert!(err.contains("terminal state"), "{err}");
    let none = |_: &str| None;
    let err = resolve_manifest_path(sid, Some("claude"), Some(&root), &registry, &none)
        .expect_err("no transcript is no override");
    assert!(err.contains("terminal state"), "{err}");
}
