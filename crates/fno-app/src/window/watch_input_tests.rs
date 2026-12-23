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
        let mut root = super::remote_tests::remote_root(window, cx);
        root.link = Some(Link::over(client));
        root
    });
    cx.update(|window, cx| {
        let focus = root.read(cx).focus.clone();
        window.focus(&focus, cx);
        window.refresh();
    });
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        root.layout = Layout {
            active_squad: 1,
            focus: 7,
            squads: vec![proto::SquadMeta {
                id: 1,
                name: "watch".into(),
                canonical_cwd: String::new(),
                project: None,
                active_tab: 0,
                panes: 0,
                tabs: vec![proto::TabMeta {
                    id: 9,
                    name: "original".into(),
                    named: true,
                    panes: Vec::new(),
                }],
            }],
            ..Layout::default()
        };
        root.rename_tab(9, cx);
        assert!(root.rename.is_none());
        assert!(root.corner_toast().is_some());
        root.rename_open(cx);
        assert!(root.rename.is_none());
        root.rename = Some(mux_modes::Rename::for_agent("stale-agent".into()));
    });
    cx.simulate_keystrokes("enter");
    root.update(cx, |root, _| assert!(root.rename.is_none()));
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
