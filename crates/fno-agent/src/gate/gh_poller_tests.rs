use super::*;
use crate::store_remote::test_primary;

fn expire(primary: &test_primary::Primary, key: &str) {
    primary
        .db
        .lock()
        .unwrap()
        .execute(
            &format!("UPDATE claims SET expires_at = {CLOCK} - 1 WHERE key = ?1"),
            [key],
        )
        .unwrap();
}

fn lease_holder(primary: &test_primary::Primary, key: &str) -> String {
    primary
        .db
        .lock()
        .unwrap()
        .query_row("SELECT machine_id FROM claims WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .unwrap()
}

/// The lease is one row per key: a peer is refused until the row runs out
/// on the store clock; another login's key never collides.
#[test]
fn the_poller_lease_has_one_holder_until_it_runs_out_on_the_store_clock() {
    let primary = test_primary::start();
    let remote = &primary.remote;
    let alice_key = claim_store::poller_key("alice");
    assert!(claim_store::poller_lease_take(remote, &alice_key, "mac-a", 120_000).unwrap());
    assert!(!claim_store::poller_lease_take(remote, &alice_key, "mac-b", 120_000).unwrap());
    assert!(claim_store::poller_lease_take(remote, &alice_key, "mac-a", 120_000).unwrap());
    expire(&primary, &alice_key);
    assert!(claim_store::poller_lease_take(remote, &alice_key, "mac-b", 120_000).unwrap());
    assert_eq!(lease_holder(&primary, &alice_key), "mac-b");
}

/// Two logins on one primary hold two leases and never read each other's
/// rows: bob's follow finds nothing while only alice has published, and
/// the two rows for one PR live under their own logins.
#[test]
fn two_accounts_hold_two_leases_and_never_read_each_others_rows() {
    let primary = test_primary::start();
    let remote = &primary.remote;
    route_to(Some((remote.clone(), "mac-a".into(), "alice".into())));
    let dir_a = tempfile::tempdir().unwrap();
    publish(
        dir_a.path(),
        "o/r",
        7,
        "k1",
        &json!({"exit": 0, "output": {"head": "h1"}}),
    );
    route_to(Some((remote.clone(), "mac-b".into(), "bob".into())));
    let dir_b = tempfile::tempdir().unwrap();
    assert!(
        follow(dir_b.path(), "o/r", 7).is_none(),
        "bob never serves alice's row"
    );
    publish(
        dir_b.path(),
        "o/r",
        7,
        "k2",
        &json!({"exit": 0, "output": {"head": "h2"}}),
    );
    assert_eq!(
        lease_holder(&primary, &claim_store::poller_key("alice")),
        "mac-a",
        "each login holds its own lease"
    );
    assert_eq!(
        lease_holder(&primary, &claim_store::poller_key("bob")),
        "mac-b"
    );
    let (alice_rows, bob_rows) = {
        let db = primary.db.lock().unwrap();
        let count = |login: &str| {
            db.query_row(
                "SELECT COUNT(*) FROM gh_status_by_login WHERE login = ?1",
                [login],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        };
        (count("alice"), count("bob"))
    };
    assert_eq!(alice_rows, 1, "alice owns her row for the PR");
    assert_eq!(bob_rows, 1, "bob owns his row for the same PR");
    route_to(None);
}

/// A failing primary stands the host down: follow returns None, writes the
/// marker, and for the next minute opens no socket, even to a live primary.
#[test]
fn a_dead_primary_writes_the_marker_and_skips_the_primary_for_a_minute() {
    let dir = tempfile::tempdir().unwrap();
    route_to(Some((test_primary::dead(), "mac-a".into(), "alice".into())));
    assert!(follow(dir.path(), "o/r", 7).is_none());
    assert!(dir.path().join(DOWN_MARKER).exists());

    let live = test_primary::start();
    let peer_dir = tempfile::tempdir().unwrap();
    route_to(Some((live.remote.clone(), "mac-b".into(), "alice".into())));
    publish(
        peer_dir.path(),
        "o/r",
        7,
        "k1",
        &json!({"exit": 0, "output": {"head": "h1"}}),
    );
    route_to(Some((live.remote.clone(), "mac-a".into(), "alice".into())));
    assert!(follow(dir.path(), "o/r", 7).is_none(), "the marker holds");
    std::fs::remove_file(dir.path().join(DOWN_MARKER)).unwrap();
    assert!(follow(dir.path(), "o/r", 7).is_some());
    route_to(None);
}
