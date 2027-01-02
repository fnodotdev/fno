use super::super::testkit::*;
use super::super::*;

/// AC7 then AC6: a 429 on the post records nothing and the next beat
/// posts once and starts the thread; a 429 on the poll holds the
/// cursor with no re-post; a thread reply `b` from an allowed user lands
/// option 2 (the bot's own receipt is skipped); the close line posts in
/// that thread.
#[test]
fn discord_retries_a_429_answers_a_thread_reply_and_closes_there() {
    let _root = crate::paths::DeclaredRoot::declare("chat_dc");
    let dir = tempfile::tempdir().unwrap();
    let s = sink(ChatKind::Discord);
    let items = vec![question()];
    let mut http = ScriptedHttp::default().status(429);
    let mut t = transport_for(&s, &mut http);
    let tick = tick_chat(&items, &mut [(&s, &mut *t)], dir.path(), future(), false);
    drop(t);
    assert_eq!(tick.delivered, 0);

    let mut http = ScriptedHttp::default()
        .ok(r#"{"id":"900"}"#)
        .ok(r#"{"id":"900"}"#)
        .ok("[]");
    let mut t = transport_for(&s, &mut http);
    let tick = tick_chat(&items, &mut [(&s, &mut *t)], dir.path(), future(), false);
    drop(t);
    assert_eq!(tick.delivered, 1);
    assert!(http.calls[1]
        .1
        .ends_with("/channels/100/messages/900/threads"));

    let state = std::fs::read_to_string(dir.path().join("chat.json")).unwrap();
    let mut http = ScriptedHttp::default().status(429);
    let mut t = transport_for(&s, &mut http);
    let tick = tick_chat(&items, &mut [(&s, &mut *t)], dir.path(), future(), false);
    drop(t);
    assert_eq!(http.calls.len(), 1, "no re-post: {:?}", http.calls);
    assert!(
        tick.detail[0].contains("poll holds its cursor"),
        "{:?}",
        tick.detail
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("chat.json")).unwrap(),
        state
    );

    let mut http = ScriptedHttp::default().ok(
            r#"[{"id":"902","author":{"id":"77","bot":true},"content":"Recorded"},{"id":"901","author":{"id":"42"},"content":"b"}]"#,
        );
    let mut t = transport_for(&s, &mut http);
    let tick = tick_chat(&items, &mut [(&s, &mut *t)], dir.path(), future(), false);
    drop(t);
    assert_eq!(tick.answered, 1, "{:?}", tick.detail);
    assert_eq!(answer_rows()[0]["option"], 2);
    assert!(http.calls[0]
        .1
        .ends_with("/channels/900/messages?after=900&limit=50"));

    let mut http = ScriptedHttp::default().ok(r#"{"id":"903"}"#);
    let mut t = transport_for(&s, &mut http);
    let tick = tick_chat(&[], &mut [(&s, &mut *t)], dir.path(), future(), false);
    drop(t);
    assert_eq!(tick.closed, 1);
    assert!(http.calls[0].1.ends_with("/channels/900/messages"));
    let body: serde_json::Value =
        serde_json::from_str(http.calls[0].2.as_deref().unwrap()).unwrap();
    assert_eq!(body["content"], "Closed: q-9");
    assert_eq!(body["allowed_mentions"]["parse"], serde_json::json!([]));

    // A question past Discord's 2,000-character limit is cut, and the
    // answer line survives whole.
    let long = format!("{}\nReply to this message. Id: q-9", "x".repeat(3000));
    let content = super::message(&long)["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(content.chars().count() <= 2000);
    assert!(content.ends_with("\nReply to this message. Id: q-9"));
}
