use super::*;
use gpui::TestAppContext;
use std::os::unix::net::UnixStream;

#[gpui::test]
fn remote_reconnect_ignores_late_target_and_stops_on_certificate(cx: &mut TestAppContext) {
    let (root, cx) = cx.add_window_view(|window, cx| {
        let mut root = Root::unstarted(
            "reconnect-test".into(),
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
                session: "reconnect-test".into(),
                paired_at: 0,
            },
            session: "reconnect-test".into(),
        };
        root
    });
    root.update(cx, |root, cx| {
        root.target_generation = 2;
        root.chat.key = Some(SessionKey {
            harness: "codex".into(),
            session_id: "remote-agent".into(),
            subagent: None,
        });
        root.chat.conv.events = 42;
        let (generation, target, key, from_seq) = root.chat_request().unwrap();
        assert_eq!(from_seq, 42);
        assert_eq!(target.remote_name(), Some("remote-test"));
        assert!(root.chat_request_current(generation, &key));
        root.target_generation += 1;
        assert!(!root.chat_request_current(generation, &key));
        root.target_generation = 2;
        root.closed = Some("current host".into());
        let (client, mut peer) = UnixStream::pair().unwrap();
        let _cloned_reader = client.try_clone().unwrap();
        let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        root.adopt_target_link(1, Ok((Link::over(client), rx)), cx);
        assert!(root.link.is_none());
        assert_eq!(root.closed.as_deref(), Some("current host"));
        let mut byte = [0];
        assert_eq!(std::io::Read::read(&mut peer, &mut byte).unwrap(), 0);
        root.apply(vec![Event::Closed("device revoked".into())], cx);
        assert!(root._retry.is_some());
        root._retry = None;
        root.retry_attempt = 0;
        for (attempt, seconds) in [1, 2, 4, 8, 15, 30, 30].into_iter().enumerate() {
            assert_eq!(
                super::attach::retry_delay(attempt),
                Duration::from_secs(seconds)
            );
        }
        root.adopt_target_link(
            2,
            Err(crate::link::LinkError::Gateway(
                fno::app_api::gateway_dial::DialError::Unreachable(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "sleep",
                )),
            )),
            cx,
        );
        assert!(root._retry.is_some());
        assert_eq!(root.retry_attempt, 1);
        assert_eq!(root.watching_host(), Some("remote-test"));
        assert_eq!(root.chat.conv.events, 42);
        root._retry = None;
        root.adopt_target_link(
            2,
            Err(crate::link::LinkError::Write {
                what: "first layout",
                source: proto::ProtoError::Closed,
            }),
            cx,
        );
        assert!(root._retry.is_some());
        root._retry = None;
        root.adopt_target_link(
            2,
            Err(crate::link::LinkError::Gateway(
                fno::app_api::gateway_dial::DialError::Gateway(
                    fno::app_api::gateway_dial::LinkError::WebSocket(std::io::Error::new(
                        std::io::ErrorKind::ConnectionReset,
                        "upgrade reset",
                    )),
                ),
            )),
            cx,
        );
        assert!(root._retry.is_some());
        root._retry = None;
        root.adopt_target_link(
            2,
            Err(crate::link::LinkError::Gateway(
                fno::app_api::gateway_dial::DialError::Certificate("wrong name".into()),
            )),
            cx,
        );
        assert!(root._retry.is_none());
        assert!(root.closed.as_deref().unwrap().contains("certificate"));
        for error in [
            crate::link::LinkError::Gateway(fno::app_api::gateway_dial::DialError::Gateway(
                fno::app_api::gateway_dial::LinkError::Refused("device revoked".into()),
            )),
            crate::link::LinkError::TooOld(crate::link::ServerTooOld {
                session: "remote-test".into(),
                found: Some(130),
                need: 131,
            }),
        ] {
            root.adopt_target_link(2, Err(error), cx);
            assert!(root._retry.is_none());
            assert_eq!(root.watching_host(), Some("remote-test"));
        }
        let (client, _peer) = UnixStream::pair().unwrap();
        let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(root._chat.is_none());
        root.adopt_target_link(2, Ok((Link::over(client), rx)), cx);
        assert!(root._chat.is_some(), "adoption restarts unchanged chat key");
        root._chat = None;
        assert!(root.link.is_some());
        assert_eq!(root.retry_attempt, 0);
        assert!(root.closed.is_none());
        assert_eq!(root.watching_host(), Some("remote-test"));
        assert_eq!(root.chat.conv.events, 42);
        assert_eq!(root.chat_request().unwrap().3, 42);
        assert_eq!(root.chat.key.as_ref().unwrap().session_id, "remote-agent");
    });
}
