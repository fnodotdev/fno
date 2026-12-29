use super::*;

fn row(name: &str, sid: &str, spawned_by: Option<&str>) -> RegistryEntry {
    let mut e = RegistryEntry::default();
    e.name = name.into();
    e.harness_session_id = Some(sid.into());
    e.spawned_by_session = spawned_by.map(String::from);
    e
}

#[test]
fn an_exited_or_dead_child_releases_its_parent() {
    let parent = row("t-x-2-lead", "s-lead", None);
    let mut exited = row("jn-t-x-2-1", "s-j1", Some("s-lead"));
    exited.status = crate::AgentStatus::Exited;
    let mut dead = row("jn-t-x-2-2", "s-j2", Some("s-lead"));
    dead.status = crate::AgentStatus::Busy;
    dead.liveness = Some("dead".into());
    dead.liveness_measured_at = Some(chrono_now_rfc3339());
    let entries = vec![parent.clone(), exited, dead];
    assert!(live_child_of(&parent, &entries).is_none());
}

#[test]
fn an_empty_parent_session_never_matches() {
    let parent = row("t-x-4-lead", "  ", None);
    let mut joiner = row("jn-t-x-4-1", "s-j1", Some("s-lead"));
    joiner.status = crate::AgentStatus::Busy;
    let entries = vec![parent.clone(), joiner];
    assert!(live_child_of(&parent, &entries).is_none());
}

#[test]
fn stamp_writes_child_peer_and_leaves_edgeless_rows_silent() {
    let mut r = crate::state::Registry::default();
    let mut lead = row("lead-x-6", "s-lead", None);
    lead.role_level = Some(1);
    let mut org = row("node-x-demo2-g2", "s-org", Some("s-lead"));
    org.status = crate::AgentStatus::Busy;
    let mut joiner = row("jn-t-x-1-1", "s-j", Some("s-other"));
    joiner.status = crate::AgentStatus::Busy;
    let mut handoff = row("sob-t-x-2-glm", "s-t", Some(" s-other "));
    handoff.status = crate::AgentStatus::Busy;
    let orphan = row("sob-t-x-3-glm", "s-t3", Some("s-gone"));
    let plain = row("solo-x-7", "s-solo", None);
    r.entries = vec![lead, org, joiner, handoff, orphan, plain];
    stamp_lineage_kinds(&mut r);
    let kinds: Vec<Option<&str>> = r
        .entries
        .iter()
        .map(|e| e.lineage_kind.as_deref())
        .collect();
    assert_eq!(
        kinds,
        vec![
            None,
            Some("child"),
            Some("child"),
            Some("peer"),
            Some("peer"),
            None
        ]
    );
}

#[test]
fn stamp_command_codes_reads_the_grammar_and_skips_unparseable_names() {
    // The code is the grammar's own parse, stamped beside the lineage
    // kind. A bare pane or a shell parses to no code and stays
    // unstamped, and a rename re-derives on the next sweep.
    let mut r = crate::state::Registry::default();
    r.entries = vec![
        row("t-x-1-worker", "s-1", None),
        row("bp-x-2-plan", "s-2", None),
        row("kg-t-x-3-glm", "s-3", None),
        row("th-th-x-4", "s-4", None),
        row("shell", "s-5", None),
        row("j-x-cccc-2", "s-6", None),
    ];
    stamp_command_codes(&mut r);
    let codes: Vec<Option<&str>> = r
        .entries
        .iter()
        .map(|e| e.command_code.as_deref())
        .collect();
    assert_eq!(
        codes,
        vec![Some("t"), Some("bp"), Some("t"), Some("th"), None, None]
    );
}

fn chrono_now_rfc3339() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

#[test]
fn birth_event_names_the_parent_with_the_triple() {
    let lineage = Lineage::captured((
        Some(" s-parent ".into()),
        Some("claude".into()),
        Some("/repo".into()),
    ));
    let payload = birth_event(
        "t-x-worker",
        &lineage,
        serde_json::json!({"provider": "codex", "lane": "thread"}),
    );
    assert_eq!(payload["name"], "t-x-worker");
    assert_eq!(payload["spawned_by_session"], "s-parent");
    assert_eq!(payload["spawned_by_harness"], "claude");
    assert_eq!(payload["spawned_by_cwd"], "/repo");
    assert_eq!(payload["provider"], "codex");
    assert_eq!(payload["lane"], "thread");
}

#[test]
fn a_birth_without_a_session_carries_its_reason() {
    let lineage = Lineage::unproven("daemon mint: spawn request carried no parent edge");
    let payload = birth_event("t-x-worker", &lineage, serde_json::json!({}));
    assert!(payload["spawned_by_session"].is_null());
    assert_eq!(
        payload["lineage_reason"],
        "daemon mint: spawn request carried no parent edge"
    );
    let payload = birth_event(
        "t-x-worker",
        &Lineage::captured((None, None, None)),
        serde_json::json!({"provider": "opencode"}),
    );
    assert!(payload["spawned_by_session"].is_null());
    assert_eq!(payload["lineage_reason"], "birth built with no lineage");
    assert_eq!(payload["provider"], "opencode");
}
