//! The bar under the diff: one status, the worker the comments go to, and
//! Send.

use gpui::{
    div, point, prelude::*, px, rgb, rgba, Context, Div, FontWeight, MouseButton, SharedString,
    Stateful,
};

use super::rows::{self, mark, Mark};
use super::{DiffAct, DiffView};
use crate::chat;
use crate::diff_notes::{queued, NoteState};
use crate::feedback::End;
use crate::palette::{contrast, Palette};
use crate::ui;
use crate::window::{Action, Root};
use fno::app_api::client::agent_lattice_state;
use fno::app_api::lattice::status_long;
use fno::proto::chat_event::SessionKey;

/// One roster row the picker lists.
pub(super) struct Worker {
    pub key: SessionKey,
    pub name: String,
    state: &'static str,
    /// It has a pane on screen, so a send can reach it.
    pub open: bool,
}

/// Every roster row with a session, one per session.
pub(super) fn workers(root: &Root) -> Vec<Worker> {
    let mut out: Vec<Worker> = Vec::new();
    for a in &root.layout.agents {
        let (Some(harness), Some(session_id)) = (&a.harness, &a.harness_session_id) else {
            continue;
        };
        let key = SessionKey {
            harness: harness.clone(),
            session_id: session_id.clone(),
            subagent: None,
        };
        if out.iter().any(|w| w.key == key) {
            continue;
        }
        out.push(Worker {
            open: chat::target_pane(root, &key).is_some(),
            key,
            name: a.name.clone(),
            state: status_long(agent_lattice_state(a)),
        });
    }
    out
}

/// The name a session goes by, or a plain word once its row is gone.
pub(super) fn name_of(root: &Root, key: &SessionKey) -> String {
    let mut rows = root.layout.agents.iter();
    let row = rows.find(|a| a.harness_session_id.as_deref() == Some(key.session_id.as_str()));
    row.map_or_else(|| "this worker".into(), |a| a.name.clone())
}

fn plural(n: usize, word: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {word}{s}")
}

/// Move the picker's cursor to the next worker that can take a send.
pub(super) fn step(root: &mut Root, down: bool, cx: &mut Context<Root>) -> bool {
    let open: Vec<bool> = workers(root).iter().map(|w| w.open).collect();
    let n = open.len();
    if let Some(at) = root.diff.as_mut().and_then(|v| v.picker.as_mut()) {
        let turn = |k: usize| if down { *at + k } else { *at + n - k } % n;
        let next = (1..=n).map(turn).find(|i| open.get(*i) == Some(&true));
        *at = next.unwrap_or(*at);
    }
    cx.notify();
    true
}

/// Take the worker under the picker's cursor.
pub(super) fn pick(root: &mut Root, cx: &mut Context<Root>) -> bool {
    let at = root.diff.as_ref().and_then(|v| v.picker);
    let worker = at.and_then(|at| workers(root).into_iter().nth(at));
    let act = match worker.filter(|w| w.open) {
        Some(w) => DiffAct::To(w.key),
        None => DiffAct::Picker,
    };
    root.act(Action::Diff(act), cx);
    true
}

fn button(id: &'static str, act: DiffAct, p: &Palette, cx: &mut Context<Root>) -> Stateful<Div> {
    chip(id, p)
        .bg(rgb(p.row_fill))
        .cursor_pointer()
        .hover({
            let press = p.pressed;
            move |s| s.bg(rgb(press))
        })
        .on_click(cx.listener(move |root, _, _, cx| root.act(Action::Diff(act.clone()), cx)))
}

fn chip(id: &'static str, p: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .h(px(22.0))
        .px(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .rounded(px(4.0))
        .whitespace_nowrap()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.fg))
}

fn line(t: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().child(t.into())
}

