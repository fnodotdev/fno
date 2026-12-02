use super::*;
use crate::claims::{AcquireOpts, AcquireOutcome};

/// One beat renews only the claims whose pid lives here. A peer's
/// takeover after the lease ran out is named, and an unreachable primary
/// leaves what the arm remembers untouched.
#[test]
fn lease_heartbeat_renews_live_claims_and_names_a_lost_one() {
    if claims::machine_id().is_empty() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let dir = claims::claims_dir_for(Some(root.path())).unwrap();
    let primary = crate::store_remote::test_primary::start();
    crate::claim_store::route_to_primary(Some((primary.remote.clone(), dir)));
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    for (key, pid) in [("node:live", std::process::id()), ("node:dead", dead)] {
        let opts = AcquireOpts {
            root: Some(root.path().to_path_buf()),
            pid: Some(pid),
            ttl_ms: Some(60_000),
            ..Default::default()
        };
        let outcome = claims::acquire(key, "me", opts);
        assert!(
            matches!(outcome, AcquireOutcome::Acquired(_)),
            "{outcome:?}"
        );
    }
    crate::claim_store::route_to_primary(None);
    let expiry = |key: &str| -> i64 {
        primary
            .db
            .lock()
            .unwrap()
            .query_row("SELECT expires_at FROM claims WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .unwrap()
    };
    let dead_lease = expiry("node:dead");
    let mut held = BTreeMap::new();
    let first = beat(&primary.remote, &mut held, 600_000).unwrap();
    assert_eq!(
        first,
        Beat {
            renewed: vec!["node:live".into()],
            lost: vec![]
        }
    );
    assert!(expiry("node:live") >= claims::now_ms() + 590_000);
    assert_eq!(
        expiry("node:dead"),
        dead_lease,
        "a dead holder's lease lapses"
    );

    let mut offline = held.clone();
    let dead_primary = crate::store_remote::test_primary::dead();
    let error = beat(&dead_primary, &mut offline, 600_000).unwrap_err();
    assert!(crate::store_remote::is_unreachable(&error), "{error}");
    assert_eq!(offline, held);

    primary
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE claims SET holder = 'peer', host = 'imac', machine_id = 'imac-id', \
                 acquired_at = acquired_at + 1 WHERE key = 'node:live'",
            [],
        )
        .unwrap();
    let second = beat(&primary.remote, &mut held, 600_000).unwrap();
    assert!(second.renewed.is_empty());
    assert_eq!(second.lost.len(), 1, "{second:?}");
    assert!(
        second.lost[0].1.contains("held by peer on imac"),
        "{second:?}"
    );
    assert!(held.is_empty());
}
