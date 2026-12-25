//! The diff view in the main column: one session's working diff, opened
//! from a Changes card row. Every hunk line is clickable: the click opens
//! a one-line comment field under the line, and Enter queues the comment
//! there. The queue lives on the Root across view switches, so Esc to the
//! agent and back never loses a comment, and the footer counts what is
//! waiting to go back to the agent.

use gpui::{div, prelude::*, px, rgb, Context, Div, ElementId, Stateful};

use super::chat::composer::Draft;
use super::feedback::{Comment, Queue};
use super::keys::Key;
use super::palette::Palette;
use super::right_pane::{parse_diff, read_diff, DiffFailed, DiffLine, FileDiff};
use super::ui::{self, Role};
use super::window::{Action, MainView, Root};
use fno::proto::chat_event::SessionKey;
use fno::proto::Color;

/// One session's working diff, open in the main column.
pub struct DiffView {
    /// The session whose working diff this view reads.
    pub key: SessionKey,
    pub recipient: SessionKey,
    pub selected: Queue,
    /// The working directory the read ran in.
    pub cwd: String,
    /// The view to return to when the diff closes.
    pub back: MainView,
    /// The parsed diff, or why the read failed.
    pub diff: Option<Result<Vec<FileDiff>, DiffFailed>>,
    /// A read is running off the UI thread.
    pub reading: bool,
    /// The comments queued so far, in queue order.
    pub queue: Queue,
    /// The line the comment field is open on: (path, line no, deleted).
    pub open_line: Option<(String, u64, bool)>,
    /// The comment field's draft.
    pub draft: Draft,
}

impl DiffView {
    pub(super) fn batch(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(lines) = self.selected.batch() {
            parts.push(lines.replacen("Diff comments", "Selected diff lines", 1));
        }
        if let Some(comments) = self.queue.batch() {
            parts.push(comments);
        }
        (!parts.is_empty()).then(|| format!("Review of {}\n{}", self.cwd, parts.join("\n\n")))
    }
}

/// The diff view: header over the scrollable hunks, each line clickable
/// into a comment, the queued comments under their lines, and the footer
/// count. The send itself lands with the delivery task.
pub(super) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let Some(v) = root.diff.as_ref() else {
        return div();
    };
    let back = v.back;
    let repo = v
        .cwd
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(&v.cwd)
        .to_string();
    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .pb_1()
        .child(ui::text(format!("Diff · {repo}"), Role::Heading, &p))
        .child(div().flex_1())
        .child(
            div()
                .id(ElementId::Name("diff-close".into()))
                .px_2()
                .cursor_pointer()
                .hover(move |s| s.text_color(rgb(p.fg)))
                .child(ui::text("×", Role::Meta, &p))
                .on_click(cx.listener(move |root, _, _, cx| root.act(Action::Show(back), cx))),
        );
    let mut body = div()
        .id("diff-body")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap_3();
    match v.diff.as_ref() {
        None if v.reading => body = body.child(ui::quiet("reading…", &p)),
        None => body = body.child(ui::quiet("no diff read yet", &p)),
        Some(Err(DiffFailed::NotARepo)) => body = body.child(ui::quiet("not a git repository", &p)),
        Some(Err(DiffFailed::Git(e))) => {
            body = body.child(ui::text(e.clone(), Role::Fact, &p).text_color(rgb(p.error)));
        }
        Some(Ok(files)) => {
            // Element ids run over one counter, so no two rows share one.
            let mut n = 0u64;
            for f in files {
                body = body.child(file_block(v, f, &p, &mut n, cx));
            }
        }
    }
    let n = v.queue.len();
    let lines = v.selected.len();
    let selected_label = format!(
        "{lines} {} selected",
        if lines == 1 { "line" } else { "lines" }
    );

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .px_3()
        .pb_2()
        .overflow_hidden()
        .child(header)
        .child(body)
        .child(recipient_picker(root, v, cx))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .pt_1()
                .child(ui::text(
                    match n {
                        0 => format!("{selected_label} · click text to comment"),
                        1 => format!("{selected_label} · 1 comment queued"),
                        n => format!("{selected_label} · {n} comments queued"),
                    },
                    Role::Meta,
                    &p,
                ))
                .child(
                    ui::button(
                        ElementId::Name("diff-send".into()),
                        "Send feedback",
                        ui::Button::Primary,
                        &p,
                    )
                    .debug_selector(|| "diff-send".into())
                    .on_click(
                        cx.listener(move |root, _, _, cx| root.act(Action::SendFeedback, cx)),
                    ),
                ),
        )
}

