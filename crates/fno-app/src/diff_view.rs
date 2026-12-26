//! The diff view in the main column: one session's working diff, read the
//! way git shows it. The user selects lines, writes comments under them,
//! and sends them to a worker as one message.
//!
//! The comments live in the Root's store, not here, so this view can be
//! replaced or dropped and no typed word goes with it.

use std::collections::HashSet;

use gpui::{
    div, list, prelude::*, px, rgb, Context, Div, FontWeight, ListAlignment, ListOffset, ListState,
    MouseButton, SharedString, Window,
};

use super::diff_notes::{place_lines, DiffId, Note, NoteState};
use super::keys::Key;
use super::palette::Palette;
use super::right_pane::{read_diff, DiffFailed, DiffLine, FileDiff};
use super::ui;
use super::window::{Action, MainView, Root};
use fno::proto::chat_event::SessionKey;
use fno::proto::{ClientMsg, Command};

mod demo;
mod rows;
mod select;
mod send_bar;

pub(super) use demo::{demo, demo_roster};
pub(super) use rows::note_count;
pub(super) use select::{typed, Composer};

use rows::{mark, Mark, Row};
use select::{Line, Sel};

/// One session's working diff, open in the main column.
pub struct DiffView {
    /// Whose diff this is, and where it was read.
    pub id: DiffId,
    /// The view to return to when the diff closes.
    pub back: MainView,
    /// The parsed diff, or why the read failed.
    diff: Option<Result<Vec<FileDiff>, DiffFailed>>,
    /// A read is running off the UI thread.
    reading: bool,
    /// The worker a send goes to.
    to: SessionKey,
    sel: Option<Sel>,
    /// A drag over the line numbers runs; true when it began on a plus.
    drag: Option<bool>,
    pub composer: Option<Composer>,
    folded: HashSet<String>,
    /// Files met so far, so a large one folds once and stays as left.
    met: HashSet<String>,
    /// The open worker picker's cursor.
    picker: Option<usize>,
    /// The comment just deleted.
    undo: Option<Note>,
    /// The comment the keys act on.
    at_note: Option<u64>,
    /// The state a shot paints; None in the live app.
    shot: Option<crate::DiffShot>,
    /// The line a shot paints as under the pointer.
    hover: Option<Line>,
    /// The file to show once the read lands.
    jump: Option<String>,
    rows: Vec<Row>,
    noted: HashSet<Line>,
    changed: HashSet<u64>,
    list: ListState,
}

/// What a click or a key does here.
#[derive(Debug, Clone, PartialEq)]
pub enum DiffAct {
    /// Open the focused session's diff, at this file.
    Open(String),
    Close,
    Refresh,
    Fold(usize),
    /// Select a whole hunk.
    Hunk(usize, usize),
    /// Comment on the selection.
    Comment,
    /// Keep what the open field holds.
    Add,
    Cancel,
    Edit(u64),
    Delete(u64),
    Undo,
    /// Open or close the worker picker.
    Picker,
    To(SessionKey),
    Send,
    NextNote,
    /// Show the chat of the worker the comments went to.
    Chat,
}

impl DiffAct {
    /// The stable control id the usage events carry.
    pub fn click_id(&self) -> &'static str {
        match self {
            DiffAct::Open(_) => "open_diff",
            DiffAct::Close => "diff_close",
            DiffAct::Refresh => "diff_refresh",
            DiffAct::Fold(_) => "diff_fold",
            DiffAct::Hunk(_, _) => "diff_hunk",
            DiffAct::Comment => "diff_comment_line",
            DiffAct::Add => "diff_add",
            DiffAct::Cancel => "diff_cancel",
            DiffAct::Edit(_) => "diff_edit",
            DiffAct::Delete(_) => "diff_delete",
            DiffAct::Undo => "diff_undo",
            DiffAct::Picker => "diff_picker",
            DiffAct::To(_) => "diff_worker",
            DiffAct::Send => "send_feedback",
            DiffAct::NextNote => "diff_next_comment",
            DiffAct::Chat => "diff_open_chat",
        }
    }
}

