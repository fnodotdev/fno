//! What the user does to lines: one selection the mouse and the keys both
//! move, the comment field that opens on it, and the view's keys.

use std::rc::Rc;

use gpui::{
    div, prelude::*, px, rgb, Context, CursorStyle, Div, ListOffset, ListState, MouseButton,
    MouseDownEvent, MouseMoveEvent, Stateful, Window,
};

use super::rows::{self, Row};
use super::{keep_draft, sync, DiffAct, DiffView, Leave};
use crate::chat::composer::Draft;
use crate::chat::field::{Field, FieldState};
use crate::diff_notes::{NoteState, Place, Spot};
use crate::keys::Key;
use crate::right_pane::DiffLine;
use crate::ui;
use crate::window::{Action, Root};

/// One line of the read: file, hunk, line.
pub(super) type Line = (usize, usize, usize);

/// The selected lines, always inside one hunk. The anchor holds while the
/// head moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sel {
    pub file: usize,
    pub hunk: usize,
    pub anchor: usize,
    pub head: usize,
}

impl Sel {
    pub(super) fn line((file, hunk, i): Line) -> Sel {
        Sel {
            file,
            hunk,
            anchor: i,
            head: i,
        }
    }

    pub(super) fn over(s: Spot) -> Sel {
        Sel {
            file: s.file,
            hunk: s.hunk,
            anchor: s.from,
            head: s.to,
        }
    }

    pub(super) fn from(self) -> usize {
        self.anchor.min(self.head)
    }

    pub(super) fn to(self) -> usize {
        self.anchor.max(self.head)
    }

    pub(super) fn len(self) -> usize {
        self.to() - self.from() + 1
    }

    pub(super) fn last(self) -> Line {
        (self.file, self.hunk, self.to())
    }

    pub(super) fn covers(self, (file, hunk, i): Line) -> bool {
        (file, hunk) == (self.file, self.hunk) && (self.from()..=self.to()).contains(&i)
    }
}

/// The open comment field. It holds its own copy of the lines, so a new
/// read of the diff can never leave typed words with nowhere to go.
pub struct Composer {
    /// The comment it edits; None writes a new one.
    pub edits: Option<u64>,
    pub path: String,
    pub lines: Vec<DiffLine>,
    pub draft: Draft,
    pub field: Rc<FieldState>,
}

impl Composer {
    pub(super) fn new(edits: Option<u64>, path: String, lines: Vec<DiffLine>, text: &str) -> Self {
        let mut draft = Draft::default();
        draft.replace_selection(text);
        Composer {
            edits,
            path,
            lines,
            draft,
            field: Rc::default(),
        }
    }
}

/// A press on a line's numbers or its sign. A press on + inside the
/// selection comments on all of it; on another line it starts a new one
/// that comments on release.
pub(super) fn down(root: &mut Root, at: Line, plus: bool, shift: bool, cx: &mut Context<Root>) {
    let Some(v) = root.diff.as_ref() else {
        return;
    };
    let writing = v.composer.is_some();
    if plus && !writing && v.sel.is_some_and(|s| s.covers(at)) {
        root.act(Action::Diff(DiffAct::Comment), cx);
        return;
    }
    keep_draft(root, Leave::Away, cx);
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    v.at_note = None;
    v.picker = None;
    match v.sel.as_mut() {
        Some(s) if shift && !writing && (s.file, s.hunk) == (at.0, at.1) => s.head = at.2,
        _ => {
            v.undo = None;
            v.sel = Some(Sel::line(at));
            v.drag = Some(plus);
        }
    }
    cx.notify();
}

/// The pointer reached a line with the button held: the head follows it,
/// and stops at the hunk's own ends.
pub(super) fn dragged(root: &mut Root, (file, hunk, i): Line, cx: &mut Context<Root>) {
    let Some(v) = root.diff.as_mut().filter(|v| v.drag.is_some()) else {
        return;
    };
    let Some(s) = v.sel else {
        return;
    };
    let last = v.hunk_lines(s.file, s.hunk).len().saturating_sub(1);
    let head = match (file, hunk).cmp(&(s.file, s.hunk)) {
        std::cmp::Ordering::Less => 0,
        std::cmp::Ordering::Equal => i.min(last),
        std::cmp::Ordering::Greater => last,
    };
    if head != s.head {
        v.sel = Some(Sel { head, ..s });
        cx.notify();
    }
}

