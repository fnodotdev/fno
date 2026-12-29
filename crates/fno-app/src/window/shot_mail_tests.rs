use super::remote_tests::remote_root;
use super::*;
use fno::proto::chat_event::SessionKey;
use gpui::TestAppContext;

/// `root_for_shot` stores `--shot-mail`'s wanted state on `Root` rather
/// than seeding it at construction, because the chat key is not set until
/// the first `sync_chat` (the world's first layout has not landed yet at
/// construction time). This exercises `seed_shot_mail` directly against
/// that ordering: a no-op before a key exists, seeded once one does.
#[gpui::test]
fn seed_shot_mail_is_a_no_op_until_the_chat_key_is_set(cx: &mut TestAppContext) {
    let (root, cx) = cx.add_window_view(|window, cx| remote_root(window, cx));
    root.update(cx, |root, _cx| {
        assert!(root.chat.key.is_none());
        root.seed_shot_mail(crate::MailShot::Sent);
        assert!(
            root.chat_mail.is_empty(),
            "no chat key yet: there is nothing to key the seed on"
        );

        let key = SessionKey {
            harness: "claude".into(),
            session_id: "demo".into(),
            subagent: None,
        };
        root.chat.switch(Some(key.clone()), "");
        root.seed_shot_mail(crate::MailShot::Pasted);
        let pending = root
            .chat_mail
            .get(&key)
            .expect("seeded once the key is set");
        match &pending.state {
            MailState::Pasted(text) => assert!(
                text.contains("pasted") && !text.contains("sent"),
                "a paste fallback with no delivery confirmation must not claim a send: {text:?}"
            ),
            other => panic!("expected Pasted, got {other:?}"),
        }
    });
}
