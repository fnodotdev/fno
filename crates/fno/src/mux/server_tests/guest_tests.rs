//! Guest display-ref tests (x-e942): what a guest may and may never touch.
//! Lives beside the row-set + store code it answers (file budget): the tests
//! travel with the behavior they pin.

use super::*;

#[test]
fn guest_agent_refuses_an_ambiguous_key_and_stores_nothing() {
    // (x-e942 AC11) The reach_key name fallback can match two live rows
    // (two id-less same-named rows). A guest must never pick one silently:
    // the command answers and stores nothing.
    let _s = StoreScratch::new("guest-ambiguous");
    let mut core = empty_core();
    core.session.add_squad(
        1,
        vec!["/x".into()],
        Some("home".into()),
        Tab {
            name: None,
            id: 1,
            root: Node::Leaf(10),
            focus: 10,
        },
    );
    core.session.add_squad(
        2,
        vec!["/y".into()],
        Some("review".into()),
        Tab {
            name: None,
            id: 2,
            root: Node::Leaf(20),
            focus: 20,
        },
    );
    // Two pane-bound registry rows with no attach id and no harness
    // session id: both resolve their reach_key from the bare name, so the
    // key matches two live rows.
    let mut a = agent_in("test", 10, None, false);
    let mut b = agent_in("test", 20, None, false);
    a.name = "twin".into();
    b.name = "twin".into();
    core.agents = vec![a, b];
    core.clients.push(client(1, 1, (24, 80), false));
    core.command(
        1,
        Command::GuestAgent {
            key: "twin".into(),
            squad: 2,
        },
    );
    assert!(
        core.guests.is_empty(),
        "an ambiguous key stores nothing: {:?}",
        core.guests
    );
}

#[test]
fn guest_refs_survive_a_server_restart() {
    // (x-e942 AC3) A guest display ref persists with the squad's stored row
    // and the restore re-arms the reverse map. A guest key never touches
    // membership or panes.
    let _s = StoreScratch::new("guest-restore");
    let mut core = empty_core();
    named_member_squad(&mut core, 1, "home", 10, "c19cd2c3");
    core.session.add_squad(
        2,
        vec!["/review".into()],
        Some("review".into()),
        Tab {
            name: None,
            id: 2,
            root: Node::Leaf(20),
            focus: 20,
        },
    );
    core.clients.push(client(1, 1, (24, 80), false));
    // A key no live row carries: the ambiguity count reads 0, so the guest
    // stores (a guest may precede the row it names).
    core.command(
        1,
        Command::GuestAgent {
            key: "x-e942-guest-key".into(),
            squad: 2,
        },
    );
    assert_eq!(
        core.guests.get("x-e942-guest-key").map(|l| l.as_slice()),
        Some(&[2u64][..]),
        "the guest stores in the reverse map"
    );
    let stored = crate::squad_store::load();
    let review = stored
        .squads
        .iter()
        .find(|s| s.name == "review")
        .expect("the guested workspace persists");
    assert_eq!(
        review.guests,
        vec!["x-e942-guest-key".to_string()],
        "the guest key rides the squad's stored row"
    );

    // Second life: a fresh core restores and re-arms the reverse map. The
    // restored sid is whatever the fresh core assigns (home merges into the
    // home sid; the next squad takes the next fresh id), so the reads resolve
    // the workspaces by name, never by the first life's ids.
    let mut core = empty_core();
    core.restore_squads(24, 80, 999);
    let review_sid = core
        .session
        .squads
        .iter()
        .find(|s| s.name.as_deref() == Some("review"))
        .map(|s| s.id)
        .expect("the review workspace restores");
    assert_eq!(
        core.guests.get("x-e942-guest-key").map(|l| l.as_slice()),
        Some(std::slice::from_ref(&review_sid)),
        "restore re-arms the guest map against the restored squad"
    );
    assert!(
        core.squad_members
            .get(&review_sid)
            .is_none_or(|m| m.is_empty()),
        "the guest added no membership to the restored workspace"
    );
}

#[test]
fn removing_the_guest_workspace_leaves_the_canonical_pane_alive() {
    // (x-e942 AC4) A guest key is never a tab-tree leaf, so removing a
    // workspace that merely SHOWS a row can never kill the pane living in
    // its home workspace. The structural reap stays the only reap key.
    let _s = StoreScratch::new("guest-reap-safe");
    let mut core = empty_core();
    named_member_squad(&mut core, 1, "home", 10, "c19cd2c3");
    core.session.add_squad(
        2,
        vec!["/review".into()],
        Some("review".into()),
        Tab {
            name: None,
            id: 2,
            root: Node::Leaf(20),
            focus: 20,
        },
    );
    core.clients.push(client(1, 1, (24, 80), false));
    core.command(
        1,
        Command::GuestAgent {
            key: "c19cd2c3".into(),
            squad: 2,
        },
    );
    assert_eq!(
        core.guests.get("c19cd2c3").map(|l| l.as_slice()),
        Some(&[2u64][..]),
        "the row is guested into workspace review"
    );
    core.command(1, Command::RemoveSquad(2));
    assert!(
        core.session.squad(2).is_none(),
        "the guest workspace removed"
    );
    assert!(
        core.session.find_pane(10).is_some(),
        "the canonical pane in workspace home survives"
    );
    let stored = crate::squad_store::load();
    assert!(
        stored
            .squads
            .iter()
            .all(|s| !s.guests.contains(&"c19cd2c3".to_string())),
        "the removed workspace's stored guest refs are gone"
    );
}
