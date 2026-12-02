//! Command::CloseTab's group-close contract: the semantics every close
//! door (menu, keyboard, the strip's close glyph) rides, moved out of
//! `server_tests.rs` under the file-budget gate. Fixtures arrive via
//! `super::*`.

use super::*;

/// Squad 1 with two tabs of real spawned shell panes: tab 5 holds panes
/// `p1` and `p2` in a branch, tab 6 holds `p3`, so the group close can be
/// watched reaping both leaves of one tab while the sibling survives.
fn two_tab_spawned_core() -> (Core, u64, u64, u64) {
    let mut core = empty_core();
    core.shells = vec!["/bin/cat".into()];
    core.next_pane_id = 100;
    let p1 = core.spawn_pane(24, 80, "/a").unwrap();
    let p2 = core.spawn_pane(24, 80, "/a").unwrap();
    let p3 = core.spawn_pane(24, 80, "/a").unwrap();
    core.session.add_squad(
        1,
        vec!["/a".into()],
        None,
        Tab {
            name: None,
            id: 5,
            root: Node::Branch {
                axis: Axis::Horizontal,
                children: vec![(0.5, Node::Leaf(p1)), (0.5, Node::Leaf(p2))],
            },
            focus: p1,
        },
    );
    core.session.squad_mut(1).unwrap().tabs.push(Tab {
        name: Some("bee".into()),
        id: 6,
        root: Node::Leaf(p3),
        focus: p3,
    });
    core.sizing.areas.insert(5, (24, 80));
    core.sizing.areas.insert(6, (24, 80));
    (core, p1, p2, p3)
}

#[test]
fn close_tab_command_reaps_every_pane_in_the_tab() {
    // Command::CloseTab is a GROUP close: every leaf of the viewed tab is
    // reaped and the tab is removed, never just the focused pane. Every
    // client door sends exactly this command, so this pins the semantics
    // the strip's close glyph promises: all panes in one action, the
    // sibling tab untouched.
    let (mut core, p1, p2, p3) = two_tab_spawned_core();
    core.clients.push(client(1, 5, (24, 80), false));
    assert!(
        core.panes.contains_key(&p1) && core.panes.contains_key(&p2),
        "fixture drift: tab 5 lost its spawned panes"
    );
    let flow = core.command(1, Command::CloseTab);
    assert!(
        matches!(flow, Flow::Continue),
        "the sibling tab keeps the session alive"
    );
    let squad = core
        .session
        .squads
        .first()
        .expect("the squad survives the close");
    assert_eq!(squad.tabs.len(), 1, "the closed tab is removed");
    assert_eq!(
        squad.tabs.first().map(|t| t.id),
        Some(6),
        "the sibling tab survives"
    );
    assert!(!core.panes.contains_key(&p1), "pane 1 reaped with its tab");
    assert!(!core.panes.contains_key(&p2), "pane 2 reaped with its tab");
    assert!(
        core.panes.contains_key(&p3),
        "the sibling tab's pane survives the group close"
    );
}
