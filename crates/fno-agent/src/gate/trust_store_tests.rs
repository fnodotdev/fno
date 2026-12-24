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

const REVIEW: Review<'static> = Review {
    event_id: "e-1",
    repo: Some("example/app"),
    node_id: Some("x-aaaa"),
    branch: Some("feature/x-aaaa-thing"),
    head_sha: Some("h1"),
    session_id: Some("s-1"),
};

fn envelope(kind: &str) -> Value {
    json!({"ts": "2026-12-23T00:00:00Z", "type": kind, "data": {
        "verdict": "pass", "repo": "example/app", "node_id": "x-aaaa",
        "branch": "feature/x-aaaa-thing", "head_sha": "h1", "attester_session_id": "s-1",
    }})
}

/// Readers match on the columns and take the verdict from the envelope.
#[test]
fn a_review_whose_envelope_names_another_subject_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let store = TrustStore::open_at(root.path()).unwrap();
    let other = [
        Review {
            repo: Some("example/other"),
            ..REVIEW
        },
        Review {
            node_id: Some("x-bbbb"),
            ..REVIEW
        },
        Review {
            node_id: None,
            ..REVIEW
        },
        Review {
            branch: Some("feature/x-bbbb-thing"),
            ..REVIEW
        },
        Review {
            head_sha: Some("h2"),
            ..REVIEW
        },
        Review {
            session_id: Some("s-2"),
            ..REVIEW
        },
    ];
    for row in other {
        let refused = store.review(&row, "self", &envelope("review_attestation"));
        assert!(matches!(refused, Err(TrustError::Mismatch(_))), "{row:?}");
    }
    let coverage = envelope("review_coverage");
    assert!(store.review(&REVIEW, "self", &coverage).is_err());
    assert_eq!(count(&store, "reviews"), 0);
}

#[test]
fn a_store_from_before_the_link_columns_gains_them_and_keeps_its_rows() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("trust")).unwrap();
    let old = Connection::open(root.path().join("trust/trust.db")).unwrap();
    old.execute_batch(
        "CREATE TABLE pr_links (node_id TEXT NOT NULL, pr_url TEXT NOT NULL,
           linked_at TEXT NOT NULL, PRIMARY KEY (node_id, pr_url)) STRICT;
         INSERT INTO pr_links VALUES ('x-old', 'https://github.com/example/app/pull/1', 't');",
    )
    .unwrap();
    drop(old);
    for _ in 0..2 {
        let store = TrustStore::open_at(root.path()).unwrap();
        store
            .pr_link(
                "x-new",
                "https://github.com/example/app/pull/2",
                "t",
                Some("self"),
                None,
            )
            .unwrap();
        let recorders: Vec<Option<String>> = store
            .connection
            .prepare("SELECT recorded_by FROM pr_links ORDER BY node_id DESC")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(recorders, [None, Some("self".to_string())]);
    }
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
            .pr_link(
                "x-aaaa",
                "https://github.com/example/app/pull/7",
                "t",
                Some("self"),
                Some("s-1"),
            )
            .unwrap();
        store
            .review(&REVIEW, "self", &envelope("review_attestation"))
            .unwrap();
        store.ruling(&ruling).unwrap();
    }
    for table in ["grants", "pr_links", "rulings", "reviews"] {
        assert_eq!(count(&store, table), 1, "{table}");
    }
}

/// That hook repeats the worker's own last message, so its row is the
/// daemon's to check. No daemon answers here.
#[test]
fn a_codex_hook_row_is_not_recorded_as_a_direct_one() {
    let env = crate::law_match::scope_tests::DoorEnv::new();
    let store = TrustStore::open_at(env.0.path()).unwrap();
    for (harness, rows) in [("codex", 0), ("claude", 1)] {
        let row = json!({"ts": "2026-12-23T00:00:00Z", "type": "review_attestation", "data": {
            "reviewer": "code-review", "verdict": "pass", "stamp_provenance": "derived",
            "harness": harness, "repo": "example/app", "branch": "feature/x-aaaa-thing",
            "head_sha": "h1", "attester_session_id": "s-1",
        }});
        record_review(harness, None, None, &row);
        assert_eq!(count(&store, "reviews"), rows, "{harness}");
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
