//! The window's key path under gpui's test harness. `simulate_keystrokes`
//! runs `Window::dispatch_keystroke`: on_key first, then the input handler
//! for a key it lets through, the path a real keyboard takes.

use std::collections::HashSet;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use fno::proto::{self, ClientMsg, Command};
use gpui::{px, size, TestAppContext};

use super::{MainView, Root};
use crate::app_state::GroupBy;
use crate::grid::Metrics;
use crate::link::Link;

/// The next message the window wrote to its link, past the Resize a paint
/// may send; None once the read times out.
fn next_key_msg(server: &mut UnixStream) -> Option<ClientMsg> {
    loop {
        match proto::read_msg_sync::<_, ClientMsg>(server) {
            Ok(ClientMsg::Resize { .. }) => continue,
            Ok(msg) => return Some(msg),
            Err(_) => return None,
        }
    }
}

/// Without the chord_in_flight branch in replace_text_in_range, the `c`
/// after ctrl-b reaches the pane as Input(b"c") and the second read fails.
#[gpui::test]
fn a_text_key_after_the_prefix_runs_the_command(cx: &mut TestAppContext) {
    // install keeps the first map, so the machine's config cannot move the
    // prefix off ctrl-b.
    fno::ui::keys::install(fno::ui::keys::Keymap::default());
    let (client, mut server) = UnixStream::pair().unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let (root, cx) = cx.add_window_view(|window, cx| {
        let metrics = Metrics {
            font: gpui::font("Menlo"),
            font_size: px(13.0),
            cell: size(px(8.0), px(16.0)),
        };
        let mut root = Root::unstarted(
            "key-test".to_string(),
            MainView::Terminal,
            None,
            HashSet::new(),
            GroupBy::Workspaces,
            None,
            metrics,
            window,
            cx,
        );
        root.link = Some(Link::over(client));
        root
    });
    // The input handler registers at paint, and only for the focused root.
    cx.update(|window, cx| {
        let root = root.read(cx);
        assert!(!crate::start::visible(root) && !root.launch.open);
        let focus = root.focus.clone();
        window.focus(&focus, cx);
        window.refresh();
    });
    cx.run_until_parked();

    cx.simulate_keystrokes("c");
    assert_eq!(
        next_key_msg(&mut server),
        Some(ClientMsg::Input(b"c".to_vec())),
        "plain typing is pane input"
    );

    cx.simulate_keystrokes("ctrl-b c");
    assert_eq!(
        next_key_msg(&mut server),
        Some(ClientMsg::Command(Command::NewTab)),
        "prefix then c opens a tab"
    );
    assert_eq!(
        next_key_msg(&mut server),
        None,
        "the chord's c never reaches the pane"
    );
}

/// Work shows an open question over the message row. A pick sends nothing,
/// and typed words go to the row until a click into the question's field.
#[gpui::test]
fn a_question_on_the_work_page_takes_keys_only_in_its_field(cx: &mut TestAppContext) {
    use crate::hq_page::{Act, DemoFleet, Item};
    use crate::window::Action;

    let (root, cx) = cx.add_window_view(|window, cx| {
        let metrics = Metrics {
            font: gpui::font("Menlo"),
            font_size: px(13.0),
            cell: size(px(8.0), px(16.0)),
        };
        let mut root = Root::unstarted(
            "work-test".into(),
            MainView::Orchestration,
            None,
            HashSet::new(),
            GroupBy::Workspaces,
            None,
            metrics,
            window,
            cx,
        );
        root.board = DemoFleet::new(10, 1_794_096_000).board;
        window.focus(&root.focus, cx);
        root
    });
    cx.run_until_parked();
    let act = |cx: &mut gpui::VisualTestContext, act: Act| {
        cx.update(|_, cx| root.update(cx, |root, cx| root.act(Action::Hq(act), cx)));
        cx.run_until_parked();
    };
    act(cx, Act::OpenItem(Item::Question("q-0".into())));
    act(cx, Act::Pick(2));
    cx.simulate_keystrokes("h i");
    cx.update(|_, cx| {
        let root = root.read(cx);
        assert_eq!(root.board_draft.text(), "hi");
        let sheet = root.answer.as_ref().unwrap();
        assert_eq!((sheet.pick, sheet.draft.text()), (Some(2), ""));
        assert!(root.answers.is_empty(), "a pick alone sends nothing");
    });
    act(cx, Act::TypeAnswer);
    cx.simulate_keystrokes("n o");
    act(cx, Act::TypeMessage);
    cx.simulate_keystrokes("x");
    cx.update(|_, cx| {
        let root = root.read(cx);
        assert_eq!(root.answer.as_ref().unwrap().draft.text(), "no");
        assert_eq!(root.board_draft.text(), "hix");
    });

    // The arrows move the page's rows, but never out from under typed words.
    cx.update(|_, cx| root.update(cx, |root, _| root.board_draft = Default::default()));
    act(cx, Act::TypeAnswer);
    cx.simulate_keystrokes("down up");
    cx.update(|_, cx| {
        let sheet = root.read(cx).answer.as_ref().unwrap();
        assert_eq!((sheet.id.as_str(), sheet.draft.text()), ("q-0", "no"));
    });

    // Back at the list in one pane, the question is off screen: it gets no key.
    cx.simulate_resize(size(px(760.0), px(700.0)));
    cx.run_until_parked();
    act(cx, Act::CloseItem);
    cx.simulate_keystrokes("y");
    cx.update(|_, cx| {
        let root = root.read(cx);
        assert_eq!(root.answer.as_ref().unwrap().draft.text(), "no");
        assert_eq!(root.board_draft.text(), "y");
    });
}

