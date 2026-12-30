use super::*;

/// An asked shape that then ran names its guards once; a stale or
/// unasked shape names none.
#[test]
fn an_answered_ask_reads_as_an_override_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s1.json");
    let mut entries = BTreeMap::new();
    entries.insert(
        "k".to_string(),
        json!({"guards": ["test-run guard"], "expires": 2_000}),
    );
    entries.insert("old".to_string(), json!({"guards": ["x"], "expires": 10}));
    save(&path, &entries);
    let ask = take_overrides(&path, 1_000, "k").unwrap();
    assert_eq!(ask.guards, vec!["test-run guard"]);
    assert!(take_overrides(&path, 1_000, "k").is_none(), "spent once");
    assert!(take_overrides(&path, 1_000, "old").is_none(), "expired");
    assert!(take_overrides(&path, 1_000, "none").is_none());
}

/// The approved call's post payload may carry another cwd than the pre one
/// (a `cd` in the command): the ask still resolves, and the row lands at the
/// ask's own cwd.
#[test]
fn an_ask_survives_a_cwd_change_between_pre_and_post() {
    let dir = tempfile::tempdir().unwrap();
    let pre = json!({"tool_name": "Bash", "cwd": "/a", "session_id": "s", "tool_input": {"command": "x  y"}});
    let post = json!({"tool_name": "Bash", "cwd": "/b", "session_id": "s", "tool_input": {"command": "x y"}});
    let (_, session, command) = parts(&post).unwrap();
    let path = dir.path().join("s.json");
    let (cwd, _, pre_command) = parts(&pre).unwrap();
    let mut entries = BTreeMap::new();
    entries.insert(
        ask_key(&pre_command),
        json!({"guards": ["g"], "cwd": cwd.to_string_lossy(), "expires": 2_000}),
    );
    save(&path, &entries);
    assert_eq!(session, "s");
    let ask = take_overrides(&path, 1_000, &ask_key(&command)).unwrap();
    assert_eq!(ask.cwd, "/a");
}

#[test]
fn streak_parks_the_third_identical_failure_and_clears_on_success() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s1.json");
    let key = "shape";
    // One refusal parks nothing.
    record_at(&path, 1_000, key, true, "d1", "cmd");
    assert!(park_reason(&path, 1_001, key, true).is_none());
    // The second identical refusal parks the third attempt.
    record_at(&path, 1_002, key, true, "d1", "cmd");
    let parked = park_reason(&path, 1_003, key, true).unwrap();
    assert!(parked.contains("parked"), "{parked}");
    assert!(parked.contains("fno backlog idea"), "{parked}");
    // An untracked project's text drops the `fno backlog idea` naming.
    let parked_untracked = park_reason(&path, 1_003, key, false).unwrap();
    assert!(parked_untracked.contains("parked"), "{parked_untracked}");
    assert!(
        !parked_untracked.contains("fno backlog idea"),
        "{parked_untracked}"
    );
    assert!(
        parked_untracked.contains("mail your lead"),
        "{parked_untracked}"
    );
    // A changed answer restarts the streak at one.
    record_at(&path, 1_004, key, true, "d2", "cmd");
    assert!(park_reason(&path, 1_005, key, true).is_none());
    // Identical twice again reaches the threshold from the restart.
    record_at(&path, 1_006, key, true, "d2", "cmd");
    record_at(&path, 1_007, key, true, "d2", "cmd");
    assert!(park_reason(&path, 1_008, key, true).is_some());
    // A success clears the shape entirely.
    record_at(&path, 1_009, key, false, "", "cmd");
    assert!(park_reason(&path, 1_010, key, true).is_none());
    // The TTL reads a stale streak as fresh.
    record_at(&path, 2_000, key, true, "d3", "cmd");
    record_at(&path, 2_001, key, true, "d3", "cmd");
    assert!(park_reason(&path, 2_002, key, true).is_some());
    assert!(park_reason(&path, 2_000 + ENTRY_TTL_SECS + 1, key, true).is_none());
    // Whitespace runs collapse inside one shape; a different command
    // is a different shape.
    let cwd = Path::new("/repo");
    assert_eq!(
        shape_key(cwd, "fno  backlog   get x"),
        shape_key(cwd, "fno backlog get x")
    );
    assert_ne!(
        shape_key(cwd, "fno backlog get x"),
        shape_key(cwd, "fno backlog get y")
    );
    // Both exit-key spellings read, and the recorder material parks on
    // the same digest path the payload flow uses.
    let payload_failed = serde_json::json!({
        "tool_name": "Bash", "cwd": "/repo", "session_id": "s-1",
        "tool_input": {"command": "fno lead escalate"},
        "tool_response": {"exitCode": 1, "stderr": "refused: the stalled set is empty"}
    });
    let payload_ok = serde_json::json!({
        "tool_name": "Bash", "cwd": "/repo", "session_id": "s-1",
        "tool_input": {"command": "fno lead escalate"},
        "tool_response": {"exit_code": 0}
    });
    assert_eq!(session_id(&payload_failed), "s-1");
    let exit_failed = payload_failed
        .get("tool_response")
        .and_then(|r| r.get("exit_code").or_else(|| r.get("exitCode")))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    assert_eq!(exit_failed, 1);
    let exit_ok = payload_ok
        .get("tool_response")
        .and_then(|r| r.get("exit_code").or_else(|| r.get("exitCode")))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    assert_eq!(exit_ok, 0);
    let target = dir.path().join("payloads.json");
    let key2 = shape_key(Path::new("/repo"), "fno lead escalate");
    record_at(
        &target,
        3_000,
        &key2,
        true,
        &output_digest(&payload_failed),
        "fno lead escalate",
    );
    record_at(
        &target,
        3_001,
        &key2,
        true,
        &output_digest(&payload_failed),
        "fno lead escalate",
    );
    assert!(park_reason(&target, 3_002, &key2, true).is_some());
    // A success payload's digest reads empty and the clear path runs.
    record_at(&target, 3_003, &key2, false, "", "fno lead escalate");
    assert!(park_reason(&target, 3_004, &key2, true).is_none());
}