/// How the user left the open field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Leave {
    /// Esc or Cancel: an edit goes back to its saved text.
    Cancel,
    /// Anything else, such as a click on another line: an edit's new words
    /// stay, as a draft.
    Away,
}

impl DiffView {
    fn new(id: DiffId, back: MainView) -> DiffView {
        DiffView {
            to: id.key.clone(),
            id,
            back,
            diff: None,
            reading: false,
            sel: None,
            drag: None,
            composer: None,
            folded: HashSet::new(),
            met: HashSet::new(),
            picker: None,
            undo: None,
            at_note: None,
            shot: None,
            hover: None,
            jump: None,
            rows: Vec::new(),
            noted: HashSet::new(),
            changed: HashSet::new(),
            list: ListState::new(0, ListAlignment::Top, px(400.0)),
        }
    }

    pub(super) fn files(&self) -> &[FileDiff] {
        match &self.diff {
            Some(Ok(files)) => files,
            _ => &[],
        }
    }

    fn hunk_lines(&self, file: usize, hunk: usize) -> &[DiffLine] {
        let hunk = self.files().get(file).and_then(|f| f.hunks.get(hunk));
        hunk.map_or(&[], |h| &h.lines)
    }

    /// Take new rows, and tell the list only of the run that differs, so
    /// the place the user scrolled to holds.
    fn set_rows(&mut self, rows: Vec<Row>) {
        let same = |(a, b): &(&Row, &Row)| a == b;
        let head = self.rows.iter().zip(&rows).take_while(same).count();
        let old = self.rows.iter().skip(head).rev();
        let tail = old
            .zip(rows.iter().skip(head).rev())
            .take_while(same)
            .count();
        let put = rows.len() - head - tail;
        self.list.splice(head..self.rows.len() - tail, put);
        self.rows = rows;
    }

    fn scroll_to_file(&self, file: usize) {
        if let Some(item_ix) = self.rows.iter().position(|r| *r == Row::File(file)) {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.0),
            });
        }
    }
}

/// How many comments wait to go out on one file of the open diff.
pub(super) fn waiting(root: &Root, path: &str) -> usize {
    let Some(v) = root.diff.as_ref() else {
        return 0;
    };
    let notes = super::diff_notes::queued(root.review.store.notes(&v.id));
    notes.filter(|n| n.path == path).count()
}

/// Lay the rows out again after a change to the read, a comment, a fold or
/// the open field.
pub(super) fn sync(root: &mut Root) {
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    if !matches!(v.diff, Some(Ok(_))) {
        v.set_rows(Vec::new());
        return;
    }
    let editing = v.composer.as_ref().and_then(|c| c.edits);
    let writing = v.sel.filter(|_| v.composer.is_some() && editing.is_none());
    let notes = root.review.store.notes(&v.id);
    let built = rows::build(v.files(), notes, &v.folded, editing, writing);
    v.set_rows(built.rows);
    v.noted = built.noted;
    v.changed = built.changed;
}

/// Close the open field and keep its words: a new comment stays as a
/// draft. True when there was a field.
pub(super) fn stash(root: &mut Root, leave: Leave) -> bool {
    let Some(v) = root.diff.as_mut() else {
        return false;
    };
    let Some(c) = v.composer.take() else {
        return false;
    };
    v.sel = None;
    let text = c.draft.text().trim().to_string();
    match c.edits {
        Some(id) => {
            if let Some(n) = root.review.store.note_mut(&v.id, id) {
                let kept = leave == Leave::Away && !text.is_empty() && text != n.text;
                if n.state == NoteState::Draft || kept {
                    n.text = text;
                    n.state = NoteState::Draft;
                }
            }
        }
        None if text.is_empty() => {}
        None => {
            let store = &mut root.review.store;
            store.add(&v.id, c.path, c.lines, text, NoteState::Draft);
        }
    }
    true
}

