use super::*;

fn sample_row(name: &str) -> state::RegistryEntry {
    serde_json::from_str(&format!(
            r#"{{"name":"{name}","short_id":"{name}-id","harness":"claude","harness_session_id":"{name}-session","cwd":"/tmp/x","log_path":"/tmp/x.log","created_at":"2026-09-01T00:00:00Z","status":"live"}}"#
        ))
        .unwrap()
}

fn axes_row(name: &str, axes: &str) -> state::RegistryEntry {
    serde_json::from_str(&format!(
            r#"{{"name":"{name}","short_id":"{name}-id","harness":"claude","harness_session_id":"{name}-session","cwd":"/tmp/x","log_path":"/tmp/x.log","created_at":"2026-09-01T00:00:00Z","status":"live"{axes}}}"#
        ))
        .unwrap()
}

#[test]
fn ac1_hp_zai_receipt_resume_string_quotes_the_model() {
    // AC1-HP: the rendered `resume` quotes the [1m] glob; the argv tokens
    // stay raw. An empty route dir is a lookup miss, so the row's own
    // provider names the door - hermetic, no route file needed.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let route_dir = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_ROUTE_SETTINGS_DIR", route_dir.path());
    let e = axes_row(
        "zairow2",
        r#","provider":"zai","requested_model":"glm-5.3-flash[1m]""#,
    );
    let receipt = build_reap_receipt(&e, None, Writer::GcSweep, &|_| None).unwrap();
    // FNO_ROUTE_SETTINGS_DIR stays set (tempdir drop leaves it dangling):
    // unsetting it process-globally races every lock-free state-resolving
    // test into the paths.rs guard, and a dangling route dir is just a
    // lookup miss, which is what this test wants.
    assert!(
        receipt.resume.ends_with("--route 'zai/glm-5.3-flash[1m]'"),
        "{}",
        receipt.resume
    );
    assert_eq!(
        receipt.resume_argv.last().map(String::as_str),
        Some("zai/glm-5.3-flash[1m]")
    );
}

#[test]
fn decide_reap_receipt_answers_file_and_receipt_for_a_good_row() {
    let mut row = sample_row("goodrow");
    row.provider = Some("anthropic".to_string());
    row.effort = Some("high".to_string());
    let ask = json!({"row": row, "removed_by": "probe"});
    let answer = decide_reap_receipt(&ask);
    assert!(answer.get("refused").is_none(), "{answer}");
    assert_eq!(answer["file"], "claude-goodrow-session.json");
    assert_eq!(answer["receipt"]["removed_by"], "probe");
    assert_eq!(answer["receipt"]["removal_trigger"], "session");
    assert_eq!(
        answer["receipt"]["resume"], "claude --resume goodrow-session",
        "a row with no model keeps the bare form"
    );
    let provenance = &answer["receipt"]["model_provenance"];
    assert_eq!(provenance["provider"], "anthropic");
    assert_eq!(provenance["effort"], "high");
    assert!(
        provenance.get("model").is_none(),
        "an absent model stays absent: {provenance}"
    );

    let plain = decide_reap_receipt(&json!({"row": sample_row("plainrow")}));
    assert!(
        plain["receipt"]["model_provenance"].is_null(),
        "a row with none of the axes gets no provenance object: {plain}"
    );
}

#[test]
fn terminal_receipts_preserve_missing_and_unsupported_resume_identity() {
    let mut missing_sid = axes_row(
        "nosid",
        r#","provider":"zai","requested_model":"glm-5.3-flash[1m]""#,
    );
    missing_sid.harness_session_id = None;
    let mut no_harness = missing_sid.clone();
    no_harness.harness = None;
    let mut unsupported = sample_row("unsupported");
    unsupported.harness = Some("footnote".into());
    for (row, reason) in [
        (missing_sid, "missing harness session identity"),
        (no_harness, "missing harness identity"),
        (unsupported, "interactive resume is unsupported"),
    ] {
        let answer = decide_reap_receipt(&json!({"row": row}));
        assert!(answer.pointer("/refused").is_none(), "{answer}");
        let receipt = answer.pointer("/receipt").unwrap();
        assert!(receipt.pointer("/resume_argv").is_none_or(Value::is_null));
        assert!(receipt
            .pointer("/resume")
            .and_then(Value::as_str)
            .unwrap()
            .starts_with("not resumable:"));
        assert_eq!(
            receipt
                .pointer("/identity/resume_unavailable")
                .and_then(Value::as_str),
            Some(reason)
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path());
    for (name, stamp) in [
        ("same-worker", "00"),
        ("same-worker", "01"),
        ("other-worker", "00"),
    ] {
        let mut row = sample_row(name);
        row.created_at = format!("2026-01-01T00:00:{stamp}Z");
        row.harness_session_id = None;
        let receipt = build_reap_receipt(&row, None, Writer::GcSweep, &|_| None).unwrap();
        write_reap_receipt(&home, &receipt).unwrap();
    }
    assert_eq!(
        std::fs::read_dir(dir.path().join("reap-receipts"))
            .unwrap()
            .count(),
        3,
        "unidentified rows and incarnations must not overwrite each other"
    );
    let hint = crate::resume_receipt::resume_hint(&home, "same-worker").unwrap();
    assert_eq!(
        hint.matches("not resumable: missing harness session identity")
            .count(),
        2,
        "{hint}"
    );
    assert!(!hint.contains("resume by the exact session id"), "{hint}");
    let mut unknown = sample_row("unknown");
    unknown.harness = Some("harness-no-contract".into());
    assert!(decide_reap_receipt(&json!({"row": unknown}))
        .pointer("/refused")
        .is_some_and(Value::is_string));
}
