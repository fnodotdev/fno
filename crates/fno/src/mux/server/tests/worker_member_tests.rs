//! The stored worker-member tests: which member a pane worker's identity
//! lands on when registry rows share its name. Its own module, so the parent
//! stays shrink-only under the file-budget gate.
use super::*;

#[test]
fn record_worker_member_keeps_repeated_names_as_distinct_members() {
    let _s = StoreScratch::new("record-worker-repeated-name");
    let mut core = empty_core();
    core.shells = vec!["/bin/cat".into()];
    let old = core.spawn_pane(24, 80, "/repo").unwrap();
    let new = core.spawn_pane(24, 80, "/repo").unwrap();
    core.session.add_squad(
        7,
        vec!["/repo".into()],
        Some("workers".into()),
        leaf_tab(7, old),
    );
    let mut first = bg_row("reused-name", "/repo", None);
    first.harness = Some("codex".into());
    first.harness_session_id = Some("session-one".into());
    let mut second = first.clone();
    second.harness = Some("claude".into());
    second.harness_session_id = Some("session-two".into());
    core.agents = vec![first, second];

    core.record_worker_member(7, "reused-name", 100, "/repo", Some("session-one"));
    core.record_worker_member(7, "reused-name", old, "/repo", Some("session-two"));

    let members = core.squad_members.get(&7).unwrap();
    assert_eq!(members.len(), 2);
    assert!(members.iter().any(|member| {
        member.harness.as_deref() == Some("codex")
            && member.harness_session_id.as_deref() == Some("session-one")
    }));
    assert!(members.iter().any(|member| {
        member.harness.as_deref() == Some("claude")
            && member.harness_session_id.as_deref() == Some("session-two")
    }));

    // A pane that takes the seat records the seat's own session id, on the
    // seat's member, though it is not the first member of that name.
    core.take_seat(old, new);

    let members = core.squad_members.get(&7).unwrap();
    assert_eq!(members.len(), 2, "{members:?}");
    assert!(members.iter().all(|m| m.harness_session_id.is_some()));
    let seat = ("claude".to_string(), "session-two".to_string());
    assert_eq!(core.worker_session_pane.get(&seat), Some(&new));

    // The seat's row is gone and two others share the name: the stored
    // session id still finds its member.
    for (row, id) in core
        .agents
        .iter_mut()
        .zip(["session-three", "session-four"])
    {
        row.harness_session_id = Some(id.into());
    }
    core.record_worker_member(7, "reused-name", new, "/repo", Some("session-two"));

    let members = core.squad_members.get(&7).unwrap();
    assert_eq!(members.len(), 2, "{members:?}");
}

#[test]
fn record_worker_member_does_not_collapse_ambiguous_registry_names() {
    let _s = StoreScratch::new("record-worker-ambiguous-name");
    let mut core = empty_core();
    core.session.add_squad(
        7,
        vec!["/repo".into()],
        Some("workers".into()),
        leaf_tab(7, 100),
    );
    let first = bg_row("reused-name", "/repo", None);
    let mut second = first.clone();
    second.harness = Some("claude".into());
    second.harness_session_id = Some("session-two".into());
    core.agents = vec![first, second];

    core.record_worker_member(7, "reused-name", 100, "/repo", None);
    core.record_worker_member(7, "reused-name", 101, "/repo", None);

    assert_eq!(core.squad_members.get(&7).map(Vec::len), Some(2));
}

#[test]
fn persist_squad_does_not_copy_one_identity_to_repeated_name_members() {
    let _s = StoreScratch::new("persist-worker-repeated-name");
    let mut core = empty_core();
    core.session.add_squad(
        7,
        vec!["/repo".into()],
        Some("workers".into()),
        leaf_tab(7, 100),
    );
    core.squad_members.insert(
        7,
        vec![
            crate::squad_store::StoredMember {
                attach_id: String::new(),
                tombstone: false,
                tombstone_reason: None,
                detached: false,
                tab_name: None,
                cwd: None,
                worker: Some("reused-name".into()),
                harness: None,
                harness_session_id: None,
                pane_id: None,
            },
            crate::squad_store::StoredMember {
                attach_id: String::new(),
                tombstone: false,
                tombstone_reason: None,
                detached: false,
                tab_name: None,
                cwd: None,
                worker: Some("reused-name".into()),
                harness: None,
                harness_session_id: None,
                pane_id: None,
            },
        ],
    );
    let mut row = bg_row("reused-name", "/repo", None);
    row.harness = Some("codex".into());
    row.harness_session_id = Some("session-one".into());
    core.agents = vec![row];

    core.persist_squad(7);

    let squads = crate::squad_store::load().squads;
    let members = &squads.first().unwrap().members;
    assert!(members
        .iter()
        .all(|member| member.harness.is_none() && member.harness_session_id.is_none()));
}
