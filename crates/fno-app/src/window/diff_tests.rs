//! The diff view in a real window: clicks and keystrokes in, comments and
//! wire messages out. Every `keeps_*` test guards words the user typed.

use std::collections::HashSet;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use fno::proto::chat_event::SessionKey;
use fno::proto::pane_input::{PaneInputRequest, PaneInputResult};
use fno::proto::{self, ClientMsg, Command};
use gpui::{px, size, Entity, Modifiers, TestAppContext, VisualTestContext};

use super::remote_tests::remote_root;
use super::{MainView, Root};
use crate::app_state::GroupBy;
use crate::diff_notes::{Note, NoteState};
use crate::diff_view;
use crate::grid::Metrics;
use crate::link::{Event, Layout, Link, Target};
use crate::right_pane::parse_diff;

/// Two files. The first hunk's lines 3 and 4 are its added ones.
const DIFF: &str = "\
diff --git a/src/panel.rs b/src/panel.rs
--- a/src/panel.rs
+++ b/src/panel.rs
@@ -12,4 +12,6 @@ pub struct Panel {
     pub saved: Saved,
     /// What the last read found.
     changes: Changes,
+    /// The comments that wait.
+    queue: Queue,
     read_at: Option<Instant>,
diff --git a/src/window.rs b/src/window.rs
--- a/src/window.rs
+++ b/src/window.rs
@@ -1700,3 +1700,3 @@ impl Root {
     fn submit_chat(&mut self) {
         let attach = self.attachment();
-        let text = self.take();
+        let text = self.deliver();
";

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

/// Open `id`'s diff through the real door, with `diff` as what the read
/// finds.
fn open(root: &Entity<Root>, cx: &mut VisualTestContext, id: &str, diff: &str) {
    cx.update(|_, cx| {
        root.update(cx, |root, cx| {
            diff_view::open(root, session(id), format!("/no-repo/{id}"), None, cx);
            root._diff = None;
            diff_view::land(root, Ok(parse_diff(diff)), cx);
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

/// The comments of the open diff in one state.
fn texts(root: &Entity<Root>, cx: &mut VisualTestContext, state: NoteState) -> Vec<String> {
    let notes = notes(root, cx).into_iter();
    notes.filter(|n| n.state == state).map(|n| n.text).collect()
}

fn notes(root: &Entity<Root>, cx: &mut VisualTestContext) -> Vec<Note> {
    cx.update(|_, cx| {
        let root = root.read(cx);
        let id = &root.diff.as_ref().unwrap().id;
        root.review.store.notes(id).to_vec()
    })
}

/// The text in the open comment field; None with no field open.
fn field(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| {
        let v = root.read(cx).diff.as_ref().unwrap();
        v.composer.as_ref().map(|c| c.draft.text().to_string())
    })
}

/// Queue "one" on the first added line, with the mouse and the keyboard.
fn queue_one(cx: &mut VisualTestContext) {
    click(cx, "diff-no-0-0-3");
    cx.simulate_keystrokes("c o n e enter");
    cx.run_until_parked();
}

/// The next pane write the window sends. A window that focuses the worker's
/// pane first gets the reply a server gives: that pane's modes, then the
/// layout that assumes them.
fn next_write(
    root: &Entity<Root>,
    cx: &mut VisualTestContext,
    server: &mut UnixStream,
) -> PaneInputRequest {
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
                let events = vec![Event::Modes(modes.to_vec()), Event::Layout(layout)];
                apply(root, cx, events);
            }
            Ok(_) => {}
            Err(e) => panic!("no pane write reached the server: {e}"),
        }
    }
    panic!("no pane write in 20 messages");
}

fn apply(root: &Entity<Root>, cx: &mut VisualTestContext, events: Vec<Event>) {
    cx.update(|_, cx| root.update(cx, |root, cx| root.apply(events, cx)));
    cx.run_until_parked();
}

/// The server's word on one write, and the settle that follows it.
fn answer(
    root: &Entity<Root>,
    cx: &mut VisualTestContext,
    req: &PaneInputRequest,
    result: Result<(), String>,
) {
    let reply = PaneInputResult {
        request_id: req.request_id,
        pane_id: req.pane,
        result,
    };
    apply(root, cx, vec![Event::PaneInput(reply)]);
    cx.executor().advance_clock(crate::chat::SUBMIT_SETTLE * 2);
    cx.run_until_parked();
}

fn bar(root: &Entity<Root>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| {
        let said = root.read(cx).review.said.as_ref();
        said.map(|(_, said)| said.line()).unwrap_or_default()
    })
}

#[gpui::test]
fn keeps_comments_and_the_draft_across_a_diff_switch(cx: &mut TestAppContext) {
    let (root, _server, cx) = window(cx);
    open(&root, cx, "alpha", DIFF);
    queue_one(cx);
    click(cx, "diff-no-0-0-4");
    cx.simulate_keystrokes("c h a l f");
    open(&root, cx, "beta", DIFF);
    assert!(notes(&root, cx).is_empty(), "beta has its own comments");
    open(&root, cx, "alpha", DIFF);
    assert_eq!(texts(&root, cx, NoteState::Queued), ["one"]);
    assert_eq!(texts(&root, cx, NoteState::Draft), ["half"]);
    // The draft opens again in its place, and only one of it exists.
    click(cx, "diff-no-0-0-4");
    cx.simulate_keystrokes("c");
    assert_eq!(field(&root, cx).as_deref(), Some("half"));
}

#[gpui::test]
fn keeps_comments_across_a_host_switch_and_a_restart(cx: &mut TestAppContext) {
    // Returning to This Mac starts the real HQ poll thread.
    cx.executor().allow_parking();
    let dir = std::env::temp_dir().join(format!("fno-diff-restart-{}", std::process::id()));
    let path = dir.join("diff-comments.json");
    let mut far = None;
    cx.add_window_view(|window, cx| {
        let root = remote_root(window, cx);
        far = Some(root.target.clone());
        root
    });
    {
        let (root, _server, cx) = window(cx);
        cx.update(|_, cx| root.update(cx, |root, cx| root.open_notes(path.clone(), cx)));
        open(&root, cx, "alpha", DIFF);
        queue_one(cx);
        click(cx, "diff-no-0-0-4");
        cx.simulate_keystrokes("c h a l f");
        cx.update(|_, cx| {
            root.update(cx, |root, cx| {
                root.switch_target(far.take().unwrap(), cx);
                assert!(root.diff.is_none());
                root.switch_target(Target::local("diff-test"), cx);
            })
        });
        open(&root, cx, "alpha", DIFF);
        assert_eq!(texts(&root, cx, NoteState::Queued), ["one"]);
        assert_eq!(texts(&root, cx, NoteState::Draft), ["half"]);
    }
    let (root, _server, cx) = window(cx);
    cx.update(|_, cx| root.update(cx, |root, cx| root.open_notes(path, cx)));
    open(&root, cx, "alpha", DIFF);
    assert_eq!(texts(&root, cx, NoteState::Queued), ["one"]);
    assert_eq!(texts(&root, cx, NoteState::Draft), ["half"]);
    assert!(cx.debug_bounds("diff-note-1").is_some(), "its card shows");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn keeps_the_draft_when_a_row_or_the_composer_is_clicked(cx: &mut TestAppContext) {
    let (root, _server, cx) = window(cx);
    open(&root, cx, "alpha", DIFF);
    // A press on + opens the field on release.
    click(cx, "diff-plus-0-0-3");
    cx.simulate_keystrokes("h a l f");
    click(cx, "diff-field");
    click(cx, "diff-composer");
    assert_eq!(field(&root, cx).as_deref(), Some("half"));
    click(cx, "diff-plus-0-0-4");
    assert_eq!(texts(&root, cx, NoteState::Draft), ["half"]);
    assert_eq!(field(&root, cx).as_deref(), Some(""), "a second comment");

    // Esc puts an edit back; a click elsewhere keeps its new words.
    cx.simulate_keystrokes("o n e enter");
    click(cx, "diff-edit-2");
    cx.simulate_keystrokes("x escape");
    assert_eq!(texts(&root, cx, NoteState::Queued), ["one"]);
    click(cx, "diff-edit-2");
    cx.simulate_keystrokes("x");
    click(cx, "diff-no-0-0-0");
    assert_eq!(texts(&root, cx, NoteState::Draft), ["half", "onex"]);

    // A fold closes the field in that file, so no key goes to it unseen.
    cx.simulate_keystrokes("c t w o");
    click(cx, "diff-fold-row-0");
    assert_eq!(field(&root, cx), None);
    assert_eq!(texts(&root, cx, NoteState::Draft), ["half", "onex", "two"]);
}

#[gpui::test]
fn keeps_comments_until_the_server_confirms_the_send(cx: &mut TestAppContext) {
    let (root, mut server, cx) = window(cx);
    open(&root, cx, "alpha", DIFF);
    queue_one(cx);

    click(cx, "diff-send");
    let text = next_write(&root, cx, &mut server);
    answer(&root, cx, &text, Err("busy: relay".into()));
    assert_eq!(texts(&root, cx, NoteState::Queued), ["one"]);
    assert!(bar(&root, cx).contains("busy: relay. 1 comment kept"));

    // The link dies before the reply: nobody knows whether it landed.
    click(cx, "diff-send");
    next_write(&root, cx, &mut server);
    apply(&root, cx, vec![Event::Closed("gone".into())]);
    assert_eq!(texts(&root, cx, NoteState::Queued), ["one"]);
    assert!(bar(&root, cx).starts_with("alpha did not confirm. 1 comment kept"));

    let (client, mut server) = UnixStream::pair().unwrap();
    let wait = Some(Duration::from_millis(500));
    server.set_read_timeout(wait).unwrap();
    cx.update(|_, cx| root.update(cx, |root, _| root.link = Some(Link::over(client))));
    cx.simulate_keystrokes("cmd-enter");
    let text = next_write(&root, cx, &mut server);
    // A comment added while a send is out waits for the next one, and the
    // cards in the send have no Edit.
    assert!(cx.debug_bounds("diff-edit-1").is_none());
    click(cx, "diff-no-0-0-4");
    cx.simulate_keystrokes("c t w o enter");
    answer(&root, cx, &text, Ok(()));
    let enter = next_write(&root, cx, &mut server);
    assert_eq!(enter.bytes, b"\r");
    assert_eq!(texts(&root, cx, NoteState::Queued), ["one", "two"]);
    answer(&root, cx, &enter, Ok(()));
    assert_eq!(texts(&root, cx, NoteState::Queued), ["two"]);
    let sent = NoteState::Sent { to: "alpha".into() };
    assert_eq!(texts(&root, cx, sent), ["one"]);
}

/// The pane with the focus takes no bracketed paste; the chosen worker's
/// does. Its message arrives as one paste, and the focus goes back.
#[gpui::test]
fn keeps_newlines_for_a_worker_that_is_not_focused(cx: &mut TestAppContext) {
    let (root, mut server, cx) = window(cx);
    open(&root, cx, "beta", DIFF);
    queue_one(cx);
    click(cx, "diff-send");
    let req = next_write(&root, cx, &mut server);
    let text = String::from_utf8(req.bytes.clone()).unwrap();
    assert_eq!(req.pane, 2);
    assert_eq!(
        text,
        "\x1b[200~Review of /no-repo/beta: 1 comment\r\rsrc/panel.rs:15\r\
         +    /// The comments that wait.\rone\x1b[201~"
    );
    let back = proto::read_msg_sync::<_, ClientMsg>(&mut server).unwrap();
    assert_eq!(back, ClientMsg::Command(Command::FocusPane(1)));
    answer(&root, cx, &req, Ok(()));
    next_write(&root, cx, &mut server);

    // The same words to a pane with no bracketed paste go as one line: a
    // newline there would submit early.
    open(&root, cx, "alpha", DIFF);
    apply(&root, cx, vec![Event::Modes(b"\x1b[?2004l".to_vec())]);
    let to_alpha = Layout {
        focus: 1,
        ..two_workers()
    };
    apply(&root, cx, vec![Event::Layout(to_alpha)]);
    queue_one(cx);
    cx.update(|_, cx| root.update(cx, |root, _| root.review.send = None));
    click(cx, "diff-send");
    let req = next_write(&root, cx, &mut server);
    let text = String::from_utf8(req.bytes).unwrap();
    assert_eq!(req.pane, 1);
    assert!(!text.contains(['\r', '\n', '\x1b']), "{text:?}");
}

/// One selection for the mouse and the keys, never outside its hunk.
#[gpui::test]
fn a_selection_covers_the_range_and_stays_in_its_hunk(cx: &mut TestAppContext) {
    let (root, _server, cx) = window(cx);
    open(&root, cx, "alpha", DIFF);
    let quoted = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("c enter");
        cx.run_until_parked();
        let last = notes(&root, cx).pop().unwrap();
        cx.simulate_keystrokes("n");
        last.lines.len()
    };
    let at = |cx: &mut VisualTestContext, line| cx.debug_bounds(line).unwrap().center();
    // A drag that runs into the next file stops at the hunk's last line.
    let (from, past) = (at(cx, "diff-no-0-0-1"), at(cx, "diff-no-1-0-2"));
    let button = gpui::MouseButton::Left;
    cx.simulate_mouse_down(from, button, Modifiers::default());
    cx.simulate_mouse_move(past, button, Modifiers::default());
    cx.simulate_mouse_up(past, button, Modifiers::default());
    assert_eq!(quoted(cx), 5);
    click(cx, "diff-no-1-0-1");
    let end = at(cx, "diff-no-1-0-3");
    cx.simulate_click(end, Modifiers::shift());
    assert_eq!(quoted(cx), 3);
    click(cx, "diff-hunk-1-0");
    assert_eq!(quoted(cx), 4);
    click(cx, "diff-no-1-0-2");
    cx.simulate_keystrokes("shift-down shift-down shift-j");
    assert_eq!(quoted(cx), 2);

    // `x` deletes the comment `n` walked to, and `u` brings it back.
    let count = notes(&root, cx).len();
    cx.simulate_keystrokes("escape n x");
    assert_eq!(notes(&root, cx).len(), count - 1);
    cx.simulate_keystrokes("u");
    assert_eq!(notes(&root, cx).len(), count);
}

#[gpui::test]
fn a_large_diff_builds_only_the_rows_in_view(cx: &mut TestAppContext) {
    let (root, _server, cx) = window(cx);
    let mut diff = String::from("diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n");
    for hunk in 0..500 {
        let at = 1 + hunk * 20;
        diff.push_str(&format!("@@ -{at},10 +{at},10 @@\n"));
        diff.push_str(&" same\n".repeat(10));
    }
    open(&root, cx, "alpha", &diff);
    assert!(cx.debug_bounds("diff-no-0-0-3").is_some());
    assert!(cx.debug_bounds("diff-no-0-499-3").is_none());
    for _ in 0..500 {
        cx.simulate_keystrokes("]");
    }
    cx.run_until_parked();
    assert!(cx.debug_bounds("diff-no-0-499-3").is_some());
    assert!(cx.debug_bounds("diff-no-0-0-3").is_none());
}
