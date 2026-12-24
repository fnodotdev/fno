use super::*;

#[test]
fn successor_rebind_updates_identity_and_preserves_other_bytes() {
    for legacy in ["codex_thread_id", "claude_session_id"] {
        let (harness, other) = if legacy == "codex_thread_id" {
            ("codex", "claude_session_id")
        } else {
            ("claude", "codex_thread_id")
        };
        let input = format!("---\nharness: {harness}\n{other}: null\nfno_id: run\nsession_id: run\nharness_session_id: old\n{legacy}: old\nowner_pid: 1\nowner_started_at: before\n---\ntarget_claim_holder: \"target-session:old\"\nplan_path: untouched");
        let out =
            rebind_manifest_content_for_successor(&input, "old", "new", legacy, Some(2), "after")
                .unwrap();
        assert_eq!(out, format!("---\nharness: {harness}\n{other}: null\nfno_id: run\nsession_id: run\nharness_session_id: new\n{legacy}: new\nowner_pid: 2\nowner_started_at: after\n---\ntarget_claim_holder: \"target-session:new\"\nplan_path: untouched"));
        let identity = crate::manifest_lookup::parse_manifest_identity(&out);
        assert!(identity.matches("new"));
        assert!(!identity.matches("old"));
        assert!(
            rebind_manifest_content_for_successor(&out, "old", "third", legacy, None, "later")
                .is_none()
        );
    }
    let cross = "---\nharness: claude\nharness_session_id: old\nclaude_session_id: old\ncodex_thread_id: null\n---\n";
    for input in [
        cross.to_string(),
        cross.replace("codex_thread_id: null\n", ""),
    ] {
        let out = rebind_manifest_content_for_successor(
            &input,
            "old",
            "new",
            "codex_thread_id",
            None,
            "after",
        )
        .unwrap();
        // No durable pid: the field never keeps a dead predecessor's number.
        assert!(out.contains("owner_pid: null\n"), "{out}");
        let identity = crate::manifest_lookup::parse_manifest_identity(&out);
        assert_eq!(identity.harness, "codex");
        assert_eq!(identity.codex_thread_id, "new");
        assert!(identity.matches("new"));
        assert!(!identity.matches("old"));
    }
}

#[test]
fn last_progress_line_reads_last_marker_missing_file_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("progress.txt");
    std::fs::write(&path, "begin: a\n\nbegin: b\n").unwrap();
    assert_eq!(last_progress_line(&path), Some("begin: b".to_string()));
    let missing = dir.path().join("absent.txt");
    assert_eq!(last_progress_line(&missing), None);
}

#[test]
fn a_handover_row_joins_by_name_and_own_session() {
    let named = RegistryEntry {
        name: "t-w".into(),
        harness_session_id: Some("sid-1".into()),
        ..Default::default()
    };
    let other = RegistryEntry {
        name: "lead-x".into(),
        harness_session_id: Some("sid-2".into()),
        ..Default::default()
    };
    let entries = vec![named, other];
    assert!(handover_row_is_ours(&entries, "t-w", Some("sid-1")));
    assert!(!handover_row_is_ours(&entries, "t-w", Some("sid-2")));
    assert!(!handover_row_is_ours(&entries, "t-w", None));
    assert!(!handover_row_is_ours(&entries, "absent", Some("sid-1")));
    // A store adopt names its row after the bare session handle and the
    // dispatch name rides the title: the label arm answers to it, and a
    // foreign session under the same title still refuses.
    let adopted = RegistryEntry {
        name: "43763bf2".into(),
        harness_title: Some("t-w".into()),
        harness_session_id: Some("sid-1".into()),
        ..Default::default()
    };
    assert!(handover_row_is_ours(&[adopted], "t-w", Some("sid-1")));
    let foreign = RegistryEntry {
        name: "9fcfd332".into(),
        harness_title: Some("t-w".into()),
        harness_session_id: Some("sid-2".into()),
        ..Default::default()
    };
    assert!(!handover_row_is_ours(&[foreign], "t-w", Some("sid-1")));
    // An old label kept as an alias resolves the same way.
    let renamed = RegistryEntry {
        name: "renamed-w".into(),
        aliases: vec!["t-w".into()],
        harness_session_id: Some("sid-1".into()),
        ..Default::default()
    };
    assert!(handover_row_is_ours(&[renamed], "t-w", Some("sid-1")));
    // A worker whose session id does not resolve joins by its own pid.
    let pinned = RegistryEntry {
        name: "t-w".into(),
        pid: Some(8709),
        ..Default::default()
    };
    assert!(handover_row_pid_is_ours(
        &[pinned.clone()],
        "t-w",
        Some(8709)
    ));
    assert!(!handover_row_pid_is_ours(&[pinned.clone()], "t-w", Some(1)));
    assert!(!handover_row_pid_is_ours(&[pinned.clone()], "t-w", None));
    assert!(!handover_row_pid_is_ours(&[pinned], "absent", Some(8709)));
}

