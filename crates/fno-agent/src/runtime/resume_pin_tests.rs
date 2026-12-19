use super::*;
use std::path::PathBuf;

fn temp_transcript(tag: &str, lines: &[String]) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "resume-pin-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    path
}

fn attachment_line(model_id: &str, marketing: Option<&str>) -> String {
    let marketing = marketing
        .map(|m| format!("\"{m}\""))
        .unwrap_or_else(|| "null".to_string());
    format!(
        r#"{{"parentUuid":"75ee36ae","isSidechain":false,"attachment":{{"type":"model","identity":{{"modelId":"{model_id}","marketingName":{marketing},"knowledgeCutoff":null}},"text":"You are powered by the model {model_id}."}},"type":"attachment"}}"#
    )
}

fn assistant_line(model: &str) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"role":"assistant","model":"{model}"}},"timestamp":"2026-09-18T00:00:00Z"}}"#
    )
}

fn row(requested_model: Option<&str>, provider: Option<&str>) -> Option<RowPins> {
    Some(RowPins {
        requested_model: requested_model.map(str::to_string),
        model: None,
        requested_effort: None,
        effort: None,
        provider: provider.map(str::to_string),
    })
}

fn no_lookup(_: Option<&str>) -> Option<String> {
    None
}

fn refusal_text(answer: Result<Pin, Unpinned>) -> String {
    let Err(unpinned) = answer else {
        panic!("expected a refusal")
    };
    unpinned.text
}

#[test]
fn ac1_hp_registry_model_answers_unrouted() {
    // AC1-HP: a row's requested model, no route file naming it, unrouted:
    // the candidate rides the argv with source registry.
    let answer = resolve(
        row(Some("claude-opus-5"), None),
        None,
        false,
        "11111111-2222-3333-4444-555555555555",
        &no_lookup,
    );
    let pin = answer.unwrap();
    assert_eq!(pin.argv_model.as_deref(), Some("claude-opus-5"));
    assert_eq!(pin.route_model, None);
    assert_eq!(pin.source, "registry");
}

#[test]
fn bare_row_anthropic_birth_pins_the_birth_model() {
    // AC1-EDGE: a bare row born on an Anthropic model (marketing name
    // present) pins the birth model as today; and a row that records a
    // model still answers from the row, transcript unread.
    let transcript = temp_transcript(
        "bare-row-anthropic",
        &[attachment_line("claude-opus-5", Some("Opus 5"))],
    );
    let answer = resolve(
        row(None, None),
        Some(&transcript),
        false,
        "77770003-2222-3333-4444-555555555555",
        &no_lookup,
    );
    assert_eq!(answer.unwrap().argv_model.as_deref(), Some("claude-opus-5"));
    let answer = resolve(
        row(Some("claude-fable-5-1"), None),
        Some(&transcript),
        false,
        "77770004-2222-3333-4444-555555555555",
        &no_lookup,
    );
    assert_eq!(
        answer.unwrap().argv_model.as_deref(),
        Some("claude-fable-5-1")
    );
    std::fs::remove_file(&transcript).ok();
}

#[test]
fn ac1_edge_no_row_no_transcript_refuses_naming_both_reads() {
    let answer = resolve(
        None,
        None,
        false,
        "ffff0002-2222-3333-4444-555555555555",
        &no_lookup,
    );
    let text = refusal_text(answer);
    assert!(text.contains("no registry row"), "{text}");
    assert!(text.contains("records no model"), "{text}");
    assert!(text.contains("pass --model"), "{text}");
}

#[test]
fn birth_scan_stops_at_the_first_hit() {
    // Assistant lines BEFORE the attachment do not win, and a synthetic
    // turn is skipped, not read as the running model.
    let transcript = temp_transcript(
        "birth-first-hit",
        &[
            assistant_line(SYNTHETIC_MODEL),
            attachment_line("glm-5.3-flash[1m]", None),
            assistant_line("claude-fable-5-1"),
        ],
    );
    assert_eq!(
        birth_model(&transcript).as_deref(),
        Some("glm-5.3-flash[1m]")
    );
    std::fs::remove_file(&transcript).ok();
}

#[test]
fn append_axes_adds_missing_flags_only() {
    // AC1-EDGE: an explicit --model an earlier arm added always wins, and
    // a plan with neither flag gains both.
    let mut argv = vec!["claude".into(), "--resume".into(), "u".into()];
    append_axes(&mut argv, Some("claude-opus-5"), Some("high"));
    assert_eq!(
        argv,
        vec![
            "claude".to_string(),
            "--resume".to_string(),
            "u".to_string(),
            "--model".to_string(),
            "claude-opus-5".to_string(),
            "--effort".to_string(),
            "high".to_string()
        ]
    );
    let mut pinned = vec!["claude".into(), "--model".into(), "m".into()];
    append_axes(&mut pinned, Some("claude-opus-5"), Some("high"));
    assert_eq!(pinned.iter().filter(|t| *t == "--model").count(), 1);
    assert_eq!(pinned.iter().filter(|t| *t == "--effort").count(), 1);
    let mut no_pin = vec!["claude".into()];
    append_axes(&mut no_pin, None, None);
    assert_eq!(no_pin, vec!["claude".to_string()]);
}