#[gpui::test]
fn dropped_files_stay_in_order_and_all_reach_the_pane(cx: &mut TestAppContext) {
    use fno::proto::chat_event::SessionKey;
    use gpui::{ExternalPaths, FileDropEvent};

    let dir = std::env::temp_dir().join(format!("fno-drop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths: Vec<_> = ["one.pdf", "Screenshot 12.00\u{202f}PM.png", "three.xyz"]
        .iter()
        .map(|name| dir.join(name))
        .collect();
    for path in &paths {
        std::fs::write(path, b"fixture").unwrap();
    }
    let (client, mut server) = UnixStream::pair().unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let (root, cx) = cx.add_window_view(|window, cx| {
        let metrics = Metrics {
            font: gpui::font("Menlo"),
            font_size: px(13.0),
            cell: size(px(8.0), px(16.0)),
        };
        let mut root = Root::unstarted(
            "drop-test".into(),
            MainView::Chat,
            None,
            HashSet::new(),
            GroupBy::Workspaces,
            None,
            metrics,
            window,
            cx,
        );
        root.link = Some(Link::over(client));
        root.chat.key = Some(SessionKey {
            harness: "claude".into(),
            session_id: "drop-session".into(),
            subagent: None,
        });
        root.layout.focus = 1;
        root.layout.panes.push((
            1,
            fno::tree::Rect {
                x: 0,
                y: 0,
                rows: 24,
                cols: 80,
            },
        ));
        root.layout.agents.push(proto::AgentRow {
            pane_id: Some(1),
            harness: Some("claude".into()),
            harness_session_id: Some("drop-session".into()),
            ..Default::default()
        });
        window.focus(&root.focus, cx);
        root
    });
    cx.run_until_parked();
    let position = cx.update(|_, cx| root.read(cx).chat.composer.get().center());
    cx.simulate_event(FileDropEvent::Entered {
        position,
        paths: ExternalPaths(paths.clone().into_iter().collect()),
    });
    cx.run_until_parked();
    cx.simulate_event(FileDropEvent::Submit { position });
    cx.run_until_parked();
    for selector in ["chat-file-0", "chat-file-1", "chat-file-2"] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "missing chip {selector}"
        );
    }
    cx.update(|_, cx| {
        let files = root.read(cx).chat.draft.files();
        assert_eq!(
            files
                .iter()
                .filter_map(|a| a.path.clone())
                .collect::<Vec<_>>(),
            paths
        );
    });
    cx.simulate_event(FileDropEvent::Entered {
        position,
        paths: ExternalPaths(paths.clone().into_iter().collect()),
    });
    cx.simulate_event(FileDropEvent::Submit { position });
    cx.run_until_parked();
    cx.update(|_, cx| assert_eq!(root.read(cx).chat.draft.files().len(), 3));
    cx.simulate_keystrokes("enter");
    let Some(ClientMsg::PaneInput(sent)) = next_key_msg(&mut server) else {
        panic!("drop send did not reach pane")
    };
    let expected = paths
        .iter()
        .map(|p| format!("\"{}\"", p.to_str().unwrap()))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(String::from_utf8(sent.bytes).unwrap().contains(&expected));
    std::fs::remove_dir_all(dir).unwrap();
}
