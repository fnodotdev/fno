//! The diff as one flat list of rows, and how each row draws. The list
//! builds only the rows in view, so a large diff opens as fast as a small
//! one.
//!
//! One grid: controls start at the 12 pad, and code, paths, hunk headers
//! and comment cards all start at the code column.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use gpui::{
    canvas, div, point, prelude::*, px, rgb, AnyElement, Context, CursorStyle, Div, ElementId,
    FontWeight, HighlightStyle, MouseButton, MouseDownEvent, MouseMoveEvent, PathBuilder, Stateful,
    StyledText, Window,
};

use super::select::{self, Line, Sel};
use super::{DiffAct, DiffView};
use crate::diff_notes::{range_label, Note, NoteState, Place};
use crate::palette::Palette;
use crate::right_pane::{DiffLine, FileDiff};
use crate::ui;
use crate::window::{Action, Root};

/// A file with more changed lines than this starts folded.
pub(super) const BIG: usize = 300;
/// The pad both edges keep.
pub(super) const PAD: f32 = 12.0;
/// One code row.
pub(super) const LINE_H: f32 = 20.0;
/// A file's header, in the list and stuck to its top.
pub(super) const FILE_H: f32 = 28.0;
const HUNK_H: f32 = 24.0;
const NUMBER_W: f32 = 36.0;
const SIGN_W: f32 = 24.0;
/// The narrowest main column that keeps both numbers.
const WIDE: f32 = 640.0;

/// One row of the list. Files, hunks and lines go by index into the read;
/// a comment goes by id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Row {
    Gap,
    File(usize),
    /// A file with comments that is no longer in the diff.
    Gone(String),
    Hunk(usize, usize),
    Line(Line),
    Note(u64),
    /// The open comment field.
    Composer,
    /// Why a file shows no lines.
    Lineless(usize),
    End,
}

/// The rows and what they show beside the code.
#[derive(Default)]
pub(super) struct Built {
    pub rows: Vec<Row>,
    /// Lines an unsent comment covers: their numbers read bold.
    pub noted: HashSet<Line>,
    /// Comments whose lines changed since they were written.
    pub changed: HashSet<u64>,
}

/// Lay the diff out. `editing` is the comment the open field edits;
/// `writing` is the selection a new comment is open on.
pub(super) fn build(
    files: &[FileDiff],
    notes: &[Note],
    folded: &HashSet<String>,
    editing: Option<u64>,
    writing: Option<Sel>,
) -> Built {
    let mut out = Built::default();
    let mut under: HashMap<Line, Vec<Row>> = HashMap::new();
    let mut changed: HashMap<usize, Vec<Row>> = HashMap::new();
    let mut gone: Vec<(&str, Vec<Row>)> = Vec::new();
    for n in notes {
        let card = if editing == Some(n.id) {
            Row::Composer
        } else {
            Row::Note(n.id)
        };
        match n.place(files) {
            Place::At(s) => {
                if !matches!(n.state, NoteState::Sent { .. }) {
                    let lines = (s.from..=s.to).map(|i| (s.file, s.hunk, i));
                    out.noted.extend(lines);
                }
                under.entry((s.file, s.hunk, s.to)).or_default().push(card);
            }
            Place::Changed(file) => {
                out.changed.insert(n.id);
                changed.entry(file).or_default().push(card);
            }
            Place::Gone => match gone.iter_mut().find(|(path, _)| *path == n.path) {
                Some((_, cards)) => cards.push(card),
                None => gone.push((&n.path, vec![card])),
            },
        }
    }
    if let Some(s) = writing {
        under.entry(s.last()).or_default().push(Row::Composer);
    }
    for (fi, f) in files.iter().enumerate() {
        if fi > 0 {
            out.rows.push(Row::Gap);
        }
        out.rows.push(Row::File(fi));
        let lineless = f.binary || f.hunks.is_empty();
        if folded.contains(&f.path) {
            if is_big(f) {
                out.rows.push(Row::Lineless(fi));
            }
            continue;
        }
        out.rows.extend(changed.remove(&fi).unwrap_or_default());
        if lineless {
            out.rows.push(Row::Lineless(fi));
        }
        for (hi, h) in f.hunks.iter().enumerate() {
            out.rows.push(Row::Hunk(fi, hi));
            for i in 0..h.lines.len() {
                let line = (fi, hi, i);
                out.rows.push(Row::Line(line));
                out.rows.extend(under.remove(&line).unwrap_or_default());
            }
        }
    }
    for (path, cards) in gone {
        if !out.rows.is_empty() {
            out.rows.push(Row::Gap);
        }
        out.rows.push(Row::Gone(path.to_string()));
        out.rows.extend(cards);
    }
    out.rows.push(Row::End);
    out
}

