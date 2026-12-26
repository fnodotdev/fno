use super::*;
use gpui::TestAppContext;
use std::os::unix::net::UnixStream;

pub(super) fn remote_root(window: &mut Window, cx: &mut Context<Root>) -> Root {
    let mut root = Root::unstarted(
        "test".into(),
        MainView::Terminal,
        None,
        HashSet::new(),
        GroupBy::Workspaces,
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
    // Returning to This Mac starts the real HQ poll thread.
    cx.executor().allow_parking();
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
        for (action, name) in [
            (Action::OpenLaunch(None), "Starting a worker"),
            (Action::NewWorker(1), "Starting a worker"),
            (Action::OpenDiff, "The diff"),
            (Action::Show(MainView::Mods), "Mods"),
            (Action::Show(MainView::Inbox), "Inbox"),
            (Action::Mail("hello".into()), "Mailing a lead"),
            (Action::SubmitLaunch, "Starting a worker"),
            (Action::SendChat, "Sending a message"),
        ] {
            root.notice = None;
            root.act(action, cx);
            assert_eq!(
                root.notice.as_deref().unwrap(),
                format!("{name} is not available: this window only watches demo-host.")
            );
            assert!(root.corner_toast().is_some());
        }
        let mut menu = mux_modes::RowMenu::of(None);
        menu.items = vec![(
            "Pin",
            MenuAct::Shell(vec!["must-not-run".into()], "bad".into()),
            false,
        )];
        root.row_menu = Some(menu);
        root.notice = None;
        root.row_menu_run(0, cx);
        assert!(root.notice.as_deref().unwrap().contains("only watches"));
        assert!(root.corner_toast().is_some());
        root.notice = None;
        root.run_agent_tool(vec!["must-not-run".into()], "bad".into(), cx);
        assert!(root.notice.as_deref().unwrap().contains("only watches"));
        assert!(root.corner_toast().is_some());
        root.submit_launch(cx);
        root.submit_chat(cx);
        root.paste_clipboard(cx);
        root.paste(cx);
        root.add_project_path("/must-not-write".into(), cx);
        assert!(root.chat.pending.is_empty());
        assert!(!root.launch.open);
        assert!(root.diff.is_none());
        assert!(root.poller.is_none());
        assert_eq!(root.main, MainView::Terminal);
        assert!(root.notice.as_deref().unwrap().contains("only watches"));
        assert!(root.corner_toast().is_some());
    });
    root.update(cx, |root, cx| {
        // Only a removed host swaps Reconnect for Use This Mac.
        root.closed = Some("demo-host disconnected. Reconnecting…".into());
        assert!(!root.host_removed());
        root.closed = Some(removed_elsewhere("demo-host"));
        assert!(root.host_removed());
        let watched = root.target.clone();
        root.rename = Some(mux_modes::Rename::for_agent("old-agent".into()));
        root.switch_target(watched, cx);
        assert!(root.rename.is_none());
        root.rename = Some(mux_modes::Rename::for_agent("old-agent".into()));
        root.switch_target(crate::link::Target::local("board-return-test"), cx);
        assert!(
            root.rename.is_none(),
            "switching targets closes an open rename"
        );
        assert!(
            root.poller.is_some(),
            "returning to This Mac starts an immediate board read"
        );
        assert!(root._hq.is_some());
        let rows = crate::left_pane::window_rows(root, 0);
        assert!(rows.iter().any(|row| matches!(row,
            crate::left_pane::Row::Item { label, .. } if label == "Questions")));
        assert!(rows.iter().any(|row| matches!(
            row,
            crate::left_pane::Row::Header {
                title: "Machines",
                ..
            }
        )));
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
        root.group_by = GroupBy::Machine;
        let rows = crate::left_pane::window_rows(root, 0);
        assert!(rows.iter().any(|row| matches!(row,
            crate::left_pane::Row::Group { title, .. } if title == "demo-host")));
        assert!(!rows.iter().any(|row| matches!(
            row,
            crate::left_pane::Row::Header {
                title: "Questions" | "Machines",
                ..
            }
        )));
        assert!(!rows.iter().any(|row| matches!(row,
            crate::left_pane::Row::Item { label, .. } if label.starts_with("Questions"))));
        assert!(!rows.iter().any(|row| matches!(row,
            crate::left_pane::Row::Group { title, .. } if title == "this machine")));
        root.act(Action::Send(Command::FocusPane(2)), cx);
        assert_eq!(root.layout.focus, 2);
        assert_eq!(
            chat::focused_key(root).unwrap().session_id,
            "remote-session"
        );
        assert!(root.link.is_some());
        root.layout.agents.first_mut().unwrap().badge = Some(proto::AgentBadge::Blocked);
        root.layout.focus = 1;
        root.focus_next_waiting(cx);
        assert_eq!(root.layout.focus, 2);
        assert!(root.corner_toast().is_some());
        let later = root.layout.clone();
        root.apply(vec![Event::Layout(Layout { focus: 1, ..later })], cx);
        assert_eq!(root.layout.focus, 2);
        root.layout.agents.push(proto::AgentRow {
            name: "paneless".into(),
            harness: Some("codex".into()),
            harness_session_id: Some("paneless-session".into()),
            ..Default::default()
        });
        let action = crate::left_pane::agent_row_action(root.layout.agents.last().unwrap());
        root.act(action, cx);
        assert_eq!(root.pinned.as_ref().unwrap().session_id, "paneless-session");
        assert_eq!(
            root.chat.key.as_ref().unwrap().session_id,
            "paneless-session"
        );
    });
    assert!(proto::read_msg_sync::<_, ClientMsg>(&mut server).is_err());
}

#[test]
fn local_launch_choice_preserves_the_started_constructor() {
    let constructor =
        launch_window::root_constructor(&crate::link::Target::local("constructor-test"));
    assert!(std::ptr::fn_addr_eq(
        constructor,
        Root::new as launch_window::RootConstructor
    ));
}
