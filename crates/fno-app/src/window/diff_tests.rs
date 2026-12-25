//! The diff view in a real window: clicks and keystrokes in, comments and
//! wire messages out. Every `keeps_*` test guards words the user typed.

use std::collections::HashSet;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use fno::proto::chat_event::SessionKey;
use fno::proto::pane_input::PaneInputResult;
use fno::proto::{self, ClientMsg, Command};
use gpui::{px, size, Entity, Modifiers, TestAppContext, VisualTestContext};

use super::remote_tests::remote_root;
use super::{MainView, Root};
use crate::app_state::GroupBy;
use crate::diff_view;
use crate::grid::Metrics;
use crate::link::{Event, Layout, Link, Target};
use crate::right_pane::parse_diff;

fn session(id: &str) -> SessionKey {
    SessionKey {
        harness: "claude".into(),
        session_id: id.into(),
        subagent: None,
    }
}

/// Two workers side by side, `alpha` in pane 1 with the focus and `beta`
/// in pane 2.
fn two_workers() -> Layout {
    let rect = |x| fno::tree::Rect {
        x,
        y: 0,
        rows: 24,
        cols: 40,
    };
    let row = |pane, id: &str| proto::AgentRow {
        name: id.into(),
        pane_id: Some(pane),
        harness: Some("claude".into()),
        harness_session_id: Some(id.into()),
        ..Default::default()
    };
    Layout {
        panes: vec![(1, rect(0)), (2, rect(40))],
        focus: 1,
        agents: vec![row(1, "alpha"), row(2, "beta")],
        ..Layout::default()
    }
}

/// A focused window on a stand-in mux: what it sends reads off `server`.
fn window(cx: &mut TestAppContext) -> (Entity<Root>, UnixStream, &mut VisualTestContext) {
    let (client, server) = UnixStream::pair().unwrap();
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
            "diff-test".into(),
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
        root.layout = two_workers();
        window.focus(&root.focus, cx);
        root
    });
    cx.run_until_parked();
    (root, server, cx)
}

/// Open `id`'s diff through the real door, with the demo diff as its read.
fn open(root: &Entity<Root>, cx: &mut VisualTestContext, id: &str) {
    cx.update(|_, cx| {
        root.update(cx, |root, cx| {
            diff_view::open(root, session(id), format!("/no-repo/{id}"), cx);
            root._diff = None;
            let v = root.diff.as_mut().unwrap();
            v.reading = false;
            v.diff = Some(Ok(parse_diff(diff_view::DEMO_DIFF)));
            cx.notify();
        })
    });
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"))
        .center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn comments(root: &Entity<Root>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| {
        let v = root.read(cx).diff.as_ref().unwrap();
        v.queue.rows().iter().map(|c| c.text.clone()).collect()
    })
}

fn draft(root: &Entity<Root>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| {
        let v = root.read(cx).diff.as_ref().unwrap();
        v.draft.text().to_string()
    })
}

/// The next pane text the window sends. A window that focuses the worker's
/// pane first gets the reply a server gives: that pane's modes, then the
/// layout that assumes them.
fn sent_text(
    root: &Entity<Root>,
    cx: &mut VisualTestContext,
    server: &mut UnixStream,
) -> proto::pane_input::PaneInputRequest {
    for _ in 0..20 {
        match proto::read_msg_sync::<_, ClientMsg>(server) {
            Ok(ClientMsg::PaneInput(req)) => return req,
            Ok(ClientMsg::Command(Command::FocusPane(pane))) => {
                let modes: &[u8] = if pane == 2 {
                    b"\x1b[?2004h"
                } else {
                    b"\x1b[?2004l"
                };
                let layout = Layout {
                    focus: pane,
                    ..two_workers()
                };
                apply(
                    root,
                    cx,
                    vec![Event::Modes(modes.to_vec()), Event::Layout(layout)],
                );
            }
            Ok(_) => {}
            Err(e) => panic!("no pane text reached the server: {e}"),
        }
    }
    panic!("no pane text in 20 messages");
}