pub(super) fn is_big(f: &FileDiff) -> bool {
    let (added, removed) = f.counts();
    added + removed > BIG
}

/// The main column's width: the window less the two panes.
pub(super) fn main_width(root: &Root) -> f32 {
    let right = if crate::right_pane::mounted(root) {
        crate::right_pane::WIDTH
    } else {
        0.0
    };
    f32::from(root.width) - root.left_w - right
}

pub(super) fn is_wide(root: &Root) -> bool {
    main_width(root) >= WIDE
}

/// Where code, paths and cards start.
pub(super) fn code_x(root: &Root) -> f32 {
    if is_wide(root) {
        PAD + NUMBER_W * 2.0 + PAD + SIGN_W
    } else {
        PAD + NUMBER_W + PAD / 2.0 + SIGN_W
    }
}

/// The words of `lines[i]` that its paired line does not share, in bytes of
/// [`shown`]. A run of removed lines pairs with the run of added lines right
/// after it when both are as long, and a pair that shares less than half its
/// text marks nothing.
pub(super) fn changed_words(lines: &[DiffLine], i: usize) -> Option<Range<usize>> {
    let sign = lines.get(i)?.sign();
    if sign == ' ' {
        return None;
    }
    let run_end = |at: usize, sign: char| {
        let run = lines.iter().skip(at).take_while(|l| l.sign() == sign);
        at + run.count()
    };
    let run_start = |at: usize, sign: char| {
        let run = lines.iter().take(at).rev().take_while(|l| l.sign() == sign);
        at - run.count()
    };
    let (removed, added) = if sign == '-' {
        (run_start(i, '-'), run_end(i, '-'))
    } else {
        let added = run_start(i, '+');
        (run_start(added, '-'), added)
    };
    if added - removed != run_end(added, '+') - added {
        return None;
    }
    let other = if sign == '-' {
        i + (added - removed)
    } else {
        i - (added - removed)
    };
    let text = |at: usize| Some(shown(lines.get(at)?.text()).chars().collect::<Vec<_>>());
    let (mine, theirs) = (text(i)?, text(other)?);
    let same = |(a, b): &(&char, &char)| a == b;
    let short = mine.len().min(theirs.len());
    let mut head = mine.iter().zip(&theirs).take_while(same).count();
    let tails = mine.iter().rev().zip(theirs.iter().rev());
    let mut tail = tails.take(short - head).take_while(same).count();
    // Widen to whole words, so half a name is never marked.
    let word = |at: Option<usize>| {
        let c = at.and_then(|at| mine.get(at));
        c.is_some_and(|c| c.is_alphanumeric() || *c == '_')
    };
    while head > 0 && word(head.checked_sub(1)) {
        head -= 1;
    }
    while tail > 0 && word(Some(mine.len() - tail)) {
        tail -= 1;
    }
    let long = mine.len().max(theirs.len());
    if (head + tail) * 2 < long || head + tail >= mine.len() {
        return None;
    }
    let bytes = |chars: usize| mine.iter().take(chars).map(|c| c.len_utf8()).sum::<usize>();
    Some(bytes(head)..bytes(mine.len() - tail))
}

/// A line's text as the view draws it: a tab is four cells.
fn shown(text: &str) -> String {
    text.replace('\t', "    ")
}

