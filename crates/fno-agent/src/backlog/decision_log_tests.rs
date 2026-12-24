use super::*;
use serde_json::json;

#[test]
fn the_log_lists_live_rulings_by_subject_and_recent_retirements() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-11-13T12:00:00Z")
        .expect("ts")
        .with_timezone(&chrono::Utc);
    let rows = vec![
        json!({"decision_id": "d-8c65f3c6", "number": "D3322", "lane": "law",
                   "lifecycle": "live", "subject": "release:fno-app-version",
                   "ts": "2026-11-12T23:48:18Z", "authority_source": "chat_attested",
                   "proof": "before proof",
                   "scope": "project:fno", "decision": "fno-app has its own version line"}),
        json!({"decision_id": "d-afb64731", "number": "D3310", "lane": "unattributed",
                   "lifecycle": "retracted", "subject": "x-dddd",
                   "ts": "2026-11-12T08:30:14Z", "authority_source": "role",
                   "decision": "fno-app versions in lockstep with fno"}),
        json!({"decision_id": "d-00000001", "lane": "coord", "lifecycle": "live",
                   "subject": "pr-1", "ts": "2026-11-12T08:30:14Z", "decision": "hold"}),
        json!({"decision_id": "d-00000002", "lane": "law", "lifecycle": "superseded",
                   "subject": "old", "ts": "2026-08-01T00:00:00Z", "decision": "too old"}),
    ];
    let text = render(&rows, now);
    assert!(
        text.contains("1 live ruling(s) under 1 subject(s)"),
        "{text}"
    );
    assert!(text.contains("### release:fno-app-version\n\n- **D3322** 2026-11-12, chat_attested (before proof), project:fno: fno-app has its own version line\n"), "{text}");
    assert!(text.contains("- **D3310** 2026-11-12, role, project: fno-app versions in lockstep with fno [retracted]"), "{text}");
    assert!(!text.contains("hold"), "coordination rows stay out");
    assert!(
        !text.contains("too old"),
        "a retirement past the window drops"
    );
}
