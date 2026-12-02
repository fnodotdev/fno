use super::*;

fn read(harness: &str, raw: &str) -> HarnessReadings {
    let mut r = HarnessReadings::empty(harness);
    for line in raw.lines() {
        r.observe(&serde_json::from_str(line).unwrap());
    }
    r
}

#[test]
fn ac6_every_harness_serves_a_stamped_value_and_a_routed_label_reads_unmeasured() {
    let claude = read(
        "claude",
        concat!(
            r#"{"type":"assistant","timestamp":"2026-11-01T05:00:00Z","requestId":"req_1","message":{"id":"msg_01a","model":"claude-opus-5-5"}}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-11-01T05:00:10Z","effort":"high","message":{"role":"user","content":"x"}}"#,
        ),
    );
    assert_eq!(claude.model.value.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(
        claude.model.measured_at.as_deref(),
        Some("2026-11-01T05:00:00Z")
    );
    assert_eq!(claude.effort.value.as_deref(), Some("high"));
    assert_eq!(claude.provider.to_json()["basis"], json!("unmeasured"));
    assert!(claude.provider.to_json()["reason"].is_string());

    let codex = read(
        "codex",
        concat!(
            r#"{"timestamp":"2026-11-01T05:00:00Z","type":"session_meta","payload":{"model_provider":"openai","cli_version":"1.2.3"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-01T05:00:05Z","type":"turn_context","payload":{"model":"gpt-6.1-sol","effort":"xhigh"}}"#,
        ),
    );
    assert_eq!(codex.model.value.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(codex.effort.value.as_deref(), Some("xhigh"));
    assert_eq!(codex.provider.value.as_deref(), Some("openai"));
    assert_eq!(codex.harness_version.value.as_deref(), Some("1.2.3"));

    let footnote = read(
        "footnote",
        concat!(
            r#"{"v":1,"ts":"2026-10-22T06:01:13.240Z","type":"header","data":{"fno_version":{"package":"0.4.3","git_rev":"abc"}}}"#,
            "\n",
            r#"{"ts":"2026-10-22T06:01:42Z","type":"turn_context","data":{"model":"glm-5.3-flash"}}"#,
            "\n",
            r#"{"ts":"2026-10-22T06:01:42.586Z","type":"model_request","data":{"provider_id":"zai"}}"#,
        ),
    );
    assert_eq!(footnote.model.value.as_deref(), Some("glm-5.3-flash"));
    assert_eq!(footnote.provider.value.as_deref(), Some("zai"));
    assert_eq!(footnote.effort.basis, "unmeasured");
    assert_eq!(footnote.harness_version.value.as_deref(), Some("abc"));

    let pi = read(
        "pi",
        concat!(
            r#"{"type":"message","message":{"role":"assistant","model":"pi-model","provider":"anthropic","timestamp":1730000000000}}"#,
            "\n",
            r#"{"type":"thinking_level_change","level":"high","timestamp":"2026-11-01T05:00:00Z"}"#,
        ),
    );
    assert_eq!(pi.model.value.as_deref(), Some("pi-model"));
    assert_eq!(pi.provider.value.as_deref(), Some("anthropic"));
    assert_eq!(pi.effort.value.as_deref(), Some("high"));

    let agy = HarnessReadings::empty("agy");
    for f in [&agy.model, &agy.effort, &agy.provider, &agy.harness_version] {
        assert_eq!(f.basis, "unmeasured");
        assert!(f.reason.is_some());
    }

    // Worker 29ccd06b's real shape: a GLM route echoing the claude name.
    let lied = read(
        "claude",
        r#"{"type":"assistant","timestamp":"2026-11-01T05:00:00Z","message":{"id":"msg_20261101","model":"claude-opus-5-5"}}"#,
    );
    assert_eq!(lied.model.value, None);
    assert_eq!(lied.model.basis, "unmeasured");
    assert!(lied.model.reason.as_deref().unwrap().contains("routed"));
    // Provider derives nothing from a model it cannot trust.
    let mut derived = lied.clone();
    derived.derive_provider_from_model();
    assert_eq!(derived.provider.basis, "unmeasured");

    // An honest route label stays, marked as an unconfirmed claim.
    let mut glm = read(
        "claude",
        r#"{"type":"assistant","timestamp":"2026-11-01T05:00:00Z","message":{"id":"msg_20261101","model":"glm-5.3-flash"}}"#,
    );
    assert_eq!(glm.model.value.as_deref(), Some("glm-5.3-flash"));
    assert_eq!(glm.model.basis, "label");
    glm.derive_provider_from_model();
    assert_eq!(glm.provider.value.as_deref(), Some("zai"));
    assert_eq!(glm.provider.basis, "derived");
}