fn recipient_picker(root: &Root, v: &DiffView, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let mut recipients =
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .child(ui::text("Send to:", Role::Meta, &p));
    let mut count = 0;
    for a in &root.layout.agents {
        let (Some(session), Some(harness)) = (&a.harness_session_id, &a.harness) else {
            continue;
        };
        let key = SessionKey {
            harness: harness.clone(),
            session_id: session.clone(),
            subagent: None,
        };
        if super::chat::target_pane(root, &key).is_none() {
            continue;
        }
        count += 1;
        let chosen = key == v.recipient;
        recipients = recipients.child(
            ui::button(
                ElementId::Name(format!("diff-recipient-{}", a.name).into()),
                format!("{}{}", if chosen { "● " } else { "" }, a.name),
                if chosen {
                    ui::Button::Primary
                } else {
                    ui::Button::Quiet
                },
                &p,
            )
            .on_click(cx.listener(move |root, _, _, cx| {
                if let Some(v) = root.diff.as_mut() {
                    v.recipient = key.clone();
                }
                cx.notify();
            })),
        );
    }
    if count == 0 {
        recipients = recipients.child(ui::text(
            "No running worker has a visible pane. Open a worker pane to send feedback.",
            Role::Meta,
            &p,
        ));
    }
    recipients
}

/// One file's block: its path over each hunk's lines. An entry with no
/// hunks (binary, rename-only, mode-only) names itself and stops.
fn file_block(v: &DiffView, f: &FileDiff, p: &Palette, n: &mut u64, cx: &mut Context<Root>) -> Div {
    let mut out = div()
        .flex()
        .flex_col()
        .gap_1()
        .child(ui::text(f.path.clone(), Role::Name, p));
    if f.binary || f.hunks.is_empty() {
        return out.child(ui::quiet("no lines", p));
    }
    for h in &f.hunks {
        for line in &h.lines {
            out = out.child(line_row(v, &f.path, line, *n, p, cx));
            *n += 1;
        }
    }
    out
}

/// One diff line as a clickable row: its number, its sign, its text in
/// the ANSI color the sign reads as, then any queued comment under it,
/// then the open field under its own line.
fn line_row(
    v: &DiffView,
    path: &str,
    line: &DiffLine,
    n: u64,
    p: &Palette,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let (no, sign, text, color) = match line {
        DiffLine::Add { no, text } => (*no, "+", text, p.fg(Color::Indexed(10))),
        DiffLine::Del { no, text } => (*no, "-", text, p.fg(Color::Indexed(9))),
        DiffLine::Ctx { no, text } => (*no, " ", text, p.muted),
    };
    // A deleted line's number names the old file: a comment carries the
    // side, so it cannot land on the new-file line sharing the number.
    let deleted = matches!(line, DiffLine::Del { .. });
    let selected = v.selected.contains(path, no, deleted);
    let selection = Comment {
        path: path.into(),
        line: no,
        deleted,
        text: format!("{sign}{text}"),
    };
    let toggle = div()
        .id(ElementId::Name(format!("diff-select-{n}").into()))
        .w(px(24.0))
        .flex_none()
        .cursor_pointer()
        .child(ui::text(if selected { "☑" } else { "☐" }, Role::Body, p))
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            if let Some(v) = root.diff.as_mut() {
                v.selected.toggle(selection.clone());
            }
            cx.notify();
        }));
    let fill = *p;
    let mut row =
        div()
            .id(ElementId::Name(format!("diff-line-{n}").into()))
            .debug_selector(move || format!("diff-line-{n}"))
            .flex()
            .flex_col()
            .w_full()
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(fill.row_fill)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .w_full()
                    .child(toggle)
                    .child(div().w(px(36.0)).flex_none().child(ui::text(
                        no.to_string(),
                        Role::Meta,
                        p,
                    )))
                    .child(
                        div().w(px(14.0)).flex_none().child(
                            ui::text(sign.to_string(), Role::Body, p).text_color(rgb(color)),
                        ),
                    )
                    // min_w_0 lets the text shrink inside the row, so a long
                    // line ellipsizes at the pane's padding instead of running
                    // under its edge (D3011).
                    .child(
                        ui::text(text.clone(), Role::Body, p)
                            .text_color(rgb(color))
                            .min_w_0(),
                    ),
            );
    for c in v
        .queue
        .rows()
        .iter()
        .filter(|c| c.path == path && c.line == no && c.deleted == deleted)
    {
        row = row.child(
            div().flex().flex_row().w_full().pl(px(74.0)).child(
                ui::text(format!("· {}", c.text), Role::Meta, p)
                    .text_color(rgb(p.accent))
                    .min_w_0(),
            ),
        );
    }
    if v.open_line
        .as_ref()
        .is_some_and(|(op, on, od)| op == path && *on == no && *od == deleted)
    {
        row = row.child(field_row(v, path, no, deleted, p));
    }
    let open = (path.to_string(), no, deleted);
    row.on_click(cx.listener(move |root, _, _, cx| {
        root.act(Action::CommentLine(open.0.clone(), open.1, open.2), cx);
    }))
}