/// What went wrong, for the bar to say in full: the last send, or a worker
/// with no pane. A send in flight and an Undo come first.
fn warning(root: &Root, v: &DiffView, gone: bool) -> Option<String> {
    let sending = root.review.send.as_ref().is_some_and(|s| s.id == v.id);
    if sending || v.undo.is_some() {
        return None;
    }
    let said = root.review.said.as_ref();
    if let Some((_, s)) = said.filter(|(id, s)| *id == v.id && s.end != End::Sent) {
        return Some(s.line());
    }
    let live = queued(root.review.store.notes(&v.id)).count();
    (gone && live > 0).then(|| {
        let name = name_of(root, &v.to);
        format!("{name} has no open pane. {} kept.", plural(live, "comment"))
    })
}

/// The bar's one status: the most urgent thing first.
fn status(root: &Root, v: &DiffView, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let row = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .overflow_hidden();
    let notes = root.review.store.notes(&v.id);
    let live = queued(notes).count();
    if let Some(s) = root.review.send.as_ref().filter(|s| s.id == v.id) {
        let n = plural(s.notes.len(), "comment");
        return row.child(line(format!("Sending {n} to {}…", s.to)));
    }
    if v.undo.is_some() {
        return row
            .child(line("Comment deleted."))
            .child(button("diff-undo", DiffAct::Undo, &p, cx).child("Undo"));
    }
    let said = root.review.said.as_ref().filter(|(id, _)| *id == v.id);
    if let Some(s) = v.sel.filter(|_| v.composer.is_none()) {
        return row
            .child(line(format!("{} selected", plural(s.len(), "line"))))
            .child(
                button("diff-comment", DiffAct::Comment, &p, cx)
                    .child("Comment")
                    .child(ui::kbd("c", &p).text_color(rgb(p.muted))),
            );
    }
    if let Some((_, s)) = said.filter(|_| live == 0) {
        return row
            .child(mark(Mark::Tick, p.ok))
            .child(line(s.line()))
            .child(button("diff-chat", DiffAct::Chat, &p, cx).child("Open chat"));
    }
    let drafts = notes.iter().filter(|n| n.state == NoteState::Draft).count();
    if live + drafts == 0 {
        let hint = "Drag line numbers to select. Click a hunk header to take it whole.";
        return row.child(line(hint).text_color(rgb(p.muted)));
    }
    let mut files: Vec<&str> = queued(notes).map(|n| n.path.as_str()).collect();
    files.sort_unstable();
    files.dedup();
    let count = format!(
        "{} on {}",
        plural(live, "comment"),
        plural(files.len(), "file")
    );
    let stays = if drafts == 1 { "stays" } else { "stay" };
    row.when(live > 0, |d| {
        d.child(
            div()
                .id("diff-count")
                .flex_none()
                .cursor_pointer()
                .child(count)
                .on_click(cx.listener(|root, _, _, cx| {
                    root.act(Action::Diff(DiffAct::NextNote), cx);
                })),
        )
    })
    .when(drafts > 0, |d| {
        let text = format!("{} {stays} here", plural(drafts, "draft"));
        d.child(line(text).text_color(rgb(p.muted)))
    })
}

pub(super) fn render(root: &Root, v: &DiffView, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let wide = rows::is_wide(root);
    let live = queued(root.review.store.notes(&v.id)).count();
    let gone = chat::target_pane(root, &v.to).is_none();
    let can = live > 0 && !gone && v.composer.is_none() && root.review.send.is_none();
    let to = button("diff-to", DiffAct::Picker, &p, cx);
    let to = if gone {
        to.child("Choose a worker")
    } else {
        to.child(div().text_color(rgb(p.muted)).child("To"))
            .child(name_of(root, &v.to))
    };
    let label = match (live, wide) {
        (0, _) => "Send".to_string(),
        (n, true) => format!("Send {}", plural(n, "comment")),
        (n, false) => format!("Send {n}"),
    };
    let send = chip("diff-send", &p)
        .child(label)
        .when(wide, |d| {
            d.child(div().font_weight(FontWeight::NORMAL).child("⌘⏎"))
        })
        .map(|d| {
            if can {
                d.bg(rgb(p.fg))
                    .text_color(rgb(p.bg))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.92))
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.act(Action::Diff(DiffAct::Send), cx);
                    }))
            } else {
                d.bg(rgb(p.row_fill)).text_color(rgb(p.muted))
            }
        });
    let bar = || {
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(if wide { 12.0 } else { 8.0 }))
    };
    let to = to.child(mark(Mark::Caret, p.fg));
    // A warning tells the user what to do next, so it wraps and is never
    // cut. A narrow column gives it a line of its own.
    let warned = warning(root, v, gone).map(|t| {
        bar()
            .child(mark(Mark::Warn, p.warn))
            .child(div().flex_1().min_w_0().child(t))
    });
    let out = div()
        .w_full()
        .flex_none()
        .min_h(px(44.0))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(8.0))
        .px(px(rows::PAD))
        .py(px(8.0))
        .bg(rgb(p.panel))
        .border_t_1()
        .border_color(rgb(p.border));
    match warned {
        Some(w) if !wide => out
            .child(w)
            .child(bar().justify_end().child(to).child(send)),
        Some(w) => out.child(bar().child(w.flex_1().min_w_0()).child(to).child(send)),
        None => out.child(bar().child(status(root, v, cx)).child(to).child(send)),
    }
}

