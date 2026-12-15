use super::*;
use crate::machine_key::{cert_path, mint_cert, own, MachineKey};

const AFTER: &str = "2026-11-04T00:00:00Z";

fn certify(root: &Path, user_key: &MachineKey) {
    let line = mint_cert(user_key, "jason", &own().expect("own key").public_key(), 1);
    std::fs::write(cert_path(root), line).expect("writes");
}

/// One store envelope; `signed` seals it under the installed certificate.
fn envelope(kind: &str, ts: &str, mut data: Value, signed: bool) -> String {
    if signed {
        let map = data.as_object_mut().expect("object");
        crate::identity::sign_law_row(map, kind, ts);
    }
    json!({"ts": ts, "type": kind, "data": data}).to_string()
}

fn law(id: &str, scope: &str) -> Value {
    json!({
        "decision_id": id, "subject": "topic", "decision": "Ruling.",
        "authority_source": "operator", "scope": scope,
    })
}

#[test]
fn a_certified_machine_reads_only_wide_law_its_user_key_signed() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let _home = crate::claims::EnvVarGuard::set(
        crate::paths::HOME_ENV,
        dir.path().to_str().expect("utf-8"),
    );
    let mine = MachineKey::load_or_create(&dir.path().join("mine.pk8")).expect("key");
    let theirs = MachineKey::load_or_create(&dir.path().join("theirs.pk8")).expect("key");
    certify(dir.path(), &theirs);
    let op = "operator_decision";
    let foreign = envelope(op, AFTER, law("d-0000000b", "global"), true);
    certify(dir.path(), &mine);
    let jsonl = dir.path().join("decisions.jsonl");
    let lines = [
        envelope(op, AFTER, law("d-0000000a", "global"), true),
        foreign,
        envelope(op, AFTER, law("d-0000000c", "global"), false),
        envelope(
            op,
            "2026-11-01T00:00:00Z",
            law("d-0000000d", "global"),
            false,
        ),
        envelope(op, AFTER, law("d-0000000e", "project:demo"), false),
    ];
    std::fs::write(&jsonl, lines.join("\n") + "\n").expect("writes");
    let graph = dir.path().join("graph.json");
    let (rows, _) = read_store_rows(&graph, &jsonl).expect("reads");
    assert_eq!(withheld_unproven(), 2);
    let mut ids: Vec<&str> = rows
        .iter()
        .filter_map(|r| r.get("decision_id").and_then(Value::as_str))
        .collect();
    ids.sort();
    // The signed row, the legacy row and the project row stay.
    assert_eq!(ids, ["d-0000000a", "d-0000000d", "d-0000000e"]);
    // With no certificate the machine reads every row, as before.
    std::fs::remove_file(cert_path(dir.path())).expect("removes");
    assert_eq!(read_store_rows(&graph, &jsonl).expect("reads").0.len(), 5);
    assert_eq!(withheld_unproven(), 0);
}

#[test]
fn one_lane_map_reads_old_role_spellings_and_answers_end_with_their_subject() {
    let at = |authority: &str| json!({"authority_source": authority, "ts": "2027-01-01T00:00:00Z", "subject": "x-aaaa"});
    let legacy = crate::role_migration::LEGACY_ROLE_AUTHORITIES;
    for role in ["role", "agent"].into_iter().chain(legacy.iter().copied()) {
        assert_eq!(decision_lane(&at(role)), "agent", "{role}");
    }
    assert_eq!(decision_lane(&at("operator")), "user");
    assert_eq!(decision_lane(&at("beastmode")), "grant");
    assert_eq!(decision_lane(&at("banana")), "unattributed");
    assert_eq!(authority_of(&at("banana")), "");
    // A standing law has no default end; a question answer ends with
    // its subject in any lane.
    assert!(!expiry_defaults_to_subject(&at("operator")));
    let mut answer = at("operator");
    if let Some(map) = answer.as_object_mut() {
        map.insert("question_id".into(), json!("q-1"));
    }
    assert!(expiry_defaults_to_subject(&answer));
    assert_eq!(
        pr_expiry_ref(Some("merge-grant:fnodotdev/fno#12@abc")),
        Some(json!({"kind": "pr", "repository": "fnodotdev/fno", "number": 12}))
    );
    assert_eq!(
        parse_expiry("never", "x-aaaa").unwrap(),
        json!({"kind": "never"})
    );
    assert_eq!(
        parse_expiry("node", "x-aaaa").unwrap(),
        json!({"kind": "node", "node_id": "x-aaaa"})
    );
    assert!(parse_expiry("pr", "x-aaaa").is_err());
    let past = parse_expiry("date:2020-01-01T00:00:00Z", "").unwrap();
    assert_eq!(
        timed_lifecycle(&past, chrono::Utc::now()).unwrap().0,
        "expired"
    );
    let mut index = Index {
        rows: vec![
            json!({"decision_id": "d-1", "expiry_ref": past}),
            json!({"decision_id": "d-2", "expiry_ref": {"kind": "never"}}),
        ],
        damaged: 0,
    };
    drop_expired(&mut index, Path::new("/nonexistent/graph.db"));
    assert_eq!(index.rows.len(), 1, "a passed date drops; never stays");
}

#[test]
fn drop_expired_in_answers_from_rows_in_hand() {
    let decision = |id: &str, node: &str| {
        json!({
            "decision_id": id, "subject": node,
            "expiry_ref": {"kind": "node", "node_id": node},
        })
    };
    let mut index = Index {
        rows: vec![
            decision("d-done", "x-aaaa"),
            decision("d-open", "x-bbbb"),
            decision("d-absent", "x-cccc"),
        ],
        damaged: 0,
    };
    let rows = vec![
        json!({"id": "x-aaaa", "status": "done", "completed_at": "2026-12-01T00:00:00Z"}),
        json!({"id": "x-bbbb", "status": "ready"}),
    ];
    drop_expired_in(&mut index, &rows);
    let kept: Vec<_> = index
        .rows
        .iter()
        .map(|r| r["decision_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        kept,
        ["d-open", "d-absent"],
        "a done node drops; open and absent stay"
    );
}
