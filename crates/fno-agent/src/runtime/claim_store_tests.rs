use super::*;

#[test]
fn a_lost_store_under_a_published_marker_refuses_to_reimport_claims() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("claims");
    std::fs::create_dir_all(&dir).unwrap();
    open_directory(&dir).unwrap();
    assert!(
        std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_file()),
        "the first import publishes the marker file"
    );
    // The store vanishes: the door must refuse, never mint a replacement
    // and re-import the table over the loss.
    let database = database_path_from_directory(&dir).unwrap();
    std::fs::remove_file(&database).unwrap();
    let err = open_directory(&dir).unwrap_err();
    assert!(
        err.contains("is gone while the claims migration marker"),
        "the refusal names the loss: {err}"
    );

    // A crash between publishing the marker and committing the import
    // leaves a 0-byte store; that resume must still pass.
    std::fs::write(&database, b"").unwrap();
    open_directory(&dir).unwrap();
}

/// A shared key decides on the primary while a machine-local key stays
/// in graph.db. A peer's lease is taken only past the store clock, a
/// holder whose lease a peer took learns who took it, and a dead primary
/// refuses with nothing written locally.
#[test]
fn store_conn_remote_shared_claims_decide_on_the_primary() {
    if claims::machine_id().is_empty() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let dir = directory(Some(root.path())).unwrap();
    let primary = crate::store_remote::test_primary::start();
    route_to_primary(Some((primary.remote.clone(), dir.clone())));
    let opts = |root: &Path| AcquireOpts {
        root: Some(root.to_path_buf()),
        pid: Some(std::process::id()),
        ttl_ms: Some(60_000),
        ..Default::default()
    };
    let held = |key: &str, holder: &str| {
        matches!(
            claims::acquire(key, holder, opts(root.path())),
            AcquireOutcome::Acquired(_)
        )
    };
    assert!(held("node:mine", "a") && held("build:cargo", "a"));
    assert!(!held("node:mine", "b"), "a live holder keeps its node");
    let keys_on_primary: Vec<String> = primary
        .db
        .lock()
        .unwrap()
        .prepare("SELECT key FROM claims")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(keys_on_primary, ["node:mine"]);
    let keys: Vec<String> = records_in(&dir, None, true)
        .unwrap()
        .into_iter()
        .map(|r| r.key)
        .collect();
    assert_eq!(keys, ["build:cargo", "node:mine"]);

    let now = claims::now_ms();
    let insert = format!(
        "INSERT INTO claims ({COLUMNS}) VALUES ({})",
        (1..=14)
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    for (key, expires) in [
        ("node:peer-live", now + 3_600_000),
        ("node:peer-gone", now - 1),
    ] {
        let mut peer = claims::make_claim(key, "peer", &opts(root.path()));
        (peer.host, peer.machine_id, peer.pid) =
            ("imac".into(), Some("imac-id".into()), Some(4242));
        (peer.acquired_at, peer.expires_at) = (now - 7_200_000, Some(expires));
        Db::Remote(primary.remote.clone())
            .execute(&insert, &columns_of(&peer).unwrap())
            .unwrap();
    }
    assert!(
        !held("node:peer-live", "b"),
        "a peer's unexpired lease holds"
    );
    assert!(
        held("node:peer-gone", "b"),
        "a lease past the store clock is taken"
    );

    primary
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE claims SET holder = 'peer', host = 'imac', machine_id = 'imac-id', \
                 acquired_at = acquired_at + 1 WHERE key = 'node:mine'",
            [],
        )
        .unwrap();
    assert!(!claims::renew("node:mine", "a", 60_000, Some(root.path())).unwrap());
    let reason = lost_on(&primary.remote, "node:mine", "a").unwrap().unwrap();
    assert!(reason.contains("held by peer on imac"), "{reason}");

    let offline = tempfile::tempdir().unwrap();
    let offline_dir = directory(Some(offline.path())).unwrap();
    let dead = crate::store_remote::test_primary::dead();
    route_to_primary(Some((dead.clone(), offline_dir.clone())));
    let refused = claims::acquire("node:x", "a", opts(offline.path()));
    let AcquireOutcome::Error(error) = refused else {
        panic!("{refused:?}")
    };
    assert!(
        crate::store_remote::is_unreachable(&error)
            && error.contains(dead.url())
            && error.contains("store.remote_url"),
        "{error}"
    );
    assert!(!database_path_from_directory(&offline_dir).unwrap().exists());

    route_to_primary(None);
    assert!(matches!(
        claims::acquire("node:x", "a", opts(offline.path())),
        AcquireOutcome::Acquired(_)
    ));
    assert!(database_path_from_directory(&offline_dir).unwrap().exists());
}
