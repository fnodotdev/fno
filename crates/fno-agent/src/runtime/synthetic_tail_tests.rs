use super::*;
use serde_json::json;

fn assistant(model: &str, text: &str) -> Value {
    json!({
        "type": "assistant",
        "message": {
            "model": model,
            "role": "assistant",
            "content": [{"type": "text", "text": text}]
        }
    })
}

fn user(text: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})
}

#[test]
fn a_real_model_reply_is_never_synthetic_evidence() {
    let records = vec![assistant(
        "glm-5.3-flash",
        "Not logged in is what the outage showed.",
    )];
    assert_eq!(from_records(&records), None);
}

#[test]
fn the_last_assistant_record_decides_not_the_last_record() {
    // The outage shape: synthetic reply, then the operator's next prompt.
    let records = vec![
        assistant("glm-5.3-flash", "all green"),
        assistant(SYNTHETIC_MODEL, "Not logged in. Please run /login"),
        user("continue the loop"),
    ];
    let tail = from_records(&records).expect("signed-out tail");
    assert_eq!(tail.why, SyntheticWhy::SignedOut);
    assert!(tail.why.respawn_fixes());
    assert_eq!(tail.why.as_str(), "signed_out");
}

#[test]
fn recovery_after_the_outage_clears_the_verdict() {
    // Post-respawn: a real assistant reply is the LAST assistant record.
    let records = vec![
        assistant(SYNTHETIC_MODEL, "Not logged in. Please run /login"),
        user("continue"),
        assistant("glm-5.3-flash", "back on the node"),
    ];
    assert_eq!(from_records(&records), None);
}

#[test]
fn the_three_documented_whys_classify() {
    let limit = vec![assistant(
        SYNTHETIC_MODEL,
        "API Error: Weekly limit reached. Wait or switch account.",
    )];
    assert_eq!(
        from_records(&limit).map(|t| t.why),
        Some(SyntheticWhy::WeeklyLimit)
    );
    assert!(
        !SyntheticWhy::WeeklyLimit.respawn_fixes(),
        "a weekly limit waits on the account; no resume arm may re-seat it"
    );
    let poisoned = vec![assistant(
        SYNTHETIC_MODEL,
        "API Error: 400 messages.34.content.2: Input tag 'mcp_tool_use' found",
    )];
    let tail = from_records(&poisoned).expect("api-400 tail");
    assert_eq!(tail.why, SyntheticWhy::Api400);
    assert!(!tail.why.respawn_fixes());
    assert_eq!(tail.why.as_str(), "harness_error");
    let other = vec![assistant(SYNTHETIC_MODEL, "API Error: 529 overloaded")];
    assert_eq!(
        from_records(&other).map(|t| t.why),
        Some(SyntheticWhy::Other)
    );
}

#[test]
fn a_silent_synthetic_record_answers_none() {
    let empty = json!({
        "type": "assistant",
        "message": {"model": SYNTHETIC_MODEL, "role": "assistant", "content": []}
    });
    assert_eq!(from_records(&[empty]), None);
    assert_eq!(from_records(&[user("hello")]), None);
}

/// The override vocabulary: the activity words reword to the why's
/// word, the two positive verdicts keep theirs.
#[test]
fn the_override_rewords_activity_words_only() {
    for current in ["writing", "quiet", "parked", "unknown"] {
        assert_eq!(
            status_override(current, SyntheticWhy::SignedOut),
            "signed_out",
            "a signed-out tail must reword {current}"
        );
        assert_eq!(
            status_override(current, SyntheticWhy::Api400),
            "harness_error",
            "a poisoned-request tail must reword {current}"
        );
    }
    assert_eq!(
        status_override("orphaned", SyntheticWhy::SignedOut),
        "orphaned",
        "a falsified row keeps its positive verdict"
    );
    assert_eq!(
        status_override("refused", SyntheticWhy::Api400),
        "refused",
        "a refusal keeps its word over the tail"
    );
}
