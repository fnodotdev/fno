use super::*;

#[test]
fn spend_drift_warns_once_per_latch() {
    assert!(models_match("claude-opus-4-8", "claude-opus-4-8[1m]"));
    assert!(!models_match("glm-4.6", "claude-opus-4-8"));
    assert!(!models_match("claude-opus-4-8", "claude-sonnet-4-5"));
    assert!(models_match("", "claude-opus-4-8"));
    assert!(models_match("claude-opus-5", "<synthetic>"));

    let fresh = Latch::default();
    let decide = decide_spend_drift;
    assert_eq!(decide(None, Some(999.0), None, None, fresh).0, None);
    assert_eq!(decide(Some(5.0), Some(4.99), None, None, fresh).0, None);
    let (msg, at_cap) = decide(Some(5.0), Some(5.0), None, None, fresh);
    let msg = msg.expect("cost == cap warns");
    assert!(msg.starts_with("BUDGET CAP: ") && msg.contains("$5.00 of the $5.00 cap"));
    assert!(at_cap.budget_warned && !at_cap.budget_escalated);
    assert_eq!(decide(Some(5.0), Some(5.5), None, None, at_cap).0, None);
    let (msg, doubled) = decide(Some(5.0), Some(10.5), None, None, fresh);
    assert!(msg.expect("2x warns").contains("(2x)"));
    assert!(doubled.budget_escalated && doubled.budget_warned);
    let (msg, drift) = decide(
        Some(5.0),
        Some(99.0),
        Some("glm-4.6"),
        Some("claude-opus-4-8"),
        fresh,
    );
    assert_eq!(
        msg.as_deref(),
        Some(
            "MODEL DRIFT: attested 'glm-4.6' but this session is running 'claude-opus-4-8'. \
                 A routing failure slipped past the SessionStart env check (class). \
                 Verify your provider routing before trusting this run."
        )
    );
    assert!(drift.drift_warned && !drift.budget_warned);
    let (msg, _) = decide(
        Some(5.0),
        Some(6.0),
        Some("claude-opus-4-8"),
        Some("claude-opus-4-8[1m]"),
        fresh,
    );
    assert!(msg
        .expect("coherent model falls to budget")
        .starts_with("BUDGET CAP: "));
    assert_eq!(
        decide(None, None, Some("glm-4.6"), Some("claude-opus-4-8"), drift).0,
        None
    );
    assert_eq!(js_parse_float("5.0.1"), Some(5.0));
    assert_eq!(js_parse_float("."), None);
}

#[test]
fn heartbeat_reads_manifest_identity_and_pr_evidence() {
    let text = "---\nsession_id: 20260707T203700Z-cl55246-f3fe72\n\
            claude_session_id: 182b29c8-owner-uuid\ncodex_thread_id: 019f48e4-owner-thread\n\
            ---\n# Mission\ngraph_node_id: x-aaaa\n\
            target_claim_holder: \"target-session:20260707T203700Z-cl55246-f3fe72\"\n";
    let m = parse_manifest(text).expect("manifest");
    assert_eq!(m.node, "x-aaaa");
    assert_eq!(m.holder, "target-session:20260707T203700Z-cl55246-f3fe72");
    assert_eq!(ledger_sid(&m), "20260707T203700Z-cl55246-f3fe72");
    assert_eq!(parse_manifest("session_id: s\ngraph_node_id: null\n"), None);
    let bare = parse_manifest("session_id: s1\ngraph_node_id: x-1\nclaude_session_id: c1\n")
        .expect("bare manifest");
    assert_eq!(bare.holder, "target-session:s1");

    fn claude(sid: &str) -> Identity<'_> {
        Identity {
            codex: false,
            claude_sid: sid,
            codex_thread: "",
        }
    }
    fn codex(thread: &str) -> Identity<'_> {
        Identity {
            codex: true,
            claude_sid: "",
            codex_thread: thread,
        }
    }
    // Claude: a match or an unknown identity owns; a mismatch never does.
    assert!(owns(&m, &claude("182b29c8-owner-uuid")));
    assert!(owns(&m, &claude("")));
    assert!(!owns(&m, &claude("other-uuid")));
    // Codex: the thread must match, and an absent identity fails closed.
    assert!(owns(&m, &codex("019f48e4-owner-thread")));
    let foreign = Manifest {
        holder: "target-session:someone-else".into(),
        ..parse_manifest(text).expect("manifest")
    };
    assert!(!owns(&foreign, &codex("019f48e4-owner-thread")));
    let codex_m = Manifest {
        holder: "target-session:019f48e4-owner-thread".into(),
        ..parse_manifest(text).expect("manifest")
    };
    assert!(owns(&codex_m, &codex("019f48e4-owner-thread")));
    assert!(!owns(&codex_m, &codex("other-thread")));
    assert!(!owns(&codex_m, &codex("  ")));
    let legacy = Manifest {
        codex_thread: String::new(),
        ..parse_manifest(text).expect("manifest")
    };
    assert!(!owns(&legacy, &codex("019f48e4-owner-thread")));

    let url = "https://github.com/o/r/pull/7";
    let ok = json!({"stdout": format!("{url}\n"), "exit_code": 0});
    assert_eq!(pr_urls(Some(&ok)).len(), 1);
    assert!(!tool_failed(Some(&ok)));
    assert!(tool_failed(Some(&json!({"stdout": url, "exitCode": "1"}))));
    assert!(tool_failed(Some(&json!({"isError": true}))));
    let two = json!({"stdout": format!("{url} https://github.com/o/r/pull/8 {url}")});
    assert_eq!(pr_urls(Some(&two)).len(), 2);
    assert_eq!(bind_reason("{\"refusal\":\"no node\"}\n", 1), "no node");
    assert_eq!(bind_reason("", 124), "timed out");
    assert_eq!(bind_reason("", 3), "binder exited 3");
}

