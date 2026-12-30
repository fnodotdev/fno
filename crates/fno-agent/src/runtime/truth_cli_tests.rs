use super::*;
use serde_json::json;

/// The `last_event_at` stamp `secs` before now: display lines read the real
/// age off the stamp, not the awake `last_activity_age_s` beside it.
fn ago(secs: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::seconds(secs))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[test]
fn a_falsified_row_reads_exited_only_when_resumable() {
    let mut p = json!({
        "handle": "w", "state": "stalled", "reason": null,
        "last_activity_age_s": 4000, "last_event_at": ago(4000), "last_activity_basis": "last-entry",
        "observed_model": {"kind": "observed", "model": "m", "samples": 1},
        "session_id": "sid", "reachability": "unreachable", "basis": "process-gone",
    });
    assert_eq!(
        truth_line(&p),
        "truth w: exited on m (resumable, last activity   1h ago by last-entry) \
             [unreachable: process-gone]"
    );
    p["session_id"] = Value::Null;
    assert!(truth_line(&p).starts_with("truth w: dead on m (falsified,"));
}

#[test]
fn age_is_fixed_width_and_capped() {
    assert_eq!(humanize_age(None), "   ?");
    assert_eq!(humanize_age(Some(59)), " 59s");
    assert_eq!(humanize_age(Some(86400 * 5000)), "999d");
}

#[test]
fn explain_names_every_reading_for_a_working_and_a_stuck_worker() {
    use super::explain::{lines, Facts};
    let payload = |state: &str, age: i64| {
        json!({
            "handle": "w", "state": state, "reason": null,
            "last_activity_age_s": age, "last_event_at": ago(age), "last_activity_basis": "last-entry",
            "session_id": "sid", "reachability": "reachable", "basis": "process-alive",
        })
    };
    let facts = Facts {
        claims: vec![("node:x-1".into(), "live".into())],
        pr: Some("#7 on x-1".into()),
        mail: Some((2, 1)),
    };
    let working = lines(&payload("working", 12), &facts).join("\n");
    for reading in [
        "transcript: last activity 12s ago by last-entry",
        "process: reachable via process-alive",
        "claim: node:x-1 (live)",
        "pr: #7 on x-1",
        "mail: 2 unread, 1 held",
        "why: working (active)",
    ] {
        assert!(
            working.contains(reading),
            "missing {reading:?} in {working}"
        );
    }
    let stuck = lines(&payload("stalled", 4000), &Facts::default()).join("\n");
    assert!(
        stuck.contains("transcript: last activity 1h ago"),
        "{stuck}"
    );
    assert!(stuck.contains("claim: none held") && stuck.contains("pr: none recorded"));
    assert!(stuck.contains("mail: no registry row") && stuck.contains("why: stalled (silent)"));
}
