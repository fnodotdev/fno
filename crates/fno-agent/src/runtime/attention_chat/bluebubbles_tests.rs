use super::super::testkit::*;
use super::super::*;

/// Post to the chat with the password encoded in the query (the first
/// poll only starts the cursor); AC8: an inline `Done` from the allowed
/// handle closes the pin, and the lane's own message is skipped; the
/// close line names the question.
#[test]
fn bluebubbles_posts_takes_an_inline_done_and_closes() {
    let _root = crate::paths::DeclaredRoot::declare("chat_bb");
    let dir = tempfile::tempdir().unwrap();
    let mut s = sink(ChatKind::BlueBubbles);
    s.allow = vec!["+15550001111".into()];
    s.token = "p w&d".into();
    let mut http = ScriptedHttp::default().ok(r#"{"status":200,"data":{"guid":"g-1"}}"#);
    let mut t = transport_for(&s, &mut http);
    let tick = tick_chat(&[pin()], &mut [(&s, &mut *t)], dir.path(), future(), false);
    drop(t);
    assert_eq!(tick.delivered, 1);
    assert_eq!(http.calls.len(), 1, "the first poll only starts the cursor");
    assert_eq!(
        http.calls[0].1,
        "http://127.0.0.1:1234/api/v1/message/text?password=p%20w%26d"
    );
    let body: serde_json::Value =
        serde_json::from_str(http.calls[0].2.as_deref().unwrap()).unwrap();
    assert_eq!(body["chatGuid"], "100");
    assert!(body["message"].as_str().unwrap().ends_with("Id: q-pin"));

    let mut http = ScriptedHttp::default().ok(
            r#"{"status":200,"data":[{"guid":"g-2","text":"Reply done when it is done. Id: q-pin","isFromMe":true,"dateCreated":99999999999999},{"guid":"g-3","text":"Done","isFromMe":false,"handle":{"address":"+15550001111"},"threadOriginatorGuid":"g-1","dateCreated":99999999999999}]}"#,
        );
    let mut t = transport_for(&s, &mut http);
    let tick = tick_chat(&[pin()], &mut [(&s, &mut *t)], dir.path(), future(), false);
    drop(t);
    assert_eq!(tick.answered, 1, "{:?}", tick.detail);
    let rows = answer_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["done"], true);
    assert_eq!(rows[0]["attested_by"], "chat:+15550001111:g-3");

    let mut http = ScriptedHttp::default().ok(r#"{"status":200,"data":[]}"#);
    let mut t = transport_for(&s, &mut http);
    let tick = tick_chat(&[], &mut [(&s, &mut *t)], dir.path(), future(), false);
    drop(t);
    assert_eq!(tick.closed, 1);
    let body: serde_json::Value =
        serde_json::from_str(http.calls[0].2.as_deref().unwrap()).unwrap();
    assert_eq!(body["message"], "Closed: q-pin");
}
