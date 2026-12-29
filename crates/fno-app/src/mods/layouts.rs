//! Apply a pack's own layout: the two buttons `detail()` shows under a
//! layout row that is on. Both run `fno mux layout graft --layout
//! <pack>/<id>`, the command task 2.1 built; this just picks the anchor pane
//! and, for a new tab, makes one first and closes it again if the graft is
//! refused, so a failed "Open in a new tab" leaves nothing behind.

use super::*;

/// Run off the UI thread by the plugins thread (`Ask::Layout`). `project`
/// is the focused workspace's folder: the graft command checks the layout's
/// switch in its own working folder, so the focused project's answer
/// governs, not the app's. Returns the reason behind every slot the graft
/// fell back to a shell, empty on a clean graft.
pub(super) fn apply(
    target: &str,
    anchor: u64,
    server: &str,
    new_tab: bool,
    project: Option<&std::path::Path>,
) -> Result<Vec<String>, ReadFailed> {
    if !new_tab {
        return feed::graft_layout(target, anchor, Some(server), false, project);
    }
    let (pane, tab) = feed::open_tab(Some(server))?;
    feed::graft_layout(target, pane, Some(server), true, project).map_err(|e| {
        feed::close_tab(tab, Some(server)).ok();
        e
    })
}

/// The two buttons a layout's detail shows while it is on: beside the
/// focused pane, or in a fresh tab.
pub(super) fn buttons(want: &str, pending: bool, p: &Palette, cx: &mut Context<Root>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .when(pending, |d| d.opacity(0.5))
        .child(
            ui::button("ext-layout-add", "Add beside this pane", Button::Primary, p)
                .on_click(on(Act::Layout(want.to_string(), false), cx)),
        )
        .child(
            ui::button("ext-layout-tab", "Open in a new tab", Button::Quiet, p)
                .on_click(on(Act::Layout(want.to_string(), true), cx)),
        )
}
