use super::*;

fn recording_seams(command_ok: bool) -> (Seams, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&log);
    (
        Seams {
            resolve_warm: Box::new(|_, _| None),
            borrow_block: Box::new(|_, _| None),
            death_confirmed: Box::new(|_, _, _| false),
            inject: Box::new(|_, _, _| (false, "not-live".to_string())),
            run_command: Box::new(move |_, _, _| {
                if command_ok {
                    (true, "step=reap-rows status=ok".to_string())
                } else {
                    (false, String::new())
                }
            }),
            finalize_origin: Box::new(|_, _, _| false),
            emit: Box::new(move |_, r| {
                if let Ok(mut l) = sink.lock() {
                    l.push(format!("{}:{}", r.phase, r.outcome));
                }
                true
            }),
        },
        log,
    )
}

/// Two blocked candidates still go cold naming the first block, not the
/// second, so the receipt reads the walk in order.
#[test]
fn decide_all_candidates_blocked_goes_cold_naming_the_first_block() {
    let d = decide(
        true,
        Some("ship-1"),
        Some("claude"),
        Some("src-1"),
        Some("claude"),
        None,
        |sid, _| Some(sid.to_string()),
        |_sid, _| Some("lead-role-holder".to_string()),
        |_, _, _| false,
    );
    assert_eq!(d.route, "cold");
    assert_eq!(d.borrowed_session_id, None);
    assert_eq!(d.reason, "lead-role-holder");
}

fn dispatch_all(pr: i64, auto_run: bool, canonical: &Path, seams: &Seams) -> DispatchResult {
    dispatch_claim_root(
        pr,
        Some(format!("sha-{pr}")),
        auto_run,
        canonical,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        300.0,
        seams,
        None,
    )
}

#[test]
fn dispatch_marker_blocks_and_claim_live_persists_one() {
    let (seams, log) = recording_seams(true);
    let canon = tempfile::tempdir().expect("tempdir");
    persist_marker(canon.path(), "sha-42");
    let out = dispatch_all(42, true, canon.path(), &seams);
    assert_eq!(out.outcome, "already-dispatched");
    assert_eq!(out.detail.as_deref(), Some("marker-exists"));
    assert!(
        log.lock().unwrap().is_empty(),
        "no receipt on a marker skip"
    );

    let claim_dir = tempfile::tempdir().expect("claims tempdir");
    let opts = crate::claims::AcquireOpts {
        pid: Some(1),
        ttl_ms: Some(900_000),
        ..Default::default()
    };
    let seeded = crate::claims::acquire(
        "reconcile:pr-43",
        "other-runner",
        crate::claims::AcquireOpts {
            root: Some(claim_dir.path().to_path_buf()),
            ..opts
        },
    );
    assert!(matches!(seeded, crate::claims::AcquireOutcome::Acquired(_)));
    let out = dispatch_claim_root(
        43,
        Some("sha-43".to_string()),
        true,
        canon.path(),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        300.0,
        &seams,
        Some(claim_dir.path()),
    );
    assert_eq!(out.outcome, "already-dispatched");
    assert_eq!(out.detail.as_deref(), Some("ritual-claim-live"));
    assert!(
        marker_path(canon.path(), "sha-43").exists(),
        "live claim persists the marker"
    );
}

#[test]
fn dispatch_cold_command_decides_marker_and_receipt() {
    let canon = tempfile::tempdir().expect("tempdir");
    let (ok_seams, ok_log) = recording_seams(true);
    let out = dispatch_all(44, true, canon.path(), &ok_seams);
    assert_eq!(out.outcome, "dispatched");
    assert_eq!(out.short_id, "verb");
    // No ship provenance on the dispatch_all path: the reason carries
    // the suffix decide() appends when ship_session_id is absent.
    assert_eq!(
        out.detail.as_deref(),
        Some("cold: no-live-source-session; no-ship-provenance")
    );
    assert!(marker_path(canon.path(), "sha-44").exists());
    assert_eq!(
        ok_log.lock().unwrap().as_slice(),
        ["reserved:reserved", "accepted:completed"]
    );

    let canon2 = tempfile::tempdir().expect("tempdir");
    let (bad_seams, bad_log) = recording_seams(false);
    let out = dispatch_all(45, true, canon2.path(), &bad_seams);
    assert_eq!(out.outcome, "failed");
    assert_eq!(out.detail.as_deref(), Some("command-nonzero"));
    assert!(
        !marker_path(canon2.path(), "sha-45").exists(),
        "no marker on failure"
    );
    assert_eq!(
        bad_log.lock().unwrap().as_slice(),
        ["reserved:reserved", "failed:command-nonzero"]
    );
}

/// A fresh real user turn blocks the borrow; one past the window does
/// not, and a mail-framed turn never counts as the operator typing.
#[test]
fn borrow_guard_refuses_a_fresh_user_turn_and_allows_a_stale_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let _home = crate::AgentsHomeEnvGuard::set(&dir.path().join("agents"));
    let reg = crate::paths::AgentsHome::from_env().registry_json();
    let transcript = dir.path().join("t.jsonl");
    let mut worker = crate::state::RegistryEntry::default();
    worker.name = "shipper".into();
    worker.harness = Some("claude".into());
    worker.harness_session_id = Some("s-wk".into());
    worker.created_at = "t1".into();
    worker.transcript_path = Some(transcript.to_string_lossy().to_string());
    crate::client_commands::upsert_synthesized_row(&reg, worker).expect("seed registry");
    let now = chrono::Utc::now();
    let stamp = |age_s: i64| (now - chrono::Duration::seconds(age_s)).to_rfc3339();
    let user_line = |ts: &str| {
        format!(
            r#"{{"type":"user","timestamp":"{ts}","message":{{"role":"user","content":"are you serious?"}}}}"#,
        )
    };
    std::fs::write(&transcript, user_line(&stamp(60)) + "\n").expect("write transcript");
    assert_eq!(
        borrow_block_reason("s-wk", "claude").as_deref(),
        Some("recent-user-turn")
    );
    std::fs::write(&transcript, user_line(&stamp(2 * 3600)) + "\n").expect("rewrite transcript");
    assert_eq!(borrow_block_reason("s-wk", "claude"), None);
    let mail_line = format!(
        r#"{{"type":"user","timestamp":"{}","message":{{"role":"user","content":"<fno_mail from=\"peer\">hello</fno_mail>"}}}}"#,
        stamp(60)
    );
    std::fs::write(&transcript, mail_line + "\n").expect("rewrite transcript");
    assert_eq!(borrow_block_reason("s-wk", "claude"), None);
}
