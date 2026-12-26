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
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _bus =
        crate::claims::EnvVarGuard::set("FNO_BUS_DIR", dir.path().join("bus").to_str().unwrap());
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

fn empty_reply_args() -> ReplyArgs {
    ReplyArgs {
        to: None,
        kind: "fyi".to_string(),
        kind_seen: false,
        body: None,
        body_file: None,
        positional: None,
        positionals: Vec::new(),
        ref_mission: None,
        source_mission: None,
        cascade_of: None,
        from_project: None,
        json_out: false,
        sender_session: None,
        style_exception: None,
    }
}

/// The reported shape: a sender stamped only with its bare `--from-self`
/// display handle (`fno/<name>`), no `from_session` on the row, so
/// `is_system_sender`'s permissive shape test is the only thing that
/// matches it -- on a machine that has never heard of that name. Must
/// refuse, not float a durable row under a name nothing can ever drain.
#[test]
fn directed_lane_reply_refuses_a_bare_system_shaped_sender_with_no_session() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _bus =
        crate::claims::EnvVarGuard::set("FNO_BUS_DIR", dir.path().join("bus").to_str().unwrap());
    let orig = serde_json::json!({
        "id": "m-1",
        "from": "fno/scarlett",
        "to_kind": "session",
    });
    let code = directed_lane_reply(&orig, "session", &empty_reply_args(), "ack", "m-1", None);
    assert_ne!(
        code, 0,
        "a bare system-shaped sender with no session refuses"
    );
    assert!(
        !dir.path().join("bus").join("messages.jsonl").exists(),
        "it queues nothing"
    );
}

/// A bare `--from-self` handle this machine has never heard of (no '@', no
/// ':', nothing local resolves it) must refuse, not float a durable row to
/// an address nothing can ever drain.
#[test]
fn unresolvable_bare_handle_refuses_without_queuing() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _bus =
        crate::claims::EnvVarGuard::set("FNO_BUS_DIR", dir.path().join("bus").to_str().unwrap());
    let code = route_ladder(
        &reach(None, vec![], vec![]),
        "fno/scarlett",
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