/// One list row.
pub(super) fn row(
    root: &mut Root,
    ix: usize,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> AnyElement {
    let Some(v) = root.diff.as_ref() else {
        return div().into_any_element();
    };
    let next_is_card = matches!(v.rows.get(ix + 1), Some(Row::Note(_) | Row::Composer));
    let p = root.palette;
    match v.rows.get(ix) {
        None => div().into_any_element(),
        Some(Row::Gap) => div().h(px(12.0)).into_any_element(),
        Some(Row::End) => div().h(px(40.0)).into_any_element(),
        Some(Row::File(file)) => file_header(root, v, *file, "row", cx).into_any_element(),
        Some(Row::Gone(path)) => header_bar(&p)
            .pl(px(code_x(root)))
            .child(path_text(path, &p))
            .child(small("No longer in the diff", &p))
            .into_any_element(),
        Some(Row::Hunk(file, hunk)) => hunk_header(root, v, *file, *hunk, cx).into_any_element(),
        Some(Row::Line(line)) => line_row(root, v, *line, cx).into_any_element(),
        Some(Row::Lineless(file)) => div()
            .pl(px(code_x(root)))
            .pr(px(PAD))
            .pt(px(4.0))
            .pb(px(8.0))
            .text_color(rgb(p.muted))
            .child(lineless(v.files().get(*file)))
            .into_any_element(),
        Some(Row::Note(id)) => match root.review.store.note(&v.id, *id) {
            Some(note) => {
                let card = note_card(root, v, note, cx);
                card_slot(root, next_is_card).child(card).into_any_element()
            }
            None => div().into_any_element(),
        },
        Some(Row::Composer) => match v.composer.as_ref() {
            Some(c) => card_slot(root, next_is_card)
                .child(select::composer_card(root, c, window, cx))
                .into_any_element(),
            None => div().into_any_element(),
        },
    }
}

fn lineless(f: Option<&FileDiff>) -> String {
    match f {
        Some(f) if f.binary => "Binary file. No lines to show.".into(),
        Some(f) if is_big(f) => {
            let (added, removed) = f.counts();
            let n = added + removed;
            format!("Large file, folded. Open it to read {n} lines.")
        }
        _ => "No lines changed. The file moved or changed its mode.".into(),
    }
}

/// The space a card sits in: on the code column, close to its neighbors.
fn card_slot(root: &Root, next_is_card: bool) -> Div {
    div()
        .w_full()
        .pl(px(code_x(root)))
        .pr(px(PAD))
        .pt(px(6.0))
        .when(!next_is_card, |d| d.pb(px(8.0)))
}

/// A card's shape: a raised block, with no outline and no edge stripe.
pub(super) fn card(p: &Palette) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .rounded(px(4.0))
        .bg(rgb(p.raised))
        .px(px(12.0))
        .pt(px(8.0))
        .pb(px(10.0))
}

/// A card's first line: the author and the lines it is about.
pub(super) fn card_top(lines: &[DiffLine], p: &Palette) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .h(px(16.0))
        .mb(px(4.0))
        .text_size(px(ui::SMALL))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .child("You"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(p.muted))
                .child(range_label(lines)),
        )
}

fn note_card(root: &Root, v: &DiffView, note: &Note, cx: &mut Context<Root>) -> Stateful<Div> {
    let p = root.palette;
    let id = note.id;
    let picked = v.at_note == Some(id);
    let act = |name: &'static str, label: &'static str, act: DiffAct, cx: &mut Context<Root>| {
        word(format!("diff-{name}-{id}"), label, act, &p, cx)
    };
    let mut top = card_top(&note.lines, &p);
    if v.changed.contains(&id) {
        top = top.child(
            div()
                .flex_none()
                .text_color(rgb(p.warn))
                .child("These lines changed"),
        );
    }
    let quiet = |t: String| div().flex_none().text_color(rgb(p.muted)).child(t);
    top = match &note.state {
        _ if root.sending(&v.id, id) => top.child(quiet("Sending".into())),
        NoteState::Sent { to } => top.child(quiet(format!("Sent to {to}"))),
        NoteState::Draft => top
            .child(ui::tag("Draft, not sent", p.fg, &p).bg(rgb(p.row_fill)))
            .child(act("edit", "Resume", DiffAct::Edit(id), cx).when(picked, |d| d.underline()))
            .child(act("delete", "Discard", DiffAct::Delete(id), cx)),
        NoteState::Queued => top
            .child(act("edit", "Edit", DiffAct::Edit(id), cx).when(picked, |d| d.underline()))
            .child(act("delete", "Delete", DiffAct::Delete(id), cx)),
    };
    let blank = note.text.is_empty();
    let sent = matches!(note.state, NoteState::Sent { .. });
    let text = if blank {
        "No note. These lines go as they are.".to_string()
    } else {
        note.text.clone()
    };
    card(&p)
        .id(ElementId::Name(format!("diff-note-{id}").into()))
        .debug_selector(move || format!("diff-note-{id}"))
        .child(top)
        .child(
            div()
                .w_full()
                .max_w(px(640.0))
                .font_family(ui::PROSE)
                .text_size(px(13.0))
                .line_height(px(19.0))
                .when(blank || sent, |d| d.text_color(rgb(p.muted)))
                .child(text),
        )
}