/// The open picker over the bar's right end. The sheet behind it takes the
/// click that closes it.
pub(super) fn picker(root: &Root, v: &DiffView, at: usize, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    // A shadow on paper needs half the ink it needs on the dark ground.
    let paper = contrast(p.bg, 0x000000) > contrast(p.bg, 0xffffff);
    let shade = if paper { 0x0000_0029 } else { 0x0000_0059 };
    let shadow = gpui::BoxShadow {
        offset: point(px(0.0), px(8.0)),
        blur_radius: px(24.0),
        ..gpui::BoxShadow::new(px(0.0), px(0.0), rgba(shade).into())
    };
    let mut menu = div()
        .absolute()
        .right(px(rows::PAD))
        .bottom(px(50.0))
        .w(px((rows::main_width(root) - rows::PAD * 2.0).min(440.0)))
        .flex()
        .flex_col()
        .p(px(4.0))
        .rounded(px(6.0))
        .bg(rgb(p.raised))
        .shadow(vec![shadow])
        .occlude()
        .child(
            div()
                .px(px(8.0))
                .pt(px(6.0))
                .pb(px(4.0))
                .text_size(px(ui::SMALL))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.muted))
                .child("Send to"),
        );
    for (i, w) in workers(root).into_iter().enumerate() {
        let facts = match (w.open, w.key == v.id.key) {
            (false, _) => "no open pane".to_string(),
            (true, true) => format!("{}, wrote this diff", w.state),
            (true, false) => format!("{}, pane open", w.state),
        };
        let chosen = w.open && w.key == v.to;
        let cell = |width: f32, t: String| div().w(px(width)).flex_none().truncate().child(t);
        let quiet = |d: Div| d.text_color(rgb(p.muted));
        let row = div()
            .id(gpui::ElementId::NamedInteger(
                "diff-worker".into(),
                i as u64,
            ))
            .debug_selector(move || format!("diff-worker-{i}"))
            .h(px(26.0))
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .rounded(px(4.0))
            .when(at == i, |d| d.bg(rgb(p.pressed)))
            .when(!w.open, |d| d.text_color(rgb(p.muted)))
            .child(
                div()
                    .w(px(14.0))
                    .flex_none()
                    .when(chosen, |d| d.child(mark(Mark::Tick, p.fg))),
            )
            .child(cell(96.0, w.name).font_weight(FontWeight::SEMIBOLD))
            .child(quiet(cell(72.0, w.key.harness.clone())))
            .child(quiet(line(facts)))
            .when(w.open, |d| {
                let act = DiffAct::To(w.key);
                d.cursor_pointer()
                    .hover(move |s| s.bg(rgb(p.row_fill)))
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.act(Action::Diff(act.clone()), cx);
                    }))
            });
        menu = menu.child(row);
    }
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|root, _, _, cx| {
                if let Some(v) = root.diff.as_mut() {
                    v.picker = None;
                }
                cx.notify();
            }),
        )
        .child(menu)
}