pub(super) fn keep_draft(root: &mut Root, leave: Leave, cx: &mut Context<Root>) {
    if stash(root, leave) {
        root.save_notes(cx);
        sync(root);
    }
}

/// Leave this diff for another view of it or another diff: the open field's
/// words stay, and the sent comments go.
pub(super) fn leave(root: &mut Root, cx: &mut Context<Root>) {
    keep_draft(root, Leave::Away, cx);
    if let Some(id) = root.diff.as_ref().map(|v| v.id.clone()) {
        drop_sent(root, &id, cx);
    }
}

fn drop_sent(root: &mut Root, id: &DiffId, cx: &mut Context<Root>) {
    if root.review.store.drop_sent(id) {
        root.save_notes(cx);
    }
    let sent = |(about, said): &(DiffId, super::feedback::Said)| {
        about == id && said.end == super::feedback::End::Sent
    };
    if root.review.said.as_ref().is_some_and(sent) {
        root.review.said = None;
    }
    sync(root);
}

/// Open a session's working diff, at `file` when one is named, and read it
/// off the UI thread. The same diff keeps its place, and one that comes back
/// from another view is read again: the worker may have moved on.
pub(super) fn open(
    root: &mut Root,
    key: SessionKey,
    cwd: String,
    file: Option<String>,
    cx: &mut Context<Root>,
) {
    let id = DiffId { key, cwd };
    let back = match root.diff.as_ref() {
        Some(v) if root.main == MainView::Diff => v.back,
        _ => root.main,
    };
    if root.diff.as_ref().is_some_and(|v| v.id == id) {
        if let Some(v) = root.diff.as_mut() {
            v.back = back;
        }
        if root.main != MainView::Diff {
            read(root, cx);
        }
    } else {
        leave(root, cx);
        root.diff = Some(DiffView::new(id, back));
        read(root, cx);
    }
    if let Some(v) = root.diff.as_mut() {
        v.jump = file;
    }
    jump(root);
    if root.main != MainView::Diff {
        root.show(MainView::Diff, cx);
    }
}

/// Show the file a click asked for, once the read holds it.
fn jump(root: &mut Root) {
    let Some(v) = root.diff.as_mut().filter(|v| v.diff.is_some()) else {
        return;
    };
    let Some(path) = v.jump.take() else {
        return;
    };
    if let Some(file) = v.files().iter().position(|f| f.path == path) {
        v.scroll_to_file(file);
    }
}

/// Read the diff again. The one on screen stays until the new one lands.
fn read(root: &mut Root, cx: &mut Context<Root>) {
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    v.reading = true;
    let id = v.id.clone();
    root._diff = Some(cx.spawn(async move |this, cx| {
        let cwd = id.cwd.clone();
        let out = cx
            .background_executor()
            .spawn(async move { read_diff(&cwd) })
            .await;
        this.update(cx, |root, cx| {
            // Another diff replaced this one: its read must not land here.
            if root.diff.as_ref().is_some_and(|v| v.id == id) {
                land(root, out, cx);
            }
        })
        .ok();
    }));
}

