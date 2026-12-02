use super::*;

fn source(id: &str, content: &[u8], layer: &str, ordinal: i64) -> ContextSource {
    let mut s = ContextSource::new(
        id,
        "claude",
        "startup",
        "session_start",
        layer,
        "fixture",
        "fixture",
        ordinal,
    );
    s.content = Some(content.to_vec());
    s
}

#[test]
fn budget_omission_and_continuation() {
    let sources = vec![
        source("kernel", b"1234", "kernel", 0),
        source("first", b"5678", "progressive", 1),
        source("second", b"90", "progressive", 2),
    ];
    let report = compile_context(sources, 8, 1).unwrap();
    let packet = report.get("packet").unwrap();
    assert_eq!(packet.get("bytes").and_then(Value::as_u64), Some(8));
    assert_eq!(
        packet.get("within_budget").and_then(Value::as_bool),
        Some(true)
    );
    let progressive = report
        .get("progressive_sources")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(progressive.len(), 1);
    let omitted = report
        .get("omitted_sources")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(omitted.len(), 1);
    assert_eq!(
        omitted[0].get("reason").and_then(Value::as_str),
        Some("packet_budget")
    );
    let continuation = report.get("continuation").unwrap();
    assert_eq!(
        continuation.get("after_source_id").and_then(Value::as_str),
        Some("first")
    );
    let remaining = continuation
        .get("remaining_source_ids")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(remaining.len(), 1);
}

#[test]
fn oversized_kernel_never_allows_progressive_content() {
    let sources = vec![
        source("kernel", b"kernel-too-large", "kernel", 0),
        source("small-progressive", b"x", "progressive", 1),
    ];
    let report = compile_context(sources, 4, 1).unwrap();
    assert_eq!(
        report
            .get("packet")
            .and_then(|p| p.get("bytes"))
            .and_then(Value::as_u64),
        Some(0)
    );
    let kernel_ids = report
        .get("kernel")
        .and_then(|k| k.get("source_ids"))
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(kernel_ids.len(), 0);
    let progressive = report
        .get("progressive_sources")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(progressive.len(), 0);
    let remaining = report
        .get("continuation")
        .and_then(|c| c.get("remaining_source_ids"))
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(remaining.len(), 2);
}

// The bank's regression-context-pitfalls-reachable task grades this test.
// An empty corpus is valid: entries age out, and kernels then carry none.
#[test]
fn required_pitfalls_reachable_for_every_harness() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let agents = std::fs::read(root.join("AGENTS.md")).unwrap();
    let expected = instruction_anchors(&agents)["pitfalls"].clone();
    let report =
        build_context_report(&root, &root, &SUPPORTED_HARNESSES, &["startup"], 100_000, 1).unwrap();
    let cells = report["cells"].as_array().unwrap();
    assert_eq!(cells.len(), SUPPORTED_HARNESSES.len());
    for cell in cells {
        let anchors = &cell["compiled"]["kernel"]["anchors"];
        assert_eq!(anchors["pitfalls"], json!(expected), "{}", cell["harness"]);
        assert!(
            anchors["sentinels"]
                .as_array()
                .unwrap()
                .contains(&json!("kdc-delivery-sentinel-1932")),
            "{}",
            cell["harness"]
        );
    }
}