pub(super) fn released(root: &mut Root, cx: &mut Context<Root>) {
    match root.diff.as_mut().and_then(|v| v.drag.take()) {
        Some(true) => root.act(Action::Diff(DiffAct::Comment), cx),
        Some(false) => cx.notify(),
        None => {}
    }
}

/// Open a comment on the selection. An unsent draft that ends on the same
/// line opens again instead of a second one.
pub(super) fn open_composer(root: &mut Root) {
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    let Some(s) = v.sel else {
        return;
    };
    let ends_here = |place| matches!(place, Place::At(p) if (p.file, p.hunk, p.to) == s.last());
    let draft = root
        .review
        .store
        .notes(&v.id)
        .iter()
        .find(|n| n.state == NoteState::Draft && ends_here(n.place(v.files())));
    if let Some(id) = draft.map(|n| n.id) {
        edit(root, id);
        return;
    }
    let path = v.files().get(s.file).map(|f| f.path.clone());
    let lines = v.hunk_lines(s.file, s.hunk).get(s.from()..=s.to());
    if let (Some(path), Some(lines)) = (path, lines) {
        v.composer = Some(Composer::new(None, path, lines.to_vec(), ""));
    }
    show_composer(root);
}

/// Open a saved comment in its place.
pub(super) fn edit(root: &mut Root, id: u64) {
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    let locked = root
        .review
        .send
        .as_ref()
        .is_some_and(|s| s.id == v.id && s.notes.contains(&id));
    let note = root.review.store.note(&v.id, id);
    let Some(n) = note.filter(|n| !locked && !matches!(n.state, NoteState::Sent { .. })) else {
        return;
    };
    v.sel = None;
    v.composer = Some(Composer::new(
        Some(id),
        n.path.clone(),
        n.lines.clone(),
        &n.text,
    ));
    show_composer(root);
}

/// The composer's height with one line of text, the room it needs.
const COMPOSER_H: f32 = 132.0;

fn show_composer(root: &mut Root) {
    sync(root);
    if let Some(v) = root.diff.as_ref() {
        if let Some(ix) = v.rows.iter().position(|r| *r == Row::Composer) {
            reveal(&v.list, ix, COMPOSER_H);
        }
    }
}

/// Scroll row `ix` into view, clear of the stuck file header. A row the
/// list has not measured is taken as `height` tall under the row before it.
pub(super) fn reveal(list: &ListState, ix: usize, height: f32) {
    let view = list.viewport_bounds();
    let found = list.bounds_for_item(ix).map(|b| (b.top(), b.bottom()));
    let found = found.or_else(|| {
        let above = list.bounds_for_item(ix.checked_sub(1)?)?.bottom();
        Some((above, above + px(height)))
    });
    let head = view.top() + px(rows::FILE_H);
    match found {
        Some((top, bottom)) if top >= head && bottom <= view.bottom() => {}
        Some((top, bottom)) if top >= head && top < view.bottom() => {
            list.scroll_by(bottom - view.bottom() + px(8.0));
        }
        // Two code rows clear the stuck header.
        _ => list.scroll_to(ListOffset {
            item_ix: ix.saturating_sub(2),
            offset_in_item: px(0.0),
        }),
    }
}

/// The open field's text or caret moved: keep the caret in view.
pub(crate) fn typed(root: &Root, cx: &mut Context<Root>) {
    if let Some(v) = root.diff.as_ref() {
        if let Some(c) = &v.composer {
            c.field.reveal.set(true);
        }
        if let Some(ix) = v.rows.iter().position(|r| *r == Row::Composer) {
            reveal(&v.list, ix, COMPOSER_H);
        }
    }
    cx.notify();
}

/// Move the selection one line, or grow it inside its hunk. With nothing
/// selected it starts at the first line in view.
fn step(root: &mut Root, down: bool, grow: bool) {
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    let line = |r: &Row| match r {
        Row::Line(at) => Some(*at),
        _ => None,
    };
    let next = match v.sel {
        None => {
            let top = v.list.logical_scroll_top().item_ix;
            let first = v.rows.iter().skip(top).find_map(line);
            first
                .or_else(|| v.rows.iter().find_map(line))
                .map(Sel::line)
        }
        Some(s) if grow => {
            let last = v.hunk_lines(s.file, s.hunk).len().saturating_sub(1);
            let head = if down {
                (s.head + 1).min(last)
            } else {
                s.head.saturating_sub(1)
            };
            Some(Sel { head, ..s })
        }
        Some(s) => {
            let at = (s.file, s.hunk, s.head);
            let mut lines = v.rows.iter().filter_map(line);
            let to = if down {
                lines.find(|l| *l > at)
            } else {
                lines.take_while(|l| *l < at).last()
            };
            Some(Sel::line(to.unwrap_or(at)))
        }
    };
    v.sel = next;
    show_head(v);
}