/// Show a finished read. The selection and the comments go back to their
/// own lines, wherever those moved.
pub(super) fn land(
    root: &mut Root,
    out: Result<Vec<FileDiff>, DiffFailed>,
    cx: &mut Context<Root>,
) {
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    let held = v.sel.and_then(|s| {
        let lines = v.hunk_lines(s.file, s.hunk).get(s.from()..=s.to())?;
        Some((v.files().get(s.file)?.path.clone(), lines.to_vec()))
    });
    v.reading = false;
    v.drag = None;
    v.diff = Some(out);
    v.sel = held.and_then(|(path, lines)| {
        let file = v.files().iter().position(|f| f.path == path)?;
        place_lines(&lines, file, v.files()).map(Sel::over)
    });
    let new: Vec<(String, bool)> = v
        .files()
        .iter()
        .filter(|f| !v.met.contains(&f.path))
        .map(|f| (f.path.clone(), rows::is_big(f)))
        .collect();
    for (path, big) in new {
        if big {
            v.folded.insert(path.clone());
        }
        v.met.insert(path);
    }
    // A new comment whose lines are gone has no row to sit under: its words
    // stay as a draft card at the head of the file. A failed read shows no
    // row at all.
    let failed = !matches!(v.diff, Some(Ok(_)));
    let adrift = |c: &Composer| failed || (c.edits.is_none() && v.sel.is_none());
    if v.composer.as_ref().is_some_and(adrift) {
        keep_draft(root, Leave::Away, cx);
    }
    sync(root);
    if let Some(v) = root.diff.as_ref() {
        v.list.remeasure();
    }
    jump(root);
    cx.notify();
}

pub(super) fn act(root: &mut Root, act: DiffAct, cx: &mut Context<Root>) {
    if let DiffAct::Open(file) = act {
        return open_file(root, file, cx);
    }
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    if !matches!(act, DiffAct::Undo | DiffAct::Picker | DiffAct::To(_)) {
        v.undo = None;
    }
    let picker = v.picker.take();
    match act {
        DiffAct::Open(_) => {}
        DiffAct::Close => {
            let back = v.back;
            leave(root, cx);
            root.show(back, cx);
        }
        DiffAct::Refresh => {
            let id = v.id.clone();
            drop_sent(root, &id, cx);
            read(root, cx);
        }
        DiffAct::Fold(file) => fold(root, file, cx),
        DiffAct::Hunk(file, hunk) => {
            keep_draft(root, Leave::Away, cx);
            if let Some(v) = root.diff.as_mut() {
                v.at_note = None;
                v.sel = Some(Sel {
                    file,
                    hunk,
                    anchor: 0,
                    head: v.hunk_lines(file, hunk).len().saturating_sub(1),
                });
            }
        }
        DiffAct::Comment => select::open_composer(root),
        DiffAct::Add => add(root, cx),
        DiffAct::Cancel => keep_draft(root, Leave::Cancel, cx),
        DiffAct::Edit(id) => {
            keep_draft(root, Leave::Away, cx);
            select::edit(root, id);
        }
        DiffAct::Delete(id) => delete(root, id, cx),
        DiffAct::Undo => {
            if let Some(n) = v.undo.take() {
                root.review.store.put(&v.id, n);
                root.save_notes(cx);
                sync(root);
            }
        }
        DiffAct::Picker => {
            if picker.is_none() {
                let to = v.to.clone();
                let at = send_bar::workers(root).iter().position(|w| w.key == to);
                if let Some(v) = root.diff.as_mut() {
                    v.picker = Some(at.unwrap_or(0));
                }
            }
        }
        DiffAct::To(key) => v.to = key,
        DiffAct::Send => {
            if v.composer.is_none() {
                let (id, to) = (v.id.clone(), v.to.clone());
                v.sel = None;
                let name = send_bar::name_of(root, &to);
                root.send_review(id, &to, name, cx);
            }
        }
        DiffAct::NextNote => select::step_note(root, true),
        DiffAct::Chat => {
            let to = v.to.clone();
            if let Some((pane, _)) = super::chat::target_pane(root, &to) {
                root.send(ClientMsg::Command(Command::FocusPane(pane)));
            }
            root.show(MainView::Chat, cx);
        }
    }
    cx.notify();
}

/// Show one file of the focused session's diff.
fn open_file(root: &mut Root, file: String, cx: &mut Context<Root>) {
    let shown = root.diff.as_mut().filter(|_| root.main == MainView::Diff);
    if let Some(v) = shown.filter(|v| v.files().iter().any(|f| f.path == file)) {
        v.jump = Some(file);
        jump(root);
        cx.notify();
        return;
    }
    match super::right_pane::diff_target(root) {
        Some((key, cwd)) => open(root, key, cwd, Some(file), cx),
        None => root.say("no pane hosts this session: nothing to read".into(), cx),
    }
}

