use super::*;
use gpui::TestAppContext;
use std::os::unix::net::UnixStream;

#[gpui::test]
fn remote_window_keys_paste_tabs_and_resize_never_write(cx: &mut TestAppContext) {
    fno::ui::keys::install(fno::ui::keys::Keymap::default());
    let (client, mut peer) = UnixStream::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let (root, cx) = cx.add_window_view(|window, cx| {
        let mut root = Root::unstarted(
            "watch-test".into(),
            MainView::Terminal,
            None,
            HashSet::new(),
            GroupBy::Workspaces,
            None,
            None,
            None,
            Metrics {
                font: gpui::font("Menlo"),
                font_size: px(13.0),
                cell: size(px(8.0), px(16.0)),
            },
            window,
            cx,
        );
        root.target = crate::link::Target::Remote {
            host: fno::app_api::gateway_dial::PairedHost {
                name: "remote-test".into(),
                host: "remote-test".into(),
                port: 443,
                path: "/gateway".into(),
                gateway_public: [0; 32],
                device_private: [0; 32],
                session: "watch-test".into(),
                paired_at: 0,
            },
            session: "watch-test".into(),
        };
        root.link = Some(Link::over(client));
        root
    });
    cx.update(|window, cx| {
        let focus = root.read(cx).focus.clone();
        window.focus(&focus, cx);
        window.refresh();
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("x enter ctrl-b c");
    cx.write_to_clipboard(ClipboardItem::new_string("must not send".into()));
    cx.simulate_keystrokes("cmd-v enter");
    root.update(cx, |root, _| {
        root.main = MainView::Chat;
    });
    cx.simulate_keystrokes("cmd-v enter");
    root.update(cx, |root, _| {
        assert!(root.chat.key.is_none());
        assert!(root.chat.draft.text().is_empty());
        assert!(root.chat.pending.is_empty());
        root.layout.focus = 7;
        root.layout.agents.push(proto::AgentRow {
            name: "focused".into(),
            pane_id: Some(7),
            harness: Some("codex".into()),
            harness_session_id: Some("focused-session".into()),
            ..Default::default()
        });
        root.chat.key = Some(SessionKey {
            harness: "codex".into(),
            session_id: "focused-session".into(),
            subagent: None,
        });
    });
    cx.simulate_keystrokes("cmd-v enter");
    root.update(cx, |root, _| {
        assert_eq!(
            root.chat.key.as_ref().unwrap().session_id,
            "focused-session"
        );
        assert!(root.chat.draft.text().is_empty());
        assert!(root.chat.pending.is_empty());
        assert!(root.launch.state.draft.text().is_empty());
        root.main = MainView::Terminal;
    });
    cx.simulate_resize(size(px(900.0), px(600.0)));
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        root.act(Action::Send(Command::NewTab), cx);
        assert!(root.link.is_some());
        assert!(root.chat.pending.is_empty());
        assert!(root.notice.as_deref().unwrap().contains("only watches"));
    });
    assert!(proto::read_msg_sync::<_, ClientMsg>(&mut peer).is_err());
}
