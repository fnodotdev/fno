use super::*;

fn row(ts: &str, text: &str) -> String {
    json!({"timestamp": ts, "payload": {"type": "message", "text": text}}).to_string()
}

#[test]
fn a_trailing_block_run_over_an_hour_old_names_the_peer_and_the_remedy() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-10-05T22:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let old = "2026-10-05T20:00:00Z";
    let fresh = "2026-10-05T21:59:00Z";
    let mut text = vec![
        row("2026-10-05T19:00:00Z", "shipped a wave"),
        row(
            old,
            "conflicting goal truth: expected objective, got resume",
        ),
        row("2026-10-05T20:30:00Z", "Stop hook error: continue working"),
        row(fresh, "conflicting goal truth: got resume again"),
    ]
    .join("\n");
    // A trailing partial row (the tail cut) is skipped, not evidence.
    text.push_str("\n{\"timestamp\": \"2026-10-05T21");
    let blocked = blocked_peer(&text, "rowan", "codex", now).expect("blocked run");
    assert_eq!(blocked.rows, 3);
    assert_eq!(blocked.since, old.to_string());
    let line = blocked.line();
    assert!(line.starts_with("PEER BLOCKED: rowan (codex)"), "{line}");
    assert!(
        line.contains("fno agent session resume rowan restores the promoted sandbox"),
        "{line}"
    );

    // Under the floor: the same run one hour younger stays quiet.
    let young = "2026-10-05T21:20:00Z";
    let text = [
        row(
            young,
            "conflicting goal truth: expected objective, got resume",
        ),
        row("2026-10-05T21:30:00Z", "Stop hook error: continue working"),
        row(fresh, "conflicting goal truth: got resume again"),
    ]
    .join("\n");
    assert!(blocked_peer(&text, "rowan", "codex", now).is_none());

    // A short run is a one-off, never a loop.
    let text = [
        row("2026-10-05T19:00:00Z", "worked"),
        row("2026-10-05T20:00:00Z", "conflicting goal truth: got resume"),
        row(fresh, "worked again"),
    ]
    .join("\n");
    assert!(blocked_peer(&text, "rowan", "codex", now).is_none());

    // A clean tail blocks nothing.
    let text = [row("2026-10-05T19:00:00Z", "worked"), row(fresh, "worked")].join("\n");
    assert!(blocked_peer(&text, "rowan", "codex", now).is_none());
}
