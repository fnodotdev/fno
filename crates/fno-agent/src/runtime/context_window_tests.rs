use super::{
    effective_window, used_percent, ContextWindowError, ContextWindowReceipt, EXPANDED_TAIL_BYTES,
};
use std::io::Write;

#[test]
fn ac3_hp_rust_owns_the_provider_effective_window_calculation() {
    let receipt = ContextWindowReceipt {
        model: "astra-1".into(),
        context_window: Some(1_000_000),
        max_context_window: Some(800_000),
        effective_context_window_percent: Some(100),
    };

    assert_eq!(effective_window(&receipt).unwrap(), 800_000);
}

#[test]
fn ac3_edge_missing_provider_cap_is_not_treated_as_a_full_window() {
    let receipt = ContextWindowReceipt {
        model: "gpt-6-astra".into(),
        context_window: Some(1_000_000),
        max_context_window: None,
        effective_context_window_percent: Some(95),
    };

    assert_eq!(
        effective_window(&receipt),
        Err(ContextWindowError::Missing("max_context_window"))
    );
}

#[test]
fn effective_window_refuses_a_zero_result_after_percent_rounding() {
    let receipt = ContextWindowReceipt {
        model: "gpt-6-astra".into(),
        context_window: Some(1),
        max_context_window: Some(1),
        effective_context_window_percent: Some(1),
    };

    assert_eq!(
        effective_window(&receipt),
        Err(ContextWindowError::Invalid(
            "effective context window must be positive"
        ))
    );
    assert_eq!(used_percent(1, 0), None);
}

#[test]
fn last_usage_reader_finds_a_recent_record_without_loading_old_transcript_bytes() {
    let path = std::env::temp_dir().join(format!(
        "fno-context-probe-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(&vec![b'x'; EXPANDED_TAIL_BYTES as usize + 100])
        .unwrap();
    file.write_all(b"\n").unwrap();
    file.write_all(
            br#"{"type":"assistant","message":{"model":"gpt-6-astra","usage":{"input_tokens":17,"cache_creation_input_tokens":2,"cache_read_input_tokens":3}}}"#,
        )
        .unwrap();
    drop(file);

    let usage = super::read_last_usage(&path).unwrap().unwrap();
    assert_eq!(usage.model, "gpt-6-astra");
    assert_eq!(usage.used_tokens(), Some(22));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn last_usage_reader_does_not_fall_back_to_a_stale_record_before_its_tail_budget() {
    let path = std::env::temp_dir().join(format!(
        "fno-context-probe-stale-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(
        br#"{"type":"assistant","message":{"model":"gpt-6-astra","usage":{"input_tokens":17}}}"#,
    )
    .unwrap();
    file.write_all(b"\n").unwrap();
    file.write_all(&vec![b'x'; EXPANDED_TAIL_BYTES as usize + 100])
        .unwrap();
    drop(file);

    assert!(super::read_last_usage(&path).unwrap().is_none());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn ac3_err_compaction_requires_a_verified_provider_receipt() {
    let receipt = serde_json::json!({
        "threadId": "thread-a",
        "type": "contextCompaction",
        "status": "started"
    });
    assert!(matches!(
        super::verify_compaction_receipt(&receipt, "thread-a"),
        Err(ContextWindowError::Invalid(_))
    ));
}

fn rows_from(toml_text: &str) -> Vec<toml::Value> {
    toml::from_str::<toml::Value>(toml_text)
        .unwrap()
        .get("rows")
        .and_then(toml::Value::as_array)
        .cloned()
        .unwrap_or_default()
}

#[test]
fn ac1_hp_a_dated_row_supplies_the_window_with_provenance() {
    let rows = rows_from(
            "[[rows]]\nmodel = \"glm-5.3-flash\"\ncontext = 1310720\ncontext_measured_at = \"2026-09-17\"\ncontext_source = \"vendor doc\"\n",
        );
    let reading = super::window_from_rows("glm-5.3-flash", &rows);
    assert_eq!(reading.tokens, 1_310_720);
    assert_eq!(reading.measured_at.as_deref(), Some("2026-09-17"));
    assert_eq!(reading.evidence.as_deref(), Some("vendor doc"));
}

#[test]
fn the_session_env_window_applies_only_where_claude_code_honors_the_var() {
    // The harness gate: a [1m] id and an id Claude Code knows ignore the var.
    assert_eq!(
        super::env_window_override("glm-5.3-flash[1m]", Some("262144")),
        None
    );
    assert_eq!(
        super::env_window_override("claude-haiku-4-5", Some("262144")),
        None
    );
    assert_eq!(super::env_window_override("fable-5", Some("262144")), None);
    assert_eq!(super::env_window_override("opus-4-8", Some("262144")), None);
    // An unknown, suffix-free id honors a positive value.
    assert_eq!(
        super::env_window_override("glm-free-seat", Some("262144")),
        Some(262_144)
    );
    // A value that is not a positive number is ignored.
    assert_eq!(super::env_window_override("glm-free-seat", Some("0")), None);
    assert_eq!(
        super::env_window_override("glm-free-seat", Some("-5")),
        None
    );
    assert_eq!(
        super::env_window_override("glm-free-seat", Some("soon")),
        None
    );
    assert_eq!(super::env_window_override("glm-free-seat", None), None);
    // The session reading layers the env over the row and ladder reading.
    let reading =
        super::session_window_reading("probe-model-x", std::path::Path::new("."), Some("262144"));
    assert_eq!(reading.tokens, 262_144);
    assert_eq!(
        reading.evidence.as_deref(),
        Some("CLAUDE_CODE_MAX_CONTEXT_TOKENS=262144")
    );
    // Without the var it reads exactly what it reads today.
    let reading = super::session_window_reading("probe-model-x", std::path::Path::new("."), None);
    assert_eq!(reading.tokens, super::DEFAULT_CONTEXT_WINDOW);
    assert_eq!(reading.measured_at, None);
    assert_eq!(reading.evidence, None);
}