#[test]
fn heartbeat_names_every_cycle_outcome() {
    let m = parse_manifest("session_id: s1\ngraph_node_id: x-1\n").expect("manifest");
    let gate = |v: Value| holder_gate(Some(&v), &m, "s1").map_err(|(o, _)| o);
    assert_eq!(
        holder_gate(None, &m, "s1").map_err(|(o, _)| o),
        Err("status_unreadable")
    );
    assert_eq!(gate(json!("Traceback")), Err("status_unreadable"));
    assert_eq!(gate(json!({"state": "weird"})), Err("status_unreadable"));
    assert_eq!(gate(json!({"state": "corrupted"})), Err("corrupted"));
    assert_eq!(gate(json!({"state": "free"})), Err("no_claim"));
    let (_, line) = holder_gate(Some(&json!({"state": "free"})), &m, "s1").unwrap_err();
    assert!(line.contains("UNPROTECTED") && line.contains("(state=free)"));
    assert_eq!(
        gate(json!({"state": "live", "holder": "other"})),
        Err("not_holder")
    );
    let ours = json!({"state": "live", "holder": "target-session:s1", "expires_at": 100});
    assert_eq!(gate(ours), Ok(Some(100)));

    let outcome = |a, pre, post| {
        let (o, e, _) = renewal_outcome(a, "x-1", pre, post);
        (o, e)
    };
    use RefreshAnswer::*;
    assert_eq!(
        outcome(Renewed(Some(200)), Some(100), Some(200)),
        ("renewed", Some(200))
    );
    assert_eq!(
        outcome(Renewed(Some(200)), None, Some(200)),
        ("renewed", Some(200))
    );
    assert_eq!(
        outcome(Renewed(Some(200)), Some(100), Some(100)),
        ("refresh_unverified", None)
    );
    assert_eq!(
        outcome(Renewed(Some(100)), Some(100), Some(100)),
        ("refresh_unverified", None)
    );
    assert_eq!(
        outcome(Renewed(None), Some(100), Some(200)),
        ("refresh_unverified", None)
    );
    assert_eq!(outcome(NoOp, Some(100), None), ("refresh_unverified", None));
    let (o, _, line) = renewal_outcome(Failed(4), "x-1", None, None);
    assert_eq!(o, "refresh_failed");
    assert!(line.expect("diagnostic").contains("rc=4"));

    let after = json!({"state": "suspect", "holder": "spawn-handover:a", "expires_at": 200});
    assert!(handover_renewed(Some(&after), "spawn-handover:a", 100));
    assert!(!handover_renewed(Some(&after), "spawn-handover:b", 100));
    assert!(!handover_renewed(Some(&after), "spawn-handover:a", 200));
    assert!(!handover_renewed(
        Some(&json!({"state": "stale", "holder": "spawn-handover:a", "expires_at": 300})),
        "spawn-handover:a",
        100
    ));
}

#[test]
fn bash_post_legs_run_in_process_and_stay_silent_off_bash() {
    let bash_legs = [
        "merge-capture",
        "diff-budget-commit",
        "refusal-streak-record",
    ];
    let table = legs();
    let payload = r#"{"tool_name":"Read","tool_input":{"file_path":"/x"},"cwd":"/tmp"}"#;
    for name in bash_legs {
        let leg = table
            .iter()
            .find(|l| l.name == name)
            .unwrap_or_else(|| panic!("PostToolUse front carries {name}"));
        assert_eq!(
            crate::hook::captured(payload, || (leg.run)(&[])),
            (0, String::new())
        );
    }
}