/// A plain word that acts on click.
pub(super) fn word(
    id: String,
    label: &'static str,
    act: DiffAct,
    p: &Palette,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let fg = p.fg;
    let selector = id.clone();
    div()
        .id(ElementId::Name(id.into()))
        .debug_selector(move || selector)
        .flex_none()
        .cursor_pointer()
        .text_color(rgb(p.muted))
        .hover(move |s| s.text_color(rgb(fg)))
        .child(label)
        .on_click(cx.listener(move |root, _, _, cx| root.act(Action::Diff(act.clone()), cx)))
}

fn small(t: impl Into<gpui::SharedString>, p: &Palette) -> Div {
    div()
        .flex_none()
        .whitespace_nowrap()
        .text_size(px(ui::SMALL))
        .text_color(rgb(p.muted))
        .child(t.into())
}

fn header_bar(p: &Palette) -> Div {
    div()
        .w_full()
        .h(px(FILE_H))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .pr(px(PAD))
        .bg(rgb(p.panel))
}

/// A path whose folder yields first, so the file's own name stays whole.
fn path_text(path: &str, p: &Palette) -> Div {
    let cut = path.rfind('/').map_or(0, |at| at + 1);
    let (dir, name) = path.split_at_checked(cut).unwrap_or(("", path));
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_row()
        .overflow_hidden()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(rgb(p.muted))
                .child(dir.to_string()),
        )
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .font_weight(FontWeight::SEMIBOLD)
                .child(name.to_string()),
        )
}

/// A file's header. `at` keeps the ids of the row and the stuck copy apart.
pub(super) fn file_header(
    root: &Root,
    v: &DiffView,
    file: usize,
    at: &'static str,
    cx: &mut Context<Root>,
) -> Div {
    let p = root.palette;
    let Some(f) = v.files().get(file) else {
        return div();
    };
    let (added, removed) = f.counts();
    let counts = if f.binary {
        "binary".to_string()
    } else {
        format!("+{added} \u{2212}{removed}")
    };
    let folded = v.folded.contains(&f.path);
    let caret = if folded { Mark::Shut } else { Mark::Caret };
    header_bar(&p)
        .child(
            div()
                .id(ElementId::Name(format!("diff-fold-{at}-{file}").into()))
                .debug_selector(move || format!("diff-fold-{at}-{file}"))
                .w(px(code_x(root) - 12.0))
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .pl(px(PAD))
                .cursor_pointer()
                .child(mark(caret, p.muted))
                .on_click(cx.listener(move |root, _, _, cx| {
                    root.act(Action::Diff(DiffAct::Fold(file)), cx);
                })),
        )
        .child(path_text(&f.path, &p))
        .children(note_count(super::waiting(root, &f.path), &p))
        .child(small(counts, &p))
}

/// The comment mark and how many wait on a file; nothing for none.
pub(crate) fn note_count(n: usize, p: &Palette) -> Option<Div> {
    (n > 0).then(|| {
        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(3.0))
            .text_size(px(ui::SMALL))
            .text_color(rgb(p.fg))
            .child(mark(Mark::Note, p.fg))
            .child(n.to_string())
    })
}

/// A hunk's header: git's own line, and a click takes the whole hunk.
fn hunk_header(
    root: &Root,
    v: &DiffView,
    file: usize,
    hunk: usize,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let p = root.palette;
    let title = v.files().get(file).and_then(|f| f.hunks.get(hunk));
    let title = title.map(|h| {
        format!(
            "@@ \u{2212}{},{} +{},{} @@ {}",
            h.old_start, h.old_len, h.new_start, h.new_len, h.heading
        )
    });
    div()
        .id(ElementId::Name(format!("diff-hunk-{file}-{hunk}").into()))
        .debug_selector(move || format!("diff-hunk-{file}-{hunk}"))
        .group("diff-hunk")
        .w_full()
        .h(px(HUNK_H))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .pl(px(code_x(root)))
        .pr(px(PAD))
        .text_size(px(ui::SMALL))
        .text_color(rgb(p.muted))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(p.hover)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(title.unwrap_or_default()),
        )
        .child(
            div()
                .flex_none()
                .text_color(rgb(p.fg))
                .opacity(0.0)
                .group_hover("diff-hunk", |s| s.opacity(1.0))
                .child("Select hunk"),
        )
        .on_click(cx.listener(move |root, _, _, cx| {
            root.act(Action::Diff(DiffAct::Hunk(file, hunk)), cx);
        }))
}

