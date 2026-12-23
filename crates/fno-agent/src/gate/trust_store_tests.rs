use super::*;
use serde_json::json;

fn count(store: &TrustStore, table: &str) -> i64 {
    store
        .connection
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[test]
fn each_row_lands_once() {
    let root = tempfile::tempdir().unwrap();
    let store = TrustStore::open_at(root.path()).unwrap();
    let grant: Grant = serde_json::from_value(json!({
        "approved": false, "source": "no-merge-flag",
        "recorded_by": "spawn", "recorded_at": "2026-12-23T00:00:00Z",
    }))
    .unwrap();
    let ruling = json!({"ts": "2026-12-23T00:00:00Z", "type": "operator_decision", "data": {
        "decision_id": "d-1", "subject": "example/app#7", "authority_source": "operator",
        "decision": "yes",
    }});
    for _ in 0..2 {
        store.grant("x-aaaa", "claude", "s-1", &grant).unwrap();
        store
            .pr_link("x-aaaa", "https://github.com/example/app/pull/7", "t")
            .unwrap();
        store.ruling(&ruling).unwrap();
    }
    for table in ["grants", "pr_links", "rulings"] {
        assert_eq!(count(&store, table), 1, "{table}");
    }
}

/// A store that exists but may not be written must refuse, not open
/// read-only, and only a user ruling is refused for it.
#[cfg(unix)]
#[test]
fn a_worker_that_may_not_write_the_folder_records_no_user_ruling() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid has no preconditions. Root ignores the mode bits.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let env = crate::law_match::scope_tests::DoorEnv::new();
    assert_eq!(ruling_refusal(Some("chat_attested")), None);
    let lock = env.0.path().join("trust/write.lock");
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o400)).unwrap();
    for user in ["operator", "chat_attested"] {
        let refusal = ruling_refusal(Some(user)).expect("refuses");
        assert!(refusal.contains("exact words"), "{refusal}");
    }
    assert_eq!(ruling_refusal(Some("agent")), None);
}
