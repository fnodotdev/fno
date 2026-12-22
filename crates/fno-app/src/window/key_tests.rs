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
            None,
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