/// One code line. Its numbers and its sign take the mouse; the code column
/// selects nothing.
fn line_row(root: &Root, v: &DiffView, at: Line, cx: &mut Context<Root>) -> Stateful<Div> {
    let p = root.palette;
    let (file, hunk, i) = at;
    let lines = v.hunk_lines(file, hunk);
    let Some(line) = lines.get(i) else {
        return div().id("diff-no-line");
    };
    let sign = line.sign();
    let writing = v.composer.is_some();
    let on = v.sel.is_some_and(|s| s.covers(at));
    let end = on && !writing && v.drag.is_none() && v.sel.is_some_and(|s| s.last() == at);
    let forced = v.hover == Some(at);
    let bold = on || v.noted.contains(&at);
    let name = format!("{file}-{hunk}-{i}");
    let selector = format!("diff-no-{name}");
    let numbers = numbers(line, on, bold || forced, bold, is_wide(root), &p)
        .debug_selector(move || selector)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |root, ev: &MouseDownEvent, _, cx| {
                select::down(root, at, false, ev.modifiers.shift, cx);
            }),
        );
    let hand = if v.drag.is_some() {
        CursorStyle::ResizeUpDown
    } else {
        CursorStyle::PointingHand
    };
    // The plus shows under the pointer and on a selection's last line. On
    // the rest of a selection the sign cell starts a new one.
    let plus = !on || end;
    div()
        .id(ElementId::Name(format!("diff-line-{name}").into()))
        .debug_selector(move || format!("diff-line-{name}"))
        .group("diff-line")
        .w_full()
        .flex()
        .flex_row()
        .min_h(px(LINE_H))
        .line_height(px(LINE_H))
        .bg(rgb(p.diff_fill(sign, on)))
        .on_mouse_move(cx.listener(move |root, ev: &MouseMoveEvent, _, cx| {
            if ev.pressed_button == Some(MouseButton::Left) {
                select::dragged(root, at, cx);
            }
        }))
        .child(numbers.cursor(hand))
        .child(
            sign_cell(sign, on, &p)
                .cursor(hand)
                .when(plus, |d| d.child(plus_button(end || forced, &p)))
                .debug_selector(move || format!("diff-plus-{file}-{hunk}-{i}"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |root, ev: &MouseDownEvent, _, cx| {
                        select::down(root, at, plus, ev.modifiers.shift, cx);
                    }),
                ),
        )
        .child(code(root, lines, i, on))
}

/// The number cells: both numbers, or the one that names the line when the
/// column is narrow. A selected line flips them to ink.
fn numbers(line: &DiffLine, on: bool, lit: bool, bold: bool, wide: bool, p: &Palette) -> Div {
    let cell = |n: Option<u64>, w: f32, pad: f32| {
        div()
            .w(px(w))
            .flex_none()
            .pr(px(pad))
            .flex()
            .flex_row()
            .justify_end()
            .child(n.map(|n| n.to_string()).unwrap_or_default())
    };
    let ink = match (on, lit) {
        (true, _) => p.bg,
        (_, true) => p.fg,
        _ => p.muted,
    };
    let fg = p.fg;
    let row = div()
        .flex_none()
        .flex()
        .flex_row()
        .pl(px(PAD))
        .text_size(px(ui::SMALL))
        .text_color(rgb(ink))
        .when(on, |d| d.bg(rgb(fg)))
        .when(!on, |d| {
            d.group_hover("diff-line", move |s| s.text_color(rgb(fg)))
        })
        .when(bold, |d| d.font_weight(FontWeight::SEMIBOLD));
    if wide {
        row.child(cell(line.old_no(), NUMBER_W, 0.0)).child(cell(
            line.new_no(),
            NUMBER_W + PAD,
            6.0,
        ))
    } else {
        let one = line.new_no().or(line.old_no());
        row.child(cell(one, NUMBER_W + PAD / 2.0, 6.0))
    }
}

fn sign_cell(sign: char, on: bool, p: &Palette) -> Div {
    let (glyph, color) = match sign {
        '+' => ("+", p.ok),
        '-' => ("\u{2212}", p.error),
        _ => ("", p.muted),
    };
    div()
        .relative()
        .w(px(SIGN_W))
        .flex_none()
        .flex()
        .flex_row()
        .justify_center()
        .text_color(rgb(if on { p.fg } else { color }))
        .child(glyph)
}

fn plus_button(shown: bool, p: &Palette) -> Div {
    div()
        .absolute()
        .left(px(2.0))
        .top_0()
        .size(px(20.0))
        .rounded(px(4.0))
        .bg(rgb(p.fg))
        .flex()
        .items_center()
        .justify_center()
        .when(!shown, |d| {
            d.opacity(0.0).group_hover("diff-line", |s| s.opacity(1.0))
        })
        .child(mark(Mark::Plus, p.bg))
}