#[test]
fn an_unresolved_bg_row_joins_by_job_id_prefix_of_own_session() {
    let sid = "1caf1b3a-5844-4d0c-a10b-31884314b621";
    let spawning = RegistryEntry {
        name: "t-w".into(),
        short_id: "1caf1b3a".into(),
        ..Default::default()
    };
    assert!(handover_row_is_ours(&[spawning.clone()], "t-w", Some(sid)));
    // The label still has to answer to the worker's name.
    assert!(!handover_row_is_ours(
        &[spawning.clone()],
        "other",
        Some(sid)
    ));
    // Another session's job id is no proof.
    assert!(!handover_row_is_ours(
        &[spawning],
        "t-w",
        Some("9fcfd332-0000-0000-0000-000000000000")
    ));
    // A resolved id that differs refuses even when the job id would match.
    let resolved_elsewhere = RegistryEntry {
        name: "t-w".into(),
        short_id: "1caf1b3a".into(),
        harness_session_id: Some("ffffffff-0000-0000-0000-000000000000".into()),
        ..Default::default()
    };
    assert!(!handover_row_is_ours(
        &[resolved_elsewhere],
        "t-w",
        Some(sid)
    ));
    // A short or empty job id proves nothing.
    let short = RegistryEntry {
        name: "t-w".into(),
        short_id: "1caf".into(),
        ..Default::default()
    };
    assert!(!handover_row_is_ours(&[short], "t-w", Some(sid)));
    let empty = RegistryEntry {
        name: "t-w".into(),
        ..Default::default()
    };
    assert!(!handover_row_is_ours(&[empty], "t-w", Some(sid)));
}

#[test]
fn parent_check_reads_the_graph_row_parent_field() {
    let row = json!({"id": "x-child1", "parent": "x-parent0"});
    assert!(row_names_requester_as_child("x-parent0", Some(&row)));
    assert!(!row_names_requester_as_child("x-other2", Some(&row)));
    assert!(!row_names_requester_as_child("x-parent0", None));
    let orphan = json!({"id": "x-child1"});
    assert!(!row_names_requester_as_child("x-parent0", Some(&orphan)));
}

#[test]
fn child_rebind_swaps_node_lines_and_keeps_everything_else() {
    let manifest = "---\nfno_id: f\ninput: \"x-parent0\"\nplan_path: \"/plans/p.md\"\ncreated_at: '2026-10-28T00:00:00Z'\n---\n# Target Session State\n\ntarget_claim_key: \"node:x-parent0\"\ntarget_claim_holder: \"target-session:s-old\"\ntarget_claim_ttl: \"2h\"\ngraph_node_id: x-parent0\n";
    let out = rebind_manifest_content_for_child(manifest, "x-child1", "target-session:s-new");
    assert!(out.contains("input: \"x-child1\""), "{out}");
    assert!(out.contains("plan_path: \"\""), "{out}");
    assert!(out.contains("graph_node_id: x-child1"), "{out}");
    assert!(out.contains("target_claim_key: \"node:x-child1\""), "{out}");
    assert!(
        out.contains("target_claim_holder: \"target-session:s-new\""),
        "{out}"
    );
    assert!(
        !out.contains("target_claim_ttl:"),
        "the dropped ttl falls back to the gate default: {out}"
    );
    assert!(out.contains("fno_id: f"), "{out}");
    assert!(out.contains("created_at"), "{out}");
    assert!(
        !out.contains("/plans/p.md"),
        "the parent plan binding must drop: {out}"
    );
    assert!(!out.contains("x-parent0"), "{out}");
}

#[test]
fn a_redirected_session_row_rebinds_to_the_started_node() {
    let mine = RegistryEntry {
        name: "t-w".into(),
        harness_session_id: Some("sid-1".into()),
        node: Some("x-first".into()),
        ..Default::default()
    };
    let other = RegistryEntry {
        name: "lead-x".into(),
        harness_session_id: Some("sid-2".into()),
        node: Some("x-lead".into()),
        ..Default::default()
    };
    let mut reg = crate::state::Registry {
        entries: vec![mine, other],
        ..Default::default()
    };
    let claimed = |reg: &crate::state::Registry, sid: &str| {
        crate::hook::worktree_relocation_allow::claimed_node(reg, sid)
    };
    assert!(rebind_row(&mut reg, "sid-1", "x-second"));
    // The hook's own read now names the new node, and only this row moved.
    assert_eq!(claimed(&reg, "sid-1").as_deref(), Some("x-second"));
    assert_eq!(claimed(&reg, "sid-2").as_deref(), Some("x-lead"));
    assert_eq!(reg.entries.first().and_then(|e| e.node_basis.clone()), None);
    // A re-run is a no-op, and a session with no row writes nothing.
    assert!(!rebind_row(&mut reg, "sid-1", "x-second"));
    assert!(!rebind_row(&mut reg, "sid-absent", "x-second"));
}

#[test]
fn resume_receipt_distinguishes_run_from_harness_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("target-state.md");
    std::fs::write(&path, "harness_session_id: thread\nsession_id: run\n").unwrap();
    assert_eq!(
        manifest_identity(&path),
        format!(
            "manifest={}  session_id=run  harness_session_id=thread",
            path.display()
        )
    );
}

/// Init turns size S into `no_external`, and the stop gate then skips outside
/// reviews. So only a typed size goes through, never the node's own.
#[test]
fn init_gets_a_typed_size_and_never_the_nodes_own() {
    let argv = |typed: &[&str]| {
        let typed: Vec<String> = typed.iter().map(|t| t.to_string()).collect();
        let args = parse_args(&typed).unwrap_or_else(|f| panic!("{}", f.message));
        init_args(&args.node, &args, Some("plan.md"), Some("m"))
    };
    let bare = argv(&["x-aaaa", "--no-merge", "--steps"]);
    let want = [
        "--input",
        "x-aaaa",
        "--plan-path",
        "plan.md",
        "--model",
        "m",
        "--no-merge",
        "--steps",
    ];
    assert_eq!(bare, want);
    let sized = argv(&["x-aaaa", "--size", "S"]);
    assert!(sized.windows(2).any(|w| w == ["--size", "S"]), "{sized:?}");
}
