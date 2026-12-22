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

#[test]
fn shared_host_heartbeat_uses_turn_activity() {
    let _lock = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if claims::machine_id().is_empty() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let sessions = root.path().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let _boot = claims::EnvVarGuard::set("FNO_TEST_BOOT_EPOCH_MS", "1");
    let _codex = claims::EnvVarGuard::set("CODEX_HOME", root.path().to_str().unwrap());
    let primary = crate::store_remote::test_primary::start();
    let dir = claims::claims_dir_for(Some(root.path())).unwrap();
    crate::claim_store::route_to_primary(Some((primary.remote.clone(), dir)));
    let now = claims::now_ms() / 1000;
    let stamp = |age| {
        chrono::DateTime::from_timestamp(now - age, 0)
            .unwrap()
            .to_rfc3339()
    };
    for (name, age, bookkeeping, open, renewed) in [
        ("idle", 25 * 3600, false, false, false),
        ("settings", 25 * 3600, true, false, false),
        ("ci", 6 * 3600, false, false, true),
        ("long-turn", 3600, false, false, true),
        ("open-call", 30 * 3600, false, true, true),
        ("missing", 0, false, false, true),
    ] {
        let key = format!("node:{name}");
        assert!(matches!(
            claims::acquire(
                &key,
                name,
                AcquireOpts {
                    root: Some(root.path().to_path_buf()),
                    pid: Some(std::process::id()),
                    ttl_ms: Some(60_000),
                    ..Default::default()
                }
            ),
            AcquireOutcome::Acquired(_)
        ));
        primary
            .db
            .lock()
            .unwrap()
            .execute(
                "UPDATE claims SET harness = 'codex', session_id = ?1 WHERE key = ?2",
                rusqlite::params![name, key],
            )
            .unwrap();
        if name != "missing" {
            let mut rows = vec![
                json!({"type":"event_msg", "timestamp":stamp(30 * 3600), "payload":{"type":"task_started"}}),
                json!({"type":"response_item", "timestamp":stamp(age), "payload":{"type":"function_call", "call_id":"call", "arguments": if open {r#"{"timeout_ms":172800000}"#} else {"{}"}}}),
            ];
            if bookkeeping {
                rows.push(json!({"type":"event_msg", "timestamp":stamp(0), "payload":{"type":"thread_settings_applied"}}));
            }
            std::fs::write(
                sessions.join(format!("rollout-{name}.jsonl")),
                rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
            )
            .unwrap();
        }
        let expiry = || {
            primary
                .db
                .lock()
                .unwrap()
                .query_row(
                    "SELECT expires_at FROM claims WHERE key = ?1",
                    [&key],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        let before = expiry();
        let result = beat(&primary.remote, &mut BTreeMap::new(), 600_000).unwrap();
        assert_eq!(result.renewed.contains(&key), renewed, "{name}");
        if !renewed {
            assert_eq!(expiry(), before, "{name}");
        }
    }
    crate::claim_store::route_to_primary(None);
}