/// The code, wrapped at its own indent, with the changed words tinted.
fn code(root: &Root, lines: &[DiffLine], i: usize, on: bool) -> Div {
    let p = root.palette;
    let text = lines.get(i).map(|l| shown(l.text())).unwrap_or_default();
    let body = text.trim_start();
    let indent = text.len() - body.len();
    let cells = text.chars().count() - body.chars().count();
    let sign = lines.get(i).map_or(' ', DiffLine::sign);
    let words = changed_words(lines, i)
        .map(|r| r.start.saturating_sub(indent)..r.end.saturating_sub(indent))
        .filter(|r| !r.is_empty() && body.get(r.clone()).is_some());
    let tint = HighlightStyle {
        background_color: Some(rgb(p.diff_word(sign, on)).into()),
        ..HighlightStyle::default()
    };
    let shown = if body.is_empty() { " " } else { body };
    let styled = StyledText::new(shown.to_string()).with_highlights(words.map(|r| (r, tint)));
    div()
        .flex_1()
        .min_w_0()
        .pl(root.adv * cells as f32)
        .pr(px(PAD))
        .child(styled)
}

/// The view's small drawn marks: the chrome fonts carry no such glyphs at
/// this weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    Plus,
    /// An open fold, or a menu.
    Caret,
    /// A shut fold.
    Shut,
    Note,
    Cross,
    Warn,
    Tick,
}

pub(crate) fn mark(mark: Mark, color: u32) -> impl IntoElement {
    // Each stroke is a run of points in a 12 by 12 box.
    let strokes: &'static [&'static [(f32, f32)]] = match mark {
        Mark::Plus => &[&[(6.0, 2.0), (6.0, 10.0)], &[(2.0, 6.0), (10.0, 6.0)]],
        Mark::Caret => &[&[(3.0, 4.5), (6.0, 7.5), (9.0, 4.5)]],
        Mark::Shut => &[&[(4.5, 3.0), (7.5, 6.0), (4.5, 9.0)]],
        Mark::Note => &[&[
            (1.5, 2.0),
            (10.5, 2.0),
            (10.5, 8.5),
            (6.0, 8.5),
            (3.5, 10.5),
            (3.5, 8.5),
            (1.5, 8.5),
            (1.5, 2.0),
        ]],
        Mark::Cross => &[&[(3.0, 3.0), (9.0, 9.0)], &[(9.0, 3.0), (3.0, 9.0)]],
        Mark::Warn => &[
            &[(6.0, 1.5), (11.0, 10.5), (1.0, 10.5), (6.0, 1.5)],
            &[(6.0, 5.0), (6.0, 7.5)],
            &[(6.0, 8.6), (6.0, 9.4)],
        ],
        Mark::Tick => &[&[(2.0, 6.5), (5.0, 9.5), (10.0, 3.0)]],
    };
    let width = if mark == Mark::Plus { 1.8 } else { 1.4 };
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            for stroke in strokes {
                let mut path = PathBuilder::stroke(px(width));
                for (i, (x, y)) in stroke.iter().enumerate() {
                    let at = bounds.origin + point(px(*x), px(*y));
                    if i == 0 {
                        path.move_to(at);
                    } else {
                        path.line_to(at);
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(color));
                }
            }
        },
    )
    .size(px(12.0))
    .flex_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_words_mark_whole_words_of_a_pair_and_skip_a_rewrite() {
        let line = |sign: char, text: &str| match sign {
            '-' => DiffLine::Del {
                no: 1,
                text: text.into(),
            },
            _ => DiffLine::Add {
                no: 1,
                text: text.into(),
            },
        };
        let lines = [
            line('-', "\tlet text = self.chat.draft.take();"),
            line('-', "one thing"),
            line('+', "\tlet text = self.deliver_feedback();"),
            line('+', "and quite another altogether"),
        ];
        let words = |i: usize| {
            let text = shown(lines.get(i).unwrap().text());
            changed_words(&lines, i).and_then(|r| text.get(r).map(str::to_string))
        };
        assert_eq!(words(0).as_deref(), Some("chat.draft.take"));
        assert_eq!(words(2).as_deref(), Some("deliver_feedback"));
        assert_eq!((words(1), words(3)), (None, None));
        let uneven = lines.get(1..).unwrap();
        assert_eq!(changed_words(uneven, 0), None, "one line against two");
    }
}
