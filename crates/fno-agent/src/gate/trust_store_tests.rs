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

/// The sandbox refuses the folder. A store that exists but may not be written
/// must answer the same, not open read-only.
#[cfg(unix)]
#[test]
fn a_folder_this_process_may_not_write_reads_as_bounded() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    drop(TrustStore::open_at(root.path()).unwrap());
    let dir = root.path().join("trust");
    let chmod = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
    };
    chmod(&dir.join("write.lock"), 0o400);
    let refused = matches!(
        TrustStore::open_at(root.path()),
        Err(TrustError::Bounded(_))
    );
    chmod(&dir.join("write.lock"), 0o600);
    // Root writes past a mode bit, so there the arm proves nothing.
    assert!(refused || nix_is_root());
}

#[cfg(unix)]
fn nix_is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}
