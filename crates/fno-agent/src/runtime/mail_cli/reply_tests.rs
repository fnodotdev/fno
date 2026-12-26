use super::*;
use crate::mail_cli::send::resolve::ReachableSession;

/// The transcript receipt: an envelope whose `to=` names a DIFFERENT
/// session no longer counts (a forward quotes the envelope verbatim), an
/// envelope with no usable address still counts, and the full
/// `from_session` beats the display handle.
#[test]
fn transcript_receipt_tier_checks_the_envelope() {
    let tag = serde_json::json!({
        "id": "m-1", "from": "9a063cd3",
        "from_session": "9a063cd3-69d4-415a-ada5-649b0164189c",
        "to": "b2c3d4e5-1111-2222-3333-444455556666"
    });
    assert!(!addressed_here(
        &tag,
        "a1b2c3d4-1111-2222-3333-444455556666"
    ));
    let unaddressed = serde_json::json!({"id": "m-1", "from": "9a063cd3"});
    assert!(addressed_here(
        &unaddressed,
        "a1b2c3d4-1111-2222-3333-444455556666"
    ));
    let job = serde_json::json!({"id": "m-1", "from": "9a063cd3", "to": "node:fno-cafe"});
    assert!(addressed_here(&job, "a1b2c3d4-1111-2222-3333-444455556666"));
    let text = r#"<fno_mail from="9a063cd3" from_session="9a063cd3-69d4-415a-ada5-649b0164189c" id="m-1">hi</fno_mail>"#;
    assert_eq!(
        sender_from_transcript_text(text, "m-1", None).as_deref(),
        Some("9a063cd3-69d4-415a-ada5-649b0164189c"),
        "full provenance wins"
    );
    let bare = r#"<fno_mail from="9a063cd3" id="m-2">hi</fno_mail>"#;
    assert_eq!(
        sender_from_transcript_text(bare, "m-2", None).as_deref(),
        Some("9a063cd3")
    );
}

fn reach(hit: Option<&str>, ambiguous: Vec<String>, degraded: Vec<&'static str>) -> ReachResult {
    ReachResult {
        hit: hit.map(|session_id| ReachableSession {
            session_id: session_id.to_string(),
            source: "registry",
            agent: "claude".to_string(),
            cwd: None,
        }),
        ambiguous,
        degraded,
    }
}

/// A discovery miss must not turn a known store ambiguity into durable
/// mail: nothing is queued, and the refusal names the candidate set.
#[test]
fn ambiguous_offline_sender_handle_refuses_without_queuing() {
    {
        let _guard = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let _bus = crate::claims::EnvVarGuard::set(
            "FNO_BUS_DIR",
            dir.path().join("bus").to_str().unwrap(),
        );
        let code = route_ladder(
            &reach(
                None,
                vec![
                    "aaaaaaaa-1111-2222-3333-4444deadbeef".to_string(),
                    "bbbbbbbb-1111-2222-3333-5555deadbeef".to_string(),
                ],
                vec![],
            ),
            "deadbeef",
            false,
            None,
            "ack",
            None,
            "m-1",
            None,
        );
        assert_ne!(code, 0, "an ambiguous handle refuses");
        assert!(
            !dir.path().join("bus").join("messages.jsonl").exists(),
            "an ambiguous handle queues nothing"
        );
    }
    // The guard above must drop before this call: test_env_lock() is a
    // plain Mutex, not reentrant, and a chained call made while still
    // holding it deadlocks the same thread on its own lock forever.
    unresolvable_bare_handle_refuses_without_queuing();
}

/// A bare `--from-self` handle this machine has never heard of (no '@', no
/// ':', nothing local resolves it) must refuse, not float a durable row to
/// an address nothing can ever drain.
fn unresolvable_bare_handle_refuses_without_queuing() {
    {
        let _guard = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let _bus = crate::claims::EnvVarGuard::set(
            "FNO_BUS_DIR",
            dir.path().join("bus").to_str().unwrap(),
        );
        // A `fno/`-prefixed name is deliberately not used here: it reads as
        // a system arm before it ever reaches route_ladder, so it would not
        // exercise this refusal in the real reply command, only in this
        // direct call. Tracked separately as a known gap.
        let code = route_ladder(
            &reach(None, vec![], vec![]),
            "studio64/ghost-worker",
            false,
            None,
            "ack",
            None,
            "m-1",
            None,
        );
        assert_ne!(code, 0, "an unresolvable bare handle refuses");
        assert!(
            !dir.path().join("bus").join("messages.jsonl").exists(),
            "an unresolvable bare handle queues nothing"
        );
    }
    full_session_id_reply_keeps_the_durable_floor();
}

/// A full session id carries no '@' and no ':' either, but it is not an
/// unknown display name: a closed session can come back and read its own
/// durable floor by that same id, so a reply to it must still queue, not
/// refuse the way an unresolvable bare name does.
fn full_session_id_reply_keeps_the_durable_floor() {
    {
        let _guard = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let _bus = crate::claims::EnvVarGuard::set(
            "FNO_BUS_DIR",
            dir.path().join("bus").to_str().unwrap(),
        );
        let code = route_ladder(
            &reach(None, vec![], vec![]),
            "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            false,
            None,
            "ack",
            None,
            "m-1",
            None,
        );
        assert_eq!(code, 0, "a full session id keeps its durable floor");
        assert!(
            dir.path().join("bus").join("messages.jsonl").exists(),
            "a full session id must still queue a durable reply"
        );
    }
    short_session_head_reply_keeps_the_durable_floor();
}

