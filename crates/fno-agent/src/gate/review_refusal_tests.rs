use super::*;
use crate::hook::permission_denied::{is_refusal, record_dir};
use serde_json::json;

const REPO: &str = "github.com/o/r";

fn log(journal: &Path, at: i64, kind: &str, data: serde_json::Value) {
    let ts = chrono::DateTime::from_timestamp(at, 0).unwrap();
    let ts = ts.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let row = json!({"ts": ts, "type": kind, "source": "hook", "data": data});
    crate::event_store::append_envelope(journal, &row.to_string(), None).unwrap();
}

/// From the refused command to the lift: what counts as a refusal, whom it
/// stops, and the two things that end it.
#[test]
fn a_refused_record_stops_other_sessions_until_a_new_review_or_the_user() {
    // Only a call that runs the emitter counts, in the checkout it names.
    let cwd = Path::new("/w");
    let run = "cd /repo && bash skills/review/scripts/emit-attestation.sh code-review pass";
    assert_eq!(record_dir(run, cwd), Some("/repo".into()));
    let paired = "fno do review read; bash x/emit-attestation.sh peer --repo-root /docs | tail -1";
    assert_eq!(record_dir(paired, cwd), Some("/docs".into()));
    for mention in [
        "fno mail send lead \"bash emit-attestation.sh was refused\"",
        "sed -n 1,9p skills/review/scripts/emit-attestation.sh",
        "bash skills/review/scripts/emit-attestation.sh --help",
    ] {
        assert_eq!(record_dir(mention, cwd), None, "{mention}");
    }
    assert!(is_refusal("[Undermining Oversight]"));
    assert!(!is_refusal(
        "Auto mode could not evaluate this action: no answer"
    ));
    assert!(!is_refusal("Classifier unavailable"));

    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("events.jsonl");
    let state = |head, allowed| standing_with(&journal, REPO, "b", head, |_| Ok(allowed));
    let pass = |session: &str, head: &str| json!({"reviewer": "code-review", "verdict": "pass", "repo": REPO, "branch": "b", "head_sha": head, "session_id": "t", "attester_session_id": session});
    log(&journal, 50, "review_attestation", pass("other", "h1"));
    log(
        &journal,
        100,
        EVENT,
        json!({"repo": REPO, "branch": "b", "session_id": "me", "head_sha": "h2", "node": ""}),
    );

    let refusal = |session, pass, read_at_ms| {
        let emit = Emit {
            session,
            pass,
            read_at_ms,
        };
        emit_refusal(state(None, None), &emit, REPO, "b")
    };
    // Another session never records, a fail included. The refused one may
    // report a fail, and may pass only after a later read of the diff.
    assert!(refusal("other", false, Some(200_000)).is_some());
    assert!(refusal("me", true, None).is_some());
    assert!(refusal("me", true, Some(100_000)).is_some());
    assert_eq!(refusal("me", true, Some(100_001)), None);
    assert_eq!(refusal("me", false, None), None);

    // The merge waits at a head with no record, not at one recorded before.
    assert_eq!(state(Some("h2"), None).unwrap().len(), 1);
    assert!(state(Some("h1"), None).unwrap().is_empty());

    // The user's word lifts it when it is later. An agent's word does not.
    let answer = |ts: &str, lane: &str, text: &str| json!({"ts": ts, "lane": lane, "lifecycle": "live", "decision": text, "proven": true});
    let ruling = |answers: &[serde_json::Value]| {
        allowed_in(json!({"decisions": answers}).to_string().as_bytes()).unwrap()
    };
    let (early, late) = ("1970-01-01T00:02:00Z", "1970-01-01T00:03:00Z");
    let allow = answer(early, "user", "Allow the record");
    let keep = answer(late, "user", "Keep it refused");
    assert_eq!(ruling(&[answer(early, "agent", "Allow the record")]), None);
    assert_eq!(ruling(&[allow.clone(), keep]), None);
    assert!(state(None, ruling(&[allow])).unwrap().is_empty());
    assert_eq!(state(None, Some(99_000)).unwrap().len(), 1);

    // The refused session's own later pass lifts it for everybody.
    log(&journal, 130, "review_attestation", pass("me", "h2"));
    assert!(state(None, None).unwrap().is_empty());

    // A log that cannot be read refuses.
    let emit = Emit {
        session: "me",
        pass: true,
        read_at_ms: Some(i64::MAX),
    };
    assert!(emit_refusal(Err(Unread::Row), &emit, REPO, "b").is_some());
}