/// Fold a file, or open it again. A field or a selection in a folded file
/// would take keys unseen, so both close first.
fn fold(root: &mut Root, file: usize, cx: &mut Context<Root>) {
    let Some(v) = root.diff.as_ref() else {
        return;
    };
    let Some(path) = v.files().get(file).map(|f| f.path.clone()) else {
        return;
    };
    if v.composer.as_ref().is_some_and(|c| c.path == path) {
        keep_draft(root, Leave::Away, cx);
    }
    if let Some(v) = root.diff.as_mut() {
        v.sel = v.sel.filter(|s| s.file != file);
        if !v.folded.remove(&path) {
            v.folded.insert(path);
        }
    }
    sync(root);
}

/// Take a comment out, and hold it for Undo. One in a send stays.
fn delete(root: &mut Root, note: u64, cx: &mut Context<Root>) {
    let Some(id) = root.diff.as_ref().map(|v| v.id.clone()) else {
        return;
    };
    if root.sending(&id, note) {
        return;
    }
    let taken = root.review.store.take(&id, note);
    if let Some(v) = root.diff.as_mut() {
        v.at_note = None;
        v.undo = taken;
    }
    root.save_notes(cx);
    sync(root);
}

/// Keep what the field holds as a queued comment. Empty words are a
/// comment too: the lines go alone.
fn add(root: &mut Root, cx: &mut Context<Root>) {
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    let Some(c) = v.composer.take() else {
        return;
    };
    v.sel = None;
    let text = c.draft.text().trim().to_string();
    match c.edits {
        Some(id) => {
            if let Some(n) = root.review.store.note_mut(&v.id, id) {
                n.text = text;
                n.state = NoteState::Queued;
            }
        }
        None => {
            let store = &mut root.review.store;
            store.add(&v.id, c.path, c.lines, text, NoteState::Queued);
        }
    }
    root.review.said = None;
    root.save_notes(cx);
    sync(root);
}

/// The view's keys. True, and stopped, when the view took the key.
pub(super) fn key(root: &mut Root, key: &Key, window: &Window, cx: &mut Context<Root>) {
    if select::key(root, key, window, cx) {
        cx.stop_propagation();
    }
}

pub(super) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let Some(v) = root.diff.as_ref() else {
        return div();
    };
    let out = div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_hidden()
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|root, _, _, cx| select::released(root, cx)),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|root, _, _, cx| select::released(root, cx)),
        )
        .child(header(root, v, cx));
    let notes = root.review.store.notes(&v.id).len();
    let failed = |t: String, color| message("Cannot read the diff", t, color, root);
    let body = match &v.diff {
        None => skeleton(root),
        Some(Err(DiffFailed::NotARepo)) => failed("This is not a git repository.".into(), p.muted),
        Some(Err(DiffFailed::Git(e))) => failed(e.clone(), p.error),
        Some(Ok(files)) if files.is_empty() && notes == 0 => {
            let name = send_bar::name_of(root, &v.id.key);
            let text = format!(
                "{name} has not changed a file since its branch left main. This view reads the \
                 work tree when you press Refresh."
            );
            message("No changes yet", text, p.muted, root)
        }
        Some(Ok(_)) => div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                list(v.list.clone(), cx.processor(rows::row))
                    .flex_1()
                    .w_full(),
            )
            .children(stuck_header(root, v, cx)),
    };
    let shows_lines = matches!(&v.diff, Some(Ok(files)) if !files.is_empty());
    let bar = (shows_lines || notes > 0).then(|| send_bar::render(root, v, cx));
    let picker = v.picker.map(|at| send_bar::picker(root, v, at, cx));
    out.child(body).children(bar).children(picker)
}