/// The one-line comment field open under its line: the place it names,
/// the draft after the caret. Keys route through `key`; enter queues,
/// escape closes the field, then the view.
fn field_row(v: &DiffView, path: &str, no: u64, deleted: bool, p: &Palette) -> Div {
    let typed = v.draft.text();
    let mark = if deleted { " (deleted line)" } else { "" };
    let line = if typed.is_empty() {
        format!("comment for {path}:{no}{mark} · enter queues, esc closes ▏")
    } else {
        format!("{typed}▏")
    };
    div()
        .flex()
        .flex_row()
        .w_full()
        .pl(px(74.0))
        .pr_2()
        .py_1()
        .gap(px(6.0))
        .debug_selector(|| "diff-composer".into())
        .border_1()
        .border_color(rgb(p.accent))
        .child(ui::text(format!("{path}:{no}{mark}"), Role::Fact, p).flex_none())
        .child(ui::text(line, Role::Body, p).min_w_0())
}

/// The diff view's keys. True when the view took the key. The open field
/// edits with the answer sheet's grammar: escape closes the field, then
/// the view; enter queues a non-blank comment and closes the field; the
/// editing keys and clean text land in the draft. A cmd or ctrl key falls
/// through, so the shortcuts keep running.
pub(super) fn key(root: &mut Root, key: &Key, cx: &mut Context<Root>) -> bool {
    let Some(v) = root.diff.as_mut() else {
        return false;
    };
    if key.cmd || key.ctrl {
        return false;
    }
    if v.draft.marked().is_some() {
        return true;
    }
    let mut done: Option<MainView> = None;
    match key.key {
        "escape" => {
            if v.open_line.take().is_none() {
                done = Some(v.back);
            }
        }
        "enter" if !key.shift => {
            if let Some((path, no, deleted)) = v.open_line.clone() {
                let text = v.draft.text().trim().to_string();
                if !text.is_empty() {
                    v.queue.push(Comment {
                        path,
                        line: no,
                        deleted,
                        text,
                    });
                }
                v.draft = Draft::default();
                v.open_line = None;
            }
        }
        "backspace" => v.draft.backspace(),
        "delete" => v.draft.delete(),
        "left" => v.draft.left(key.shift),
        "right" => v.draft.right(key.shift),
        "home" => v.draft.home(key.shift),
        "end" => v.draft.end(key.shift),
        _ => {
            let Some(text) = key.key_char.as_deref() else {
                return false;
            };
            if text.chars().any(char::is_control) {
                return false;
            }
            if v.open_line.is_none() {
                return false;
            }
            v.draft.replace_selection(text);
        }
    }
    if let Some(back) = done {
        root.act(Action::Show(back), cx);
    }
    cx.notify();
    true
}

/// Seat the diff view and read the session's working diff off the UI
/// thread. An open on the view's own session keeps its queue and field:
/// only a different session or directory seats fresh and drops them.
pub(super) fn open(root: &mut Root, key: SessionKey, cwd: String, cx: &mut Context<Root>) {
    let back = match root.diff.as_ref() {
        Some(v) if root.main == MainView::Diff => v.back,
        _ => root.main,
    };
    let seated = root
        .diff
        .as_ref()
        .is_some_and(|v| v.key == key && v.cwd == cwd);
    if !seated {
        root.diff = Some(DiffView {
            recipient: key.clone(),
            selected: Queue::default(),
            key,
            cwd: cwd.clone(),
            back,
            diff: None,
            reading: true,
            queue: Queue::default(),
            open_line: None,
            draft: Draft::default(),
        });
        let read_cwd = cwd;
        let check_cwd = read_cwd.clone();
        root._diff = Some(cx.spawn(async move |this, cx| {
            let out = cx
                .background_executor()
                .spawn(async move { read_diff(&read_cwd) })
                .await;
            this.update(cx, |root, _| {
                // A seat for another directory replaced this one: the
                // stale read drops instead of clobbering it.
                if let Some(v) = root.diff.as_mut() {
                    if v.reading && v.cwd == check_cwd {
                        v.diff = Some(out);
                        v.reading = false;
                    }
                }
            })
            .ok();
        }));
    }
    if root.main != MainView::Diff {
        root.show(MainView::Diff, cx);
    }
}

