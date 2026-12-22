use super::*;
use gpui::TestAppContext;
use std::os::unix::net::UnixStream;

fn remote_root(window: &mut Window, cx: &mut Context<Root>) -> Root {
    let mut root = Root::unstarted(
        "test".into(),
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
            name: "demo-host".into(),
            host: "demo-host".into(),
            port: 443,
            path: "/gateway".into(),
            gateway_public: [0; 32],
            device_private: [0; 32],
            session: "test".into(),
            paired_at: 0,
        },
        session: "test".into(),
    };
    root
}

#[gpui::test]
fn remote_actions_refuse_local_reads_and_launches(cx: &mut TestAppContext) {
    let (client, mut server) = UnixStream::pair().unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let (root, cx) = cx.add_window_view(|window, cx| {
        let mut root = remote_root(window, cx);
        root.link = Some(Link::over(client));
        root
    });
    root.update(cx, |root, cx| {
        for action in [
            Action::OpenLaunch(None),
            Action::NewWorker(1),
            Action::OpenDiff,
            Action::Show(MainView::Mods),
            Action::Show(MainView::Inbox),
            Action::Mail("hello".into()),
            Action::SubmitLaunch,
            Action::SendChat,
        ] {
            root.act(action, cx);
        }
        assert!(!root.launch.open);
        assert!(root.diff.is_none());
        assert!(root.poller.is_none());
        assert_eq!(root.main, MainView::Terminal);
        assert!(root.notice.as_deref().unwrap().contains("only watches"));
    });
    assert!(proto::read_msg_sync::<_, ClientMsg>(&mut server).is_err());
}

#[gpui::test]
fn remote_row_focus_follows_chat_without_mux_focus(cx: &mut TestAppContext) {
    let (client, mut server) = UnixStream::pair().unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let (root, cx) = cx.add_window_view(|window, cx| {
        let mut root = remote_root(window, cx);
        root.link = Some(Link::over(client));
        root.layout.focus = 1;
        root.layout.agents.push(proto::AgentRow {
            name: "agent".into(),
            pane_id: Some(2),
            harness: Some("codex".into()),
            harness_session_id: Some("remote-session".into()),
            ..Default::default()
        });
        root
    });
    root.update(cx, |root, cx| {
        root.act(Action::Send(Command::FocusPane(2)), cx);
        assert_eq!(root.layout.focus, 2);
        assert_eq!(
            chat::focused_key(root).unwrap().session_id,
            "remote-session"
        );
        assert!(root.link.is_some());
    });
    assert!(proto::read_msg_sync::<_, ClientMsg>(&mut server).is_err());
}
