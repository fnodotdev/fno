use super::*;

#[test]
fn a_first_turn_mention_never_outranks_the_worktree_or_ledger_binding() {
    let some = |n: &str| Some(n.to_string());
    assert_eq!(
        resolve_row_node(some("x-aaaa"), true, || None, || some("x-bbbb")),
        some("x-bbbb")
    );
    assert_eq!(
        resolve_row_node(some("x-aaaa"), true, || some("x-cccc"), || some("x-bbbb")),
        some("x-cccc")
    );
    assert_eq!(
        resolve_row_node(some("x-aaaa"), true, || None, || None),
        some("x-aaaa")
    );
    assert_eq!(
        resolve_row_node(
            some("x-aaaa"),
            false,
            || panic!("worktree read"),
            || panic!("ledger read")
        ),
        some("x-aaaa")
    );
    assert_eq!(
        resolve_row_node(None, false, || None, || some("x-bbbb")),
        some("x-bbbb")
    );
}

// The fleet fold starts from fno's registry: a live claude spine row
// lists with an EMPTY vendor view (AC11), and a vendor row with no
// spine row is named vendor-only, never dropped silently (AC12).
#[test]
fn fleet_rows_start_from_the_registry_and_name_vendor_only_rows() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let spaces_backup = std::env::var_os("FNO_SPACES_DIR");
    std::env::set_var(
        "FNO_SPACES_DIR",
        std::env::temp_dir().join("worked-fleet-hermetic"),
    );
    let mut live = crate::state::RegistryEntry::default();
    live.harness = Some("claude".into());
    live.name = "quill".into();
    live.harness_session_id = Some("9a1b2c3d-0000-0000-0000-000000000000".into());
    live.status = crate::AgentStatus::Live;
    let empty_vendor = RawAgents {
        rows: Vec::new(),
        warnings: Vec::new(),
    };
    let (rows, warnings) = fleet_rows_from(empty_vendor, Some(&[live.clone()]), false);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].row_id, "9a1b2c3d-0000-0000-0000-000000000000");
    assert_eq!(rows[0].name, "quill");
    assert_eq!(rows[0].state, "working");
    assert!(warnings.is_empty(), "{warnings:?}");

    // A vendor row with no spine row is listed with a vendor-only
    // warning; the spine row stays.
    let stray_vendor = RawAgents {
        rows: vec![serde_json::json!({
            "sessionId": "0badf00d-0000-0000-0000-000000000000",
            "name": "stray",
            "state": "working"
        })],
        warnings: Vec::new(),
    };
    let (rows, warnings) = fleet_rows_from(stray_vendor, Some(&[live]), false);
    assert_eq!(rows.len(), 2);
    let stray = rows
        .iter()
        .find(|r| r.row_id == "0badf00d-0000-0000-0000-000000000000")
        .expect("stray vendor row listed");
    assert_eq!(stray.name, "stray");
    assert_eq!(stray.state, "working");
    assert!(
        warnings
            .iter()
            .any(|w| { w.contains("vendor-only") && w.contains("0badf00d") }),
        "{warnings:?}"
    );

    // An unread registry falls back to the vendor view: the row lists
    // with no vendor-only warning, because the vendor IS the read.
    let again = RawAgents {
        rows: vec![serde_json::json!({
            "sessionId": "0badf00d-0000-0000-0000-000000000000",
            "name": "stray",
            "state": "working"
        })],
        warnings: Vec::new(),
    };
    let (rows, warnings) = fleet_rows_from(again, None, false);
    assert_eq!(rows.len(), 1);
    assert!(!warnings.iter().any(|w| w.contains("vendor-only")));

    // A promoted lead is never a node worker, on either harness leg, even
    // when its row names the node it dispatched.
    let mut lead = crate::state::RegistryEntry::default();
    lead.harness = Some("claude".into());
    lead.name = "wren".into();
    lead.harness_session_id = Some("aa2f99d7-0000-0000-0000-000000000000".into());
    lead.status = crate::AgentStatus::Live;
    lead.node = Some("n-dispatched".into());
    lead.role_level = Some(2);
    let mut codex_lead = lead.clone();
    codex_lead.harness = Some("codex".into());
    codex_lead.name = "rook".into();
    codex_lead.harness_session_id = Some("01a10e75-0000-0000-0000-000000000000".into());
    // A launch-window lead: its vendor row has no session id yet but sits
    // in a node worktree, the shape the unmeasurable fold would admit.
    let tree = std::env::temp_dir().join(format!("worked-lead-tree-{}", std::process::id()));
    std::fs::create_dir_all(tree.join(".fno")).unwrap();
    std::fs::write(tree.join(".git"), "gitdir: elsewhere\n").unwrap();
    std::fs::write(
        tree.join(".fno").join("target-state.md"),
        "graph_node_id: n-dispatched\n",
    )
    .unwrap();
    let mut window_lead = lead.clone();
    window_lead.name = "kestrel".into();
    window_lead.harness_session_id = None;
    let vendor_lead = RawAgents {
        rows: vec![
            serde_json::json!({
                "sessionId": "aa2f99d7-0000-0000-0000-000000000000",
                "name": "wren",
                "state": "working"
            }),
            serde_json::json!({
                "name": "kestrel",
                "cwd": tree.to_string_lossy(),
                "state": "working"
            }),
        ],
        warnings: Vec::new(),
    };
    let (rows, warnings) =
        fleet_rows_from(vendor_lead, Some(&[lead, codex_lead, window_lead]), false);
    let _ = std::fs::remove_dir_all(&tree);
    assert!(
        !warnings.iter().any(|w| w.contains("node=n-dispatched")),
        "{warnings:?}"
    );
    assert!(
        rows.is_empty(),
        "{:?}",
        rows.iter().map(|r| &r.name).collect::<Vec<_>>()
    );
    assert!(
        !warnings.iter().any(|w| w.contains("vendor-only")),
        "{warnings:?}"
    );
    match spaces_backup {
        Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
        None => std::env::remove_var("FNO_SPACES_DIR"),
    }
}

// An unattributable no-sid row is unmeasurable liveness, never a refusal:
// the skip's summary warns advisory-classified so the roster reading
// stays consulted. Blocking-classified, one stuck no-provenance pane
// blanked the unplanned queue.
#[test]
fn an_unattributable_no_sid_row_skips_advisory_never_blocks() {
    let mut ghost = crate::state::RegistryEntry::default();
    ghost.harness = Some("codex".into());
    ghost.name = "vault-codex".into();
    ghost.status = crate::AgentStatus::Live;
    let empty_vendor = RawAgents {
        rows: Vec::new(),
        warnings: Vec::new(),
    };
    let (rows, warnings) = fleet_rows_from(empty_vendor, Some(&[ghost]), false);
    assert!(rows.is_empty());
    let summary = warnings
        .iter()
        .find(|w| w.contains("non-claude row(s) carried no session id"))
        .expect("the skip is named");
    assert!(summary.starts_with(ADVISORY), "{summary}");

    // The claude-leg twin: a vendor row with no session id skips the
    // same way.
    let headless = RawAgents {
        rows: vec![serde_json::json!({
            "name": "headless",
            "state": "working",
            "cwd": "/tmp/nowhere"
        })],
        warnings: Vec::new(),
    };
    let (rows, warnings) = fleet_rows_from(headless, None, false);
    assert!(rows.is_empty());
    let summary = warnings
        .iter()
        .find(|w| w.contains("row(s) carried no session id"))
        .expect("the skip is named");
    assert!(summary.starts_with(ADVISORY), "{summary}");
}
