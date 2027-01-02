use super::testkit::*;
use super::*;

/// A channel in memory: sends get refs m1, m2...; inbound is staged.
#[derive(Default)]
struct FakeChat {
    sent: Vec<String>,
    replies: Vec<(String, String)>,
    inbound: Vec<Inbound>,
}

impl ChatTransport for FakeChat {
    fn send(&mut self, text: &str, _buttons: &[(String, String)]) -> Sent {
        self.sent.push(text.to_string());
        Sent::Posted(format!("m{}", self.sent.len()))
    }
    fn reply(&mut self, external_ref: &str, text: &str) -> Sent {
        self.replies.push((external_ref.into(), text.into()));
        Sent::Posted(String::new())
    }
    fn poll(&mut self, _cursor: &str, _open: &[String]) -> Result<(Vec<Inbound>, String), String> {
        Ok((std::mem::take(&mut self.inbound), "c1".into()))
    }
}

fn reply(from: &str, to: &str, text: &str) -> Inbound {
    Inbound {
        id: format!("in-{text}"),
        sender: from.into(),
        text: text.into(),
        reply_to: Some(to.into()),
        ..Default::default()
    }
}

/// AC3, AC4, AC5, AC9, AC16: two beats post once; the lane's own
/// messages, a stranger, an option off the question and an unmapped
/// message land nothing (each stranger or bad option gets one refusal
/// in the thread, the unmapped one a hint naming the open ids); then a
/// threaded `2` lands exactly one row. A row for another machine loads
/// nothing and is named.
#[test]
fn a_threaded_reply_answers_and_nothing_else_does() {
    let _root = crate::paths::DeclaredRoot::declare("chat_core");
    let dir = tempfile::tempdir().unwrap();
    let items = vec![question()];
    let s = sink(ChatKind::Telegram);
    let mut chat = FakeChat::default();
    tick_chat(&items, &mut [(&s, &mut chat)], dir.path(), future(), false);
    for text in [
        render_item(&items[0]),
        "Recorded: option 1 (chat) for q-9".into(),
    ] {
        let mut own = reply("42", "m1", &text);
        own.from_self = true;
        chat.inbound.push(own);
    }
    chat.inbound.push(reply("7", "m1", "1"));
    chat.inbound.push(reply("42", "m1", "5"));
    chat.inbound.push(Inbound {
        id: "x".into(),
        sender: "42".into(),
        text: "hello".into(),
        ..Default::default()
    });
    let t = tick_chat(&items, &mut [(&s, &mut chat)], dir.path(), future(), false);
    assert_eq!(t.answered, 0);
    assert!(answer_rows().is_empty());
    assert_eq!(chat.replies.len(), 2, "{:?}", chat.replies);
    assert!(chat
        .replies
        .iter()
        .all(|(r, t)| r == "m1" && t.starts_with("Not recorded")));
    assert_eq!(chat.sent.len(), 2, "one post and one hint: {:?}", chat.sent);
    assert!(chat.sent[1].ends_with("Open: q-9"), "{:?}", chat.sent);

    chat.inbound.push(reply("42", "m1", "2"));
    let t = tick_chat(&items, &mut [(&s, &mut chat)], dir.path(), future(), false);
    assert_eq!(chat.sent.len(), 2, "no second post");
    assert_eq!(t.answered, 1);
    let rows = answer_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["option"], 2);
    assert_eq!(rows[0]["sink"], "chat");
    assert_eq!(rows[0]["mapped_by"], "attention_chat");
    assert!(chat.replies[2].1.starts_with("Recorded: option 2"));

    let other = vec![serde_json::json!({
        "name": "tg", "type": "telegram", "machine": "other-mac",
        "chat_id": 5, "allow": [42], "token_env": "T",
    })];
    let (sinks, refused, skipped) = parse_chat_rows(&other, "this-mac", &|_| Some("t".into()));
    assert!(sinks.is_empty() && refused.is_empty());
    assert_eq!(
        skipped,
        vec!["chat: tg runs on machine other-mac, not this one"]
    );
    let (sinks, _, _) = parse_chat_rows(&other, "other-mac", &|_| Some("t".into()));
    assert_eq!(
        (sinks[0].target.as_str(), sinks[0].allow[0].as_str()),
        ("5", "42")
    );
}