/// The shot's diff view: the demo diff parsed through the real parser,
/// two comments queued in queue order, the field open on the window.rs
/// line with a draft typed. The demo world has no git tree, so the read
/// is bypassed and the diff is fixed. Paint only; the live app never
/// calls this.
pub(super) fn demo(root: &mut Root, session: &str) {
    root.pinned = Some(SessionKey {
        harness: "claude".into(),
        session_id: session.into(),
        subagent: None,
    });
    super::right_pane::demo_seat(&mut root.layout.agents, session);
    let mut queue = Queue::default();
    queue.push(Comment {
        path: "crates/fno-app/src/right_pane.rs".into(),
        line: 15,
        deleted: false,
        text: "the queue drops on close: fine, the send lands with it".into(),
    });
    queue.push(Comment {
        path: "crates/fno-app/src/window.rs".into(),
        line: 1702,
        deleted: false,
        text: "deliver the batch through deliver_feedback".into(),
    });
    let mut draft = Draft::default();
    draft.replace_selection("wrap the enter in the settle spawn");
    let mut selected = Queue::default();
    selected.push(Comment {
        path: "crates/fno-app/src/window.rs".into(),
        line: 1702,
        deleted: false,
        text: "+        let text = self.deliver_feedback();".into(),
    });
    root.diff = Some(DiffView {
        recipient: SessionKey {
            harness: "claude".into(),
            session_id: session.into(),
            subagent: None,
        },
        selected,
        key: SessionKey {
            harness: "claude".into(),
            session_id: session.to_string(),
            subagent: None,
        },
        cwd: "checkout".into(),
        back: MainView::Chat,
        diff: Some(Ok(parse_diff(DEMO_DIFF))),
        reading: false,
        queue,
        draft,
        open_line: Some(("crates/fno-app/src/window.rs".into(), 1702, false)),
    });
}

/// The shot fixture: one two-file diff whose hunk counts match its body
/// lines, parsed by `parse_diff` so the view renders exactly what a real
/// read would produce. The queued demo comments name lines the fixture
/// actually carries: right_pane.rs:15 is the first added line and
/// window.rs:1702 is its added `deliver_feedback` line.
pub(super) const DEMO_DIFF: &str = "\
diff --git a/crates/fno-app/src/right_pane.rs b/crates/fno-app/src/right_pane.rs
index 8f2a1c4..b71d9e0 100644
--- a/crates/fno-app/src/right_pane.rs
+++ b/crates/fno-app/src/right_pane.rs
@@ -12,4 +12,6 @@ pub struct Panel {
     pub saved: Saved,
     /// The cwd the last read ran in and what it found.
     changes: Option<(String, Result<Diffstat, DiffFailed>)>,
+    /// The comments queued for the agent's lines.
+    queue: Queue,
     read_at: Option<Instant>,
diff --git a/crates/fno-app/src/window.rs b/crates/fno-app/src/window.rs
index 55c10ab..2e9f8d3 100644
--- a/crates/fno-app/src/window.rs
+++ b/crates/fno-app/src/window.rs
@@ -1700,3 +1700,3 @@ impl Root {
     fn submit_chat(&mut self, cx: &mut Context<Self>) {
         let attach = self.chat.draft.take_attachment();
-        let text = self.chat.draft.take();
+        let text = self.deliver_feedback();
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_lines_and_comments_share_one_review_batch() {
        let source = SessionKey {
            harness: "claude".into(),
            session_id: "source".into(),
            subagent: None,
        };
        let mut view = DiffView {
            key: source.clone(),
            recipient: source,
            selected: Queue::default(),
            cwd: "/repo".into(),
            back: MainView::Chat,
            diff: None,
            reading: false,
            queue: Queue::default(),
            open_line: None,
            draft: Draft::default(),
        };
        assert_eq!(view.batch(), None);
        view.selected.push(Comment {
            path: "a.rs".into(),
            line: 3,
            deleted: true,
            text: "-old".into(),
        });
        assert_eq!(
            view.batch().unwrap(),
            "Review of /repo\nSelected diff lines (1):\na.rs:3 (deleted line)  -old"
        );
        view.queue.push(Comment {
            path: "a.rs".into(),
            line: 3,
            deleted: true,
            text: "keep this".into(),
        });
        assert_eq!(view.batch().unwrap(), "Review of /repo\nSelected diff lines (1):\na.rs:3 (deleted line)  -old\n\nDiff comments (1):\na.rs:3 (deleted line)  keep this");
        assert_eq!(view.selected.len(), 1);
        assert_eq!(view.queue.len(), 1);
    }
}
