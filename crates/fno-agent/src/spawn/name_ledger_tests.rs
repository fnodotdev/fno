use super::*;
use crate::team_names;

/// Two tempdir stores play the MacBook and the iMac on one primary. A
/// name one machine bound refuses on the other, naming who and when; a
/// row written before the ledger existed lands on the first sync; the
/// sync read refuses on an unreachable primary while the naming read
/// degrades to the mirror and still answers.
#[test]
fn a_name_used_on_one_machine_is_refused_on_the_other() {
    let macbook = tempfile::tempdir().unwrap();
    let imac = tempfile::tempdir().unwrap();
    let mac_store = macbook.path().join("team_names.json");
    let imac_store = imac.path().join("team_names.json");
    let bound = |name: &str, scope: &str, session: &str| {
        NameHistoryEntry::here(name, scope, Some(session.into()), "bound")
    };

    route_to_primary(None);
    team_names::history_append(&imac_store, bound("rowan", "x-aaaa", "sess-r")).unwrap();
    let primary = crate::store_remote::test_primary::start();
    route_to_primary(Some(primary.remote.clone()));
    assert_eq!(team_names::history_sync(&imac_store).unwrap(), 1);
    assert_eq!(team_names::history_sync(&imac_store).unwrap(), 0);
    // The same rows already landed under an older hostname: a moved
    // label pushes nothing twice.
    let rows = select_all(&primary.remote).unwrap();
    let relabelled: Vec<NameHistoryEntry> = rows
        .iter()
        .map(|e| NameHistoryEntry {
            host: Some("u.local".into()),
            ..e.clone()
        })
        .collect();
    assert_eq!(
        push_missing(&primary.remote, &relabelled, &rows).unwrap(),
        0
    );
    assert!(team_names::history_names(&mac_store)
        .unwrap()
        .contains("rowan"));

    team_names::history_append(&mac_store, bound("Tamsin", "x-bbbb", "sess-mac")).unwrap();
    let err =
        team_names::carry_holder_name(&imac_store, "sess-imac", 2, "x-cccc", "Tamsin").unwrap_err();
    assert!(
        err.contains("Tamsin is retired") && err.contains("x-bbbb") && err.contains("sess-mac"),
        "{err}"
    );
    assert_eq!(
        team_names::carry_holder_name(&imac_store, "sess-imac", 2, "x-cccc", "Odile").unwrap(),
        Some("Odile".to_string())
    );
    assert!(team_names::history_names(&mac_store)
        .unwrap()
        .contains("odile"));

    route_to_primary(Some(crate::store_remote::test_primary::dead()));
    // The sync-side read refuses on an outage; the naming read degrades
    // to the mirror and still answers with this machine's rows, one
    // notice in hand.
    let err = read_merged(&mac_store, &[]).unwrap_err();
    assert!(err.contains("cannot be read"), "{err}");
    let dead = crate::store_remote::test_primary::dead();
    let (rows, notice) = read_merged_or_mirror(Some(&dead), &mac_store, &[]);
    assert!(rows.is_empty());
    let notice = notice.expect("the dead primary answers the one-line notice");
    assert!(
        notice.contains("offline") && notice.contains("cached names"),
        "{notice}"
    );
    let names = team_names::history_names(&mac_store).unwrap();
    assert!(
        names.contains("rowan") && names.contains("odile"),
        "{names:?}"
    );
    route_to_primary(None);
}

/// A name one machine bound resolves on a peer after its sweep lands the
/// primary's rows in the peer's file: the ledger read behind the remote
/// sender's header render and the receipt-side trust lookup is the local
/// mirror, and the mirror has to hold what the header names.
#[test]
fn a_sweep_lands_a_peers_bound_name_in_the_local_mirror() {
    let macbook = tempfile::tempdir().unwrap();
    let imac = tempfile::tempdir().unwrap();
    let mac_store = macbook.path().join("team_names.json");
    let imac_store = imac.path().join("team_names.json");
    let bound = |name: &str, scope: &str, session: &str| {
        NameHistoryEntry::here(name, scope, Some(session.into()), "bound")
    };
    let primary = crate::store_remote::test_primary::start();
    route_to_primary(Some(primary.remote.clone()));
    // The iMac bound briar; the MacBook's mirror starts empty.
    team_names::history_append(&imac_store, bound("briar", "fno", "sess-briar")).unwrap();
    assert_eq!(team_names::history_sync(&mac_store).unwrap(), 1);
    assert!(
        team_names::history_all(&mac_store)
            .unwrap()
            .iter()
            .any(|e| e.name == "briar" && e.kind == "bound"),
        "the sweep pulled the peer's bound row into the local mirror"
    );
    // Converged: a second sweep moves nothing.
    assert_eq!(team_names::history_sync(&mac_store).unwrap(), 0);
    route_to_primary(None);
}