/// Select the first line of the next or the previous hunk.
fn step_hunk(root: &mut Root, down: bool) {
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    let mut hunks = v.rows.iter().filter_map(|r| match r {
        Row::Hunk(file, hunk) => Some((*file, *hunk)),
        _ => None,
    });
    let to = match v.sel.map(|s| (s.file, s.hunk)) {
        None if down => hunks.next(),
        None => hunks.last(),
        Some(at) if down => hunks.find(|h| *h > at).or(Some(at)),
        Some(at) => hunks.take_while(|h| *h < at).last().or(Some(at)),
    };
    if let Some((file, hunk)) = to {
        v.sel = Some(Sel::line((file, hunk, 0)));
        show_head(v);
    }
}

fn show_head(v: &mut DiffView) {
    v.at_note = None;
    let head = v.sel.map(|s| Row::Line((s.file, s.hunk, s.head)));
    if let Some(ix) = v.rows.iter().position(|r| Some(r) == head.as_ref()) {
        reveal(&v.list, ix, rows::LINE_H);
    }
}

/// Walk the comments in the order they show.
pub(super) fn step_note(root: &mut Root, down: bool) {
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    let cards: Vec<(usize, u64)> = v
        .rows
        .iter()
        .enumerate()
        .filter_map(|(ix, r)| match r {
            Row::Note(id) => Some((ix, *id)),
            _ => None,
        })
        .collect();
    let at = v
        .at_note
        .and_then(|id| cards.iter().position(|c| c.1 == id));
    let to = match at {
        Some(at) if down => (at + 1) % cards.len().max(1),
        Some(at) => at.checked_sub(1).unwrap_or(cards.len().saturating_sub(1)),
        None if down => 0,
        None => cards.len().saturating_sub(1),
    };
    if let Some((ix, id)) = cards.get(to) {
        v.sel = None;
        v.at_note = Some(*id);
        reveal(&v.list, *ix, 60.0);
    }
}

/// The view's keys. The caller stops a key this takes; a text key for the
/// open field falls through to the input handler, which composes it.
pub(super) fn key(root: &mut Root, key: &Key, window: &Window, cx: &mut Context<Root>) -> bool {
    let Some(v) = root.diff.as_ref() else {
        return false;
    };
    if v.composer.is_some() {
        return composer_key(root, key, window, cx);
    }
    let picking = v.picker.is_some();
    let act = match key.key {
        "enter" if key.cmd => DiffAct::Send,
        _ if key.cmd || key.ctrl || key.alt => return false,
        "enter" if picking => return super::send_bar::pick(root, cx),
        "up" | "down" if picking => return super::send_bar::step(root, key.key == "down", cx),
        "escape" if picking => DiffAct::Picker,
        _ if picking => return true,
        "up" | "k" | "down" | "j" => {
            step(root, matches!(key.key, "down" | "j"), key.shift);
            cx.notify();
            return true;
        }
        "[" | "]" => {
            step_hunk(root, key.key == "]");
            cx.notify();
            return true;
        }
        "n" | "p" => {
            step_note(root, key.key == "n");
            cx.notify();
            return true;
        }
        "h" => match v.sel {
            Some(s) => DiffAct::Hunk(s.file, s.hunk),
            None => return true,
        },
        "c" | "enter" => DiffAct::Comment,
        "e" | "x" => match v.at_note {
            Some(id) if key.key == "e" => DiffAct::Edit(id),
            Some(id) => DiffAct::Delete(id),
            None => return true,
        },
        "u" => DiffAct::Undo,
        "w" => DiffAct::Picker,
        "escape" if v.sel.is_some() || v.at_note.is_some() || v.undo.is_some() => {
            if let Some(v) = root.diff.as_mut() {
                (v.sel, v.at_note, v.undo) = (None, None, None);
            }
            cx.notify();
            return true;
        }
        "escape" => DiffAct::Close,
        _ => return false,
    };
    root.act(Action::Diff(act), cx);
    true
}