/// A short session-head prefix (8+ hex digits, no dashes required -- the
/// shape `mail_reply_matches_captured_goldens`'s "name lane durable floor"
/// case actually sends) must keep its floor too, the same as a full id.
fn short_session_head_reply_keeps_the_durable_floor() {
    {
        let _guard = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let _bus = crate::claims::EnvVarGuard::set(
            "FNO_BUS_DIR",
            dir.path().join("bus").to_str().unwrap(),
        );
        let code = route_ladder(
            &reach(None, vec![], vec![]),
            "9a063cd3",
            false,
            None,
            "ack",
            None,
            "m-1",
            None,
        );
        assert_eq!(code, 0, "a short session head keeps its durable floor");
        assert!(
            dir.path().join("bus").join("messages.jsonl").exists(),
            "a short session head must still queue a durable reply"
        );
    }
    registered_name_reply_keeps_the_durable_floor();
}

/// A bare name no `reach` source matched (every source there matches a
/// session id, never a registry row's `name` field) is still not an
/// unknown dead end when this machine's registry carries that name: its
/// durable floor is a drain a later reader can still find, the shape
/// `mail_reply_matches_captured_goldens`'s "name lane registry floor" case
/// sends, so it must queue (exit 0), never refuse.
fn registered_name_reply_keeps_the_durable_floor() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _bus =
        crate::claims::EnvVarGuard::set("FNO_BUS_DIR", dir.path().join("bus").to_str().unwrap());
    let home = dir.path().join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("registry.json"),
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [{
                "name": "worker-1",
                "harness": "claude",
                "cwd": "/tmp/x",
                "log_path": "/tmp/x/l",
                "status": "live",
            }],
        })
        .to_string(),
    )
    .unwrap();
    let _home = crate::claims::EnvVarGuard::set(crate::paths::HOME_ENV, home.to_str().unwrap());
    let code = route_ladder(
        &reach(None, vec![], vec![]),
        "worker-1",
        false,
        None,
        "ack",
        None,
        "m-1",
        None,
    );
    assert_eq!(code, 0, "a registered local name keeps its durable floor");
    assert!(
        dir.path().join("bus").join("messages.jsonl").exists(),
        "a registered local name must still queue a durable reply"
    );
}

/// An unreadable candidate store is skipped, never fatal: the next
/// candidate holding the receipt resolves. A directory where the
/// transcript file belongs makes the read fail deterministically.
#[test]
fn unreadable_store_is_skipped_for_the_next_candidate() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    // The claude candidate's transcript path is a directory: the read
    // fails, the scan moves on.
    let projects = dir.path().join(".claude").join("projects").join("-enc");
    std::fs::create_dir_all(projects.join("11111111-2222-3333-4444-555566667777.jsonl")).unwrap();
    let _home = crate::claims::EnvVarGuard::set("HOME", dir.path().to_str().unwrap());
    let _config_dir = crate::claims::EnvVarGuard::set("CLAUDE_CONFIG_DIR", "");
    let _claude = crate::claims::EnvVarGuard::set(
        "CLAUDE_CODE_SESSION_ID",
        "11111111-2222-3333-4444-555566667777",
    );
    let _codex_home =
        crate::claims::EnvVarGuard::set("CODEX_HOME", dir.path().join("codex").to_str().unwrap());
    let sid = "11111111-2222-3333-4444-555566667777";
    let rollout = dir
        .path()
        .join("codex")
        .join("sessions")
        .join("2026")
        .join("10")
        .join(format!("rollout-{sid}.jsonl"));
    std::fs::create_dir_all(rollout.parent().unwrap()).unwrap();
    std::fs::write(
            &rollout,
            r#"{"type":"user","message":{"content":"<fno_mail from=\"9a063cd3\" id=\"m-live1\">ping</fno_mail>"}}"#,
        )
        .unwrap();
    // Only the claude candidate exists and its read fails: the resolver
    // misses and the caller falls to its hard error.
    let _codex = crate::claims::EnvVarGuard::set("CODEX_SESSION_ID", "");
    assert_eq!(resolve_live_sender("m-live1"), None);
    // With the codex marker set, the skip moves past the torn claude
    // store and the codex rollout resolves the sender.
    let _codex2 =
        crate::claims::EnvVarGuard::set("CODEX_SESSION_ID", "11111111-2222-3333-4444-555566667777");
    assert_eq!(resolve_live_sender("m-live1").as_deref(), Some("9a063cd3"));
    let asker = "9a063cd3-69d4-415a-ada5-649b0164189c";
    let text = format!(
        "`@fno/help-router · fmail-123abc456def`\nhelp\nread-proof: marker\nasker: {asker}\nlater record\ntrailing: field"
    );
    let record = serde_json::json!({"type": "user", "message": {"content": text}});
    std::fs::write(&rollout, format!("{record}\n")).unwrap();
    assert_eq!(
        resolve_live_sender("fmail-123abc456def").as_deref(),
        Some(asker)
    );
}