/// The header of the file the list has scrolled into, over its own rows.
fn stuck_header(root: &Root, v: &DiffView, cx: &mut Context<Root>) -> Option<Div> {
    let top = v.list.logical_scroll_top();
    let at_header = matches!(v.rows.get(top.item_ix)?, Row::File(_) | Row::Gap);
    if at_header && (top.offset_in_item == px(0.0) || v.rows.get(top.item_ix) == Some(&Row::Gap)) {
        return None;
    }
    let mut above = v.rows.iter().take(top.item_ix + 1).rev();
    let file = above.find_map(|r| match r {
        Row::File(file) => Some(Some(*file)),
        Row::Gone(_) => Some(None),
        _ => None,
    })??;
    let header = rows::file_header(root, v, file, "stuck", cx);
    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .block_mouse_except_scroll()
            .child(header),
    )
}

fn header(root: &Root, v: &DiffView, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let key = &v.id.key;
    let mut agents = root.layout.agents.iter();
    let row = agents.find(|a| a.harness_session_id.as_deref() == Some(key.session_id.as_str()));
    let branch = row.and_then(|a| {
        let base = a.cwd_base.as_deref().unwrap_or("");
        super::start::branch_of(a, base)
    });
    let files = v.files();
    let (added, removed) = totals(files);
    let s = if files.len() == 1 { "" } else { "s" };
    let counts = format!("{} file{s}  +{added} \u{2212}{removed}", files.len());
    let refresh = if v.reading { "Reading…" } else { "Refresh" };
    div()
        .flex_none()
        .w_full()
        .h(px(36.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .px(px(rows::PAD))
        .border_b_1()
        .border_color(rgb(p.border))
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("Changes by {}", send_bar::name_of(root, key))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(p.muted))
                .child(branch.unwrap_or_default().to_string()),
        )
        .when(rows::is_wide(root) && !files.is_empty(), |d| {
            d.child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_color(rgb(p.muted))
                    .child(counts),
            )
        })
        .child(rows::word(
            "diff-refresh".into(),
            refresh,
            DiffAct::Refresh,
            &p,
            cx,
        ))
        .child(
            div()
                .id("diff-close")
                .flex_none()
                .cursor_pointer()
                .child(mark(Mark::Cross, p.muted))
                .on_click(cx.listener(|root, _, _, cx| {
                    root.act(Action::Diff(DiffAct::Close), cx);
                })),
        )
}

/// The lines added and removed over every file.
pub(super) fn totals(files: &[FileDiff]) -> (usize, usize) {
    let counts = files.iter().map(FileDiff::counts);
    counts.fold((0, 0), |(a, r), (added, removed)| (a + added, r + removed))
}

fn message(title: &'static str, text: impl Into<SharedString>, color: u32, root: &Root) -> Div {
    div()
        .flex_1()
        .min_h_0()
        .pt(px(56.0))
        .pr(px(rows::PAD))
        .pl(px(rows::code_x(root)))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .pb(px(4.0))
                .child(title),
        )
        .child(
            div()
                .w_full()
                .max_w(px(428.0))
                .font_family(ui::PROSE)
                .text_size(px(13.0))
                .line_height(px(19.0))
                .text_color(rgb(color))
                .child(text.into()),
        )
}

/// The first read's stand-in for code lines.
fn skeleton(root: &Root) -> Div {
    let p: Palette = root.palette;
    let bars = [340.0, 520.0, 460.0, 280.0, 500.0, 390.0];
    let room = (rows::main_width(root) - rows::code_x(root) - rows::PAD).max(0.0);
    let bar = |w: f32| {
        div()
            .h(px(12.0))
            .my(px(4.0))
            .w(px(w.min(room)))
            .rounded(px(2.0))
            .bg(rgb(p.raised))
    };
    div()
        .flex_1()
        .min_h_0()
        .pt(px(40.0))
        .pl(px(rows::code_x(root)))
        .children(bars.map(bar))
}