fn composer_key(root: &mut Root, key: &Key, window: &Window, cx: &mut Context<Root>) -> bool {
    let Some(c) = root.diff.as_mut().and_then(|v| v.composer.as_mut()) else {
        return false;
    };
    // The input method owns every key while it composes.
    if c.draft.marked().is_some() {
        return false;
    }
    let vertical = matches!(key.key, "up" | "down") && !key.cmd;
    if !vertical {
        c.field.goal_x.set(None);
    }
    match key.key {
        "enter" if key.shift => c.draft.replace_selection("\n"),
        "enter" => {
            root.act(Action::Diff(DiffAct::Add), cx);
            return true;
        }
        "escape" => {
            root.act(Action::Diff(DiffAct::Cancel), cx);
            return true;
        }
        _ if vertical => c
            .field
            .vertical(&mut c.draft, key.key == "up", key.shift, window),
        _ if c.draft.edit_key(key) => {}
        _ => return false,
    }
    typed(root, cx);
    true
}

/// The open field as a card, in the place and the shape of a saved one.
pub(super) fn composer_card(
    root: &Root,
    c: &Composer,
    window: &Window,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let p = root.palette;
    let note = c.edits.and_then(|id| {
        let v = root.diff.as_ref()?;
        root.review.store.note(&v.id, id)
    });
    let saves = note.is_some_and(|n| n.state == NoteState::Queued);
    let field = Field {
        draft: c.draft.clone(),
        placeholder: "What should change here?".into(),
        fg: rgb(p.fg).into(),
        muted: rgb(p.muted).into(),
        selection: (p.accent << 8) | 0x55,
        focused: root.has_focus(window) || root.shot,
        state: c.field.clone(),
    };
    rows::card(&p)
        .id("diff-composer")
        .debug_selector(|| "diff-composer".into())
        .child(rows::card_top(&c.lines, &p))
        .child(
            div()
                .id("diff-field")
                .debug_selector(|| "diff-field".into())
                .w_full()
                .min_h(px(52.0))
                .mt(px(2.0))
                .mb(px(8.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(4.0))
                .bg(rgb(p.bg))
                .font_family(ui::PROSE)
                .text_size(px(13.0))
                .line_height(px(19.0))
                .cursor(CursorStyle::IBeam)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|root, ev: &MouseDownEvent, window, cx| {
                        if let Some(c) = root.diff.as_mut().and_then(|v| v.composer.as_mut()) {
                            c.field.press(&mut c.draft, ev, window);
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|root, ev: &MouseMoveEvent, window, cx| {
                    if let Some(c) = root.diff.as_mut().and_then(|v| v.composer.as_mut()) {
                        if c.field.drag(&mut c.draft, ev, window) {
                            cx.notify();
                        }
                    }
                }))
                .child(field),
        )
        .child(composer_actions(root, c, saves, cx))
}

/// The field's foot: what the keys do, Cancel, and the button that keeps it.
fn composer_actions(root: &Root, c: &Composer, saves: bool, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let (hint, add) = match (saves, c.draft.text().trim().is_empty()) {
        (true, _) => (
            "\u{23ce} saves, shift-\u{23ce} new line, esc closes",
            "Save",
        ),
        (_, true) => (
            "\u{23ce} adds, shift-\u{23ce} new line, esc closes",
            "Add lines",
        ),
        (_, false) => (
            "\u{23ce} adds, shift-\u{23ce} new line, esc closes",
            "Add comment",
        ),
    };
    let button = |id: &'static str, label: &'static str, kind, act: DiffAct, cx: &Context<Root>| {
        ui::button(id, label, kind, &p)
            .debug_selector(move || id.into())
            .on_click(cx.listener(move |root, _, _, cx| root.act(Action::Diff(act.clone()), cx)))
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(ui::SMALL))
                .text_color(rgb(p.muted))
                .when(rows::is_wide(root), |d| d.child(hint)),
        )
        .child(
            button(
                "diff-cancel",
                "Cancel",
                ui::Button::Quiet,
                DiffAct::Cancel,
                cx,
            )
            .bg(rgb(p.row_fill)),
        )
        .child(button(
            "diff-add",
            add,
            ui::Button::Primary,
            DiffAct::Add,
            cx,
        ))
}
