use super::super::testkit::*;
use super::super::*;

/// Post with one button per option, skip the backlog on the first poll,
/// map a tap on option 2 to the question, then post the close line as
/// a reply to the question message.
#[test]
fn telegram_posts_maps_a_tap_and_closes_in_the_thread() {
    let _root = crate::paths::DeclaredRoot::declare("chat_tg");
    let dir = tempfile::tempdir().unwrap();
    let s = sink(ChatKind::Telegram);
    let items = vec![question()];
    let mut http = ScriptedHttp::default()
        .ok(r#"{"ok":true,"result":{"message_id":11}}"#)
        .ok(r#"{"ok":true,"result":[{"update_id":5}]}"#);
    let mut t = transport_for(&s, &mut http);
    let tick = tick_chat(&items, &mut [(&s, &mut *t)], dir.path(), future(), false);
    drop(t);
    assert_eq!(tick.delivered, 1);
    let (_, url, body) = &http.calls[0];
    assert_eq!(url, "https://api.telegram.org/bottok/sendMessage");
    let body: serde_json::Value = serde_json::from_str(body.as_deref().unwrap()).unwrap();
    assert_eq!(body["chat_id"], "100");
    assert_eq!(
        body["reply_markup"]["inline_keyboard"][1][0]["callback_data"],
        "q-9:2"
    );
    assert!(body["text"]
        .as_str()
        .unwrap()
        .contains("1. A (recommended)"));

    let mut http = ScriptedHttp::default().ok(
            r#"{"ok":true,"result":[{"update_id":6,"callback_query":{"id":"cb1","from":{"id":42},"data":"q-9:2","message":{"message_id":11,"chat":{"id":100}}}}]}"#,
        );
    let mut t = transport_for(&s, &mut http);
    let tick = tick_chat(&items, &mut [(&s, &mut *t)], dir.path(), future(), false);
    drop(t);
    assert_eq!(tick.answered, 1, "{:?}", tick.detail);
    assert_eq!(answer_rows()[0]["option"], 2);
    let poll: serde_json::Value =
        serde_json::from_str(http.calls[0].2.as_deref().unwrap()).unwrap();
    assert_eq!(poll["offset"], 6, "the first beat skipped the backlog");
    assert!(http.calls[1].1.ends_with("/answerCallbackQuery"));

    let mut http = ScriptedHttp::default().ok(r#"{"ok":true,"result":{"message_id":12}}"#);
    let mut t = transport_for(&s, &mut http);
    // A held beat still posts the close of what was delivered.
    let tick = tick_chat(&[], &mut [(&s, &mut *t)], dir.path(), future(), true);
    drop(t);
    assert_eq!(tick.closed, 1);
    let body: serde_json::Value =
        serde_json::from_str(http.calls[0].2.as_deref().unwrap()).unwrap();
    assert_eq!(body["text"], "Closed: q-9");
    assert_eq!(body["reply_parameters"]["message_id"], 11);
}