fn apply(root: &Entity<Root>, cx: &mut VisualTestContext, events: Vec<Event>) {
    cx.update(|_, cx| root.update(cx, |root, cx| root.apply(events, cx)));
    cx.run_until_parked();
}

#[gpui::test]
fn keeps_comments_and_the_draft_across_a_diff_switch(cx: &mut TestAppContext) {
    let (root, _server, cx) = window(cx);
    open(&root, cx, "alpha");
    click(cx, "diff-line-3");
    cx.simulate_keystrokes("o n e enter");
    click(cx, "diff-line-4");
    cx.simulate_keystrokes("h a l f");
    open(&root, cx, "beta");
    assert!(comments(&root, cx).is_empty(), "beta has its own comments");
    open(&root, cx, "alpha");
    assert_eq!(comments(&root, cx), ["one"]);
    assert_eq!(draft(&root, cx), "half");
}

#[gpui::test]
fn keeps_comments_across_a_host_switch_and_a_restart(cx: &mut TestAppContext) {
    // Returning to This Mac starts the real HQ poll thread.
    cx.executor().allow_parking();
    let mut far = None;
    cx.add_window_view(|window, cx| {
        let root = remote_root(window, cx);
        far = Some(root.target.clone());
        root
    });
    {
        let (root, _server, cx) = window(cx);
        open(&root, cx, "alpha");
        click(cx, "diff-line-3");
        cx.simulate_keystrokes("o n e enter");
        cx.update(|_, cx| {
            root.update(cx, |root, cx| {
                root.switch_target(far.take().unwrap(), cx);
                root.switch_target(Target::local("diff-test"), cx);
            })
        });
        open(&root, cx, "alpha");
        assert_eq!(comments(&root, cx), ["one"], "after a host switch");
    }
    let (root, _server, cx) = window(cx);
    open(&root, cx, "alpha");
    assert_eq!(comments(&root, cx), ["one"], "after a restart");
}

#[gpui::test]
fn keeps_the_draft_when_a_row_or_the_composer_is_clicked(cx: &mut TestAppContext) {
    let (root, _server, cx) = window(cx);
    open(&root, cx, "alpha");
    click(cx, "diff-line-3");
    cx.simulate_keystrokes("h a l f");
    click(cx, "diff-composer");
    assert_eq!(draft(&root, cx), "half", "a click in the composer");
    click(cx, "diff-line-4");
    let drafts = [draft(&root, cx), comments(&root, cx).concat()].concat();
    assert_eq!(drafts, "half", "a click on another row");
}

#[gpui::test]
fn keeps_comments_when_the_server_refuses_the_send(cx: &mut TestAppContext) {
    let (root, mut server, cx) = window(cx);
    open(&root, cx, "alpha");
    click(cx, "diff-line-3");
    cx.simulate_keystrokes("o n e enter");
    click(cx, "diff-send");
    let req = sent_text(&root, cx, &mut server);
    let refused = PaneInputResult {
        request_id: req.request_id,
        pane_id: req.pane,
        result: Err("busy: relay".into()),
    };
    assert!(refused.result.is_err());
    assert_eq!(comments(&root, cx), ["one"]);
}

/// The pane with the focus takes no bracketed paste; the chosen worker's
/// does. Its two-line message must arrive as one paste.
#[gpui::test]
fn keeps_newlines_for_a_worker_that_is_not_focused(cx: &mut TestAppContext) {
    let (root, mut server, cx) = window(cx);
    open(&root, cx, "beta");
    click(cx, "diff-line-3");
    cx.simulate_keystrokes("o n e enter");
    click(cx, "diff-send");
    let req = sent_text(&root, cx, &mut server);
    let text = String::from_utf8(req.bytes).unwrap();
    assert_eq!(req.pane, 2);
    assert!(text.starts_with("\x1b[200~"), "not one paste: {text:?}");
    assert!(text.contains('\r'), "newlines flattened: {text:?}");
}
