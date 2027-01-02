//! First setup as the app draws it: the steps on the left, one question on
//! the right. The words come from the wizard; this file only lays out one
//! typed question, the step rows and the result.

use std::path::Path;

use gpui::{div, prelude::*, px, rgb, Context, Div, FontWeight, ScrollHandle, Stateful};

use fno::setup_host::{Phase, Summary, Way};
use fno::setup_run::Landed;
use fno::wizard::{split_choice, Mark, StepRow};

use super::first_run;
use super::palette::Palette;
use super::ui::{self, Role};
use super::window::{Root, SetupAct};

/// The rail's width, and the window width under which it becomes a bar.
const RAIL_W: f32 = 320.0;
const NARROW: f32 = 960.0;
/// The question column.
const COLUMN_W: f32 = 640.0;
/// What a user reads as sentences.
const PROSE: f32 = 13.0;

/// The one line that installs fno, from the install guide.
pub(crate) const INSTALL: &str = "curl -fsSL https://fno.sh | sh";

/// How a question is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// One of the choices.
    Pick,
    /// Any of the choices.
    Tick,
    /// One line of text; `Secret` never shows it.
    Line,
    Secret,
}

/// One question from the flow.
#[derive(Debug, Clone)]
pub(crate) struct Question {
    pub screen: &'static str,
    pub prompt: String,
    pub kind: Kind,
    pub choices: Vec<String>,
    /// The choice the flow recommends; `None` when Enter must not answer.
    pub start: Option<usize>,
    pub ticks: Vec<bool>,
}

/// What fills the right side.
#[derive(Debug)]
pub(crate) enum Page {
    /// Work is under way; the line says which.
    Working(String),
    Ask(Question),
    Done(Summary),
    /// This Mac has no `fno`.
    NoFno,
    /// Setup did not start, and why.
    Stopped(String),
}

/// The state one frame draws.
pub(crate) struct View<'a> {
    pub page: &'a Page,
    pub rows: &'a [StepRow],
    pub phase: Option<Phase>,
    /// The GitHub App exchange can still come.
    pub app_open: bool,
    pub notes: &'a [String],
    pub landed: &'a [Landed],
    pub cursor: Option<usize>,
    /// The text field as it may be shown: dots for a secret.
    pub field: String,
    pub back: bool,
    pub scroll: &'a ScrollHandle,
    pub width: f32,
}

impl View<'_> {
    fn narrow(&self) -> bool {
        self.width < NARROW
    }

    /// The steps show once one has started.
    fn stepped(&self) -> bool {
        !self.rows.is_empty()
    }
}

/// The whole window while setup is up.
pub(crate) fn render(v: &View<'_>, p: &Palette, cx: &mut Context<Root>) -> Div {
    let body = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(
            div()
                .id("setup-page")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(v.scroll)
                .child(
                    column(v)
                        .pt(px(if v.narrow() { 32.0 } else { 56.0 }))
                        .pb(px(32.0))
                        .child(page(v, p, cx)),
                ),
        )
        .children(footer(v, p, cx));
    let split = div().flex().flex_1().min_h_0();
    let split = match (v.stepped(), v.narrow()) {
        (false, _) => split.flex_col().child(body),
        (true, true) => split.flex_col().child(bar(v, p)).child(body),
        (true, false) => split.flex_row().child(rail(v, p)).child(body),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(rgb(p.bg))
        .text_color(rgb(p.fg))
        .font_family(ui::MONO)
        .text_size(px(ui::BODY))
        .child(title_bar(p))
        .child(split)
}

fn title_bar(p: &Palette) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(20.0))
        .h(px(ui::TITLE_H))
        // Clears the traffic lights the transparent title bar draws.
        .pl(px(78.0))
        .border_b_1()
        .border_color(rgb(p.border))
        .child(ui::text("F[no]", Role::Heading, p).font_weight(FontWeight::BOLD))
        .child(ui::text("Setup", Role::Meta, p))
}

/// The question column, at the same place on every page of one width.
fn column(v: &View<'_>) -> Div {
    let inset = if v.narrow() { 24.0 } else { 48.0 };
    let d = div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(COLUMN_W + 2.0 * inset))
        .px(px(inset));
    if v.stepped() {
        d
    } else {
        d.mx_auto()
    }
}

/// How far the steps are: "Step 2 of 8", or that all are answered.
fn progress(rows: &[StepRow]) -> String {
    match rows.iter().position(|r| r.mark == Mark::Now) {
        Some(i) => format!("Step {} of {}", i + 1, rows.len()),
        None if rows.len() == 1 => "1 step answered".to_string(),
        None => format!("{} steps answered", rows.len()),
    }
}

/// The two rows after the questions: the GitHub App and the writes.
fn after(v: &View<'_>) -> Vec<(&'static str, Mark, Option<String>)> {
    let mut out = Vec::new();
    let made = match v.phase {
        Some(Phase::Apply { app }) => app,
        _ => None,
    };
    let app = match (v.phase, made) {
        (Some(Phase::GithubApp), _) => Some((Mark::Now, None)),
        (_, Some(true)) => Some((Mark::Done, Some("Created, key stored".to_string()))),
        (_, Some(false)) => Some((Mark::Done, Some("Not created".to_string()))),
        (None, None) if v.app_open => Some((Mark::Ahead, None)),
        _ => None,
    };
    out.extend(app.map(|(mark, answer)| ("GitHub App", mark, answer)));
    out.push(match (v.page, v.phase) {
        (Page::Done(done), _) => {
            let n = done.landed.iter().filter(|l| matches!(l, Landed::Done(_)));
            let n = n.count();
            let s = if n == 1 { "" } else { "s" };
            ("Apply", Mark::Done, Some(format!("{n} change{s} written")))
        }
        (_, Some(Phase::Apply { .. })) => ("Apply", Mark::Now, None),
        _ => ("Apply", Mark::Ahead, None),
    });
    out
}

fn rail(v: &View<'_>, p: &Palette) -> Stateful<Div> {
    let label = |t: String| ui::text(t, Role::Label, p).px_3().pb(px(8.0));
    let mut out = div()
        .id("setup-steps")
        .w(px(RAIL_W))
        .flex_none()
        .h_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .pt(px(16.0))
        .pb(px(16.0))
        .bg(rgb(p.panel))
        .border_r_1()
        .border_color(rgb(p.border))
        .child(label(progress(v.rows)));
    for row in v.rows {
        out = out.child(step(row.title, row.mark, row.answer.as_deref(), p));
    }
    out = out.child(label("After the questions".into()).pt(px(20.0)));
    for (title, mark, answer) in after(v) {
        out = out.child(step(title, mark, answer.as_deref(), p));
    }
    out
}

fn step(title: &'static str, mark: Mark, answer: Option<&str>, p: &Palette) -> Div {
    let dot = div().size(px(8.0)).rounded_full().border_1();
    let glyph = match mark {
        Mark::Done => div().text_color(rgb(p.ok)).child("✓"),
        Mark::Now => div().child(dot.border_color(rgb(p.fg)).bg(rgb(p.fg))),
        Mark::Ahead => div().child(dot.border_color(rgb(p.muted))),
    };
    let role = match mark {
        Mark::Ahead => Role::Meta,
        _ => Role::Name,
    };
    div()
        .flex()
        .flex_row()
        .flex_none()
        .min_h(px(28.0))
        .px_3()
        .py(px(6.0))
        .gap(px(10.0))
        .when(mark == Mark::Now, |d| d.bg(rgb(p.row_fill)))
        .child(
            glyph
                .flex_none()
                .w(px(14.0))
                .h(px(16.0))
                .flex()
                .items_center()
                .justify_center(),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(ui::text(title, role, p).line_height(px(16.0)))
                .children(answer.map(|a| ui::text(a.to_string(), Role::Fact, p))),
        )
}

/// The rail of a narrow window: one segment for each step.
fn bar(v: &View<'_>, p: &Palette) -> Div {
    let mut segments = div().flex().flex_row().gap(px(4.0));
    for row in v.rows {
        let color = match row.mark {
            Mark::Ahead => p.row_fill,
            _ => p.fg,
        };
        segments = segments.child(div().flex_1().h(px(3.0)).rounded(px(2.0)).bg(rgb(color)));
    }
    let now = v.rows.iter().find(|r| r.mark == Mark::Now).map(|r| r.title);
    let now = now.or_else(|| {
        let after = after(v);
        after.iter().find(|r| r.1 == Mark::Now).map(|r| r.0)
    });
    let line = match now {
        Some(title) => format!("{}: {title}", progress(v.rows)),
        None => progress(v.rows),
    };
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(10.0))
        .px(px(24.0))
        .pt(px(14.0))
        .child(segments)
        .child(ui::text(line, Role::Fact, p))
}

fn prose(t: impl Into<gpui::SharedString>, color: u32) -> Div {
    div()
        .font_family(ui::PROSE)
        .text_size(px(PROSE))
        .line_height(px(19.0))
        .text_color(rgb(color))
        .child(t.into())
}

fn heading(t: impl Into<gpui::SharedString>, p: &Palette) -> Div {
    prose(t, p.fg).font_weight(FontWeight::SEMIBOLD)
}

fn page(v: &View<'_>, p: &Palette, cx: &mut Context<Root>) -> Div {
    match v.page {
        Page::Working(what) => working(v, what, p),
        Page::Ask(q) => question(v, q, p, cx),
        Page::Done(done) => finished(v.notes, done, p, cx),
        Page::NoFno => div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(heading("Install fno first", p))
            .child(prose(
                "This app is a window on the fno command, and this Mac does not have it. Run this line in Terminal, then come back here.",
                p.muted,
            ))
            .child(command(INSTALL, p, cx)),
        Page::Stopped(why) => div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(heading("Setup cannot start", p))
            .child(prose(why.clone(), p.muted)),
    }
}

/// Work under way, over the changes that are already in.
fn working(v: &View<'_>, what: &str, p: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .children(notes(v.notes, p))
        .child(heading(what.to_string(), p))
        .when(!v.landed.is_empty(), |d| d.child(landed(v.landed, p)))
}

/// What the flow said since the last question, or `None` when it was quiet.
fn notes(notes: &[String], p: &Palette) -> Option<Div> {
    (!notes.is_empty()).then(|| {
        let lines = notes.iter();
        div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .children(lines.map(|n| ui::text(n.clone(), Role::Fact, p)))
    })
}

fn question(v: &View<'_>, q: &Question, p: &Palette, cx: &mut Context<Root>) -> Div {
    // The first sentence asks. Anything after it explains.
    let (ask, why) = match q.prompt.split_once("? ") {
        Some((ask, why)) => (format!("{ask}?"), Some(why.to_string())),
        None => (q.prompt.clone(), None),
    };
    let typed = matches!(q.kind, Kind::Line | Kind::Secret);
    let out = div().flex().flex_col().gap(px(8.0));
    let out = if typed {
        // The notes say how to get the value, so they follow its name.
        out.child(heading(ask, p))
            .children(v.notes.iter().map(|n| prose(n.clone(), p.muted)))
    } else {
        out.children(notes(v.notes, p)).child(heading(ask, p))
    };
    out.children(why.map(|w| prose(w, p.muted)))
        .child(if typed {
            field(&v.field, p)
        } else {
            choices(v, q, p, cx)
        })
}

fn card(p: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.panel))
}

fn choices(v: &View<'_>, q: &Question, p: &Palette, cx: &mut Context<Root>) -> Div {
    let mut out = card(p).mt(px(10.0)).p(px(4.0));
    for (i, text) in q.choices.iter().enumerate() {
        let here = v.cursor == Some(i);
        let on = match q.kind {
            Kind::Tick => q.ticks.get(i).copied().unwrap_or(false),
            _ => here,
        };
        let (head, more) = split_choice(text);
        let row = div()
            .id(("setup-choice", i))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(12.0))
            .px_3()
            .py(px(9.0))
            .rounded(px(4.0));
        let row = ui::clickable(row, p)
            .when(here, |d| d.bg(rgb(p.row_fill)))
            .on_click(cx.listener(move |root, _, window, cx| {
                root.setup_act(SetupAct::Choose(i), window, cx)
            }))
            .child(mark(q.kind, on, p))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(prose(head.to_string(), p.fg))
                    .children(more.map(|m| prose(m.to_string(), p.muted))),
            )
            .when(i < 9, |d| d.child(ui::kbd((i + 1).to_string(), p)));
        out = out.child(row);
    }
    out
}

/// The round or square mark at the start of a choice.
fn mark(kind: Kind, on: bool, p: &Palette) -> Div {
    let ring = div()
        .flex_none()
        .mt(px(2.0))
        .size(px(15.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(rgb(if on { p.fg } else { p.muted }));
    if kind == Kind::Tick {
        ring.rounded(px(3.0))
            .text_size(px(ui::SMALL))
            .when(on, |d| d.child("✓"))
    } else {
        ring.rounded_full().when(on, |d| {
            d.child(div().size(px(7.0)).rounded_full().bg(rgb(p.fg)))
        })
    }
}

/// The text field: its end stays in view, with the caret after it.
fn field(shown: &str, p: &Palette) -> Div {
    div()
        .mt(px(10.0))
        .h(px(32.0))
        .px_3()
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .rounded(px(4.0))
        .border_1()
        .border_color(rgb(p.fg))
        .bg(rgb(p.raised))
        // Past the box's width the row anchors to its end.
        .when(shown.chars().count() > 80, |d| d.justify_end())
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .child(shown.to_string()),
        )
        .child(div().flex_none().w(px(1.0)).h(px(15.0)).bg(rgb(p.fg)))
}

/// One command in a box, with Copy.
fn command(line: &str, p: &Palette, cx: &mut Context<Root>) -> Div {
    let copied = line.to_string();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .px_3()
        .py(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.raised))
        .child(ui::text(line.to_string(), Role::Name, p).flex_1().min_w_0())
        .child(
            ui::button("setup-copy", "Copy", ui::Button::Quiet, p).on_click(cx.listener(
                move |root, _, window, cx| {
                    root.setup_act(SetupAct::Copy(copied.clone()), window, cx)
                },
            )),
        )
}

/// The changes that are in.
fn landed(rows: &[Landed], p: &Palette) -> Div {
    let done = rows.iter().filter_map(|row| match row {
        Landed::Done(line) => Some(line),
        Landed::NeedsYou { .. } => None,
    });
    card(p)
        .px_3()
        .py(px(8.0))
        .gap(px(8.0))
        .children(done.map(|line| {
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(div().flex_none().text_color(rgb(p.ok)).child("✓"))
                .child(ui::text(line.clone(), Role::Body, p).flex_1().min_w_0())
        }))
}

/// The changes the person has to finish, each with its fix.
fn needs_you(rows: &[Landed], p: &Palette) -> Option<Div> {
    let mut out = card(p).px_3().py(px(8.0)).gap(px(10.0));
    let mut any = false;
    for row in rows {
        let Landed::NeedsYou { message, fix } = row else {
            continue;
        };
        any = true;
        out = out.child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(div().flex_none().text_color(rgb(p.warn)).child("!"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(ui::text(message.clone(), Role::Body, p))
                        // Some messages already carry the fix.
                        .when(!message.contains(fix.as_str()), |d| {
                            d.child(ui::text(fix.clone(), Role::Meta, p))
                        }),
                ),
        );
    }
    any.then_some(out)
}

/// A path as a person writes it.
fn short(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    match home.as_ref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn finished(heard: &[String], done: &Summary, p: &Palette, cx: &mut Context<Root>) -> Div {
    let part = |label: &'static str, body: Div| {
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(ui::text(label, Role::Label, p))
            .child(body)
    };
    let (title, later) = match done.way {
        Way::Walked => ("Setup finished.", None),
        Way::Recommended => (
            "Setup done with the recommended settings.",
            Some("To change them, run fno do wizard in a terminal."),
        ),
        Way::Skipped => (
            "You skipped setup.",
            Some("To go through it later, run fno do wizard in a terminal."),
        ),
    };
    // Only a line that is a command is worth a Copy button.
    let next = if done.next.starts_with('/') {
        command(&done.next, p, cx)
    } else {
        prose(done.next.clone(), p.fg)
    };
    let wrote = done.landed.iter().any(|l| matches!(l, Landed::Done(_)));
    let mut files = vec![("Report file", short(&done.report_file))];
    let answers = done.answers_file.as_deref();
    files.extend(answers.map(|path| ("Answers file", short(path))));
    div()
        .flex()
        .flex_col()
        .gap(px(26.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(heading(title, p))
                .children(later.map(|l| prose(l, p.muted)))
                .children(heard.iter().map(|n| prose(n.clone(), p.muted))),
        )
        .children(needs_you(&done.landed, p).map(|d| part("Needs you", d)))
        .child(part("Next step", next))
        .when(wrote, |d| {
            d.child(part("What setup wrote", landed(&done.landed, p)))
        })
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .children(files.into_iter().map(|(label, path)| {
                    div()
                        .flex()
                        .flex_row()
                        .child(ui::text(label, Role::Fact, p).flex_none().w(px(94.0)))
                        .child(ui::text(path, Role::Fact, p).flex_1().min_w_0())
                })),
        )
        .child(first_run::key_rows(p))
}

/// One footer button and the key that does the same.
fn act_button(
    label: &'static str,
    key: &'static str,
    kind: ui::Button,
    act: SetupAct,
    p: &Palette,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let ink = match kind {
        ui::Button::Primary => p.bg,
        ui::Button::Quiet => p.muted,
    };
    ui::button(label, label, kind, p)
        .gap(px(7.0))
        .when(!key.is_empty(), |d| {
            d.child(
                div()
                    .text_size(px(ui::SMALL))
                    .text_color(rgb(ink))
                    .child(key),
            )
        })
        .on_click(cx.listener(move |root, _, window, cx| root.setup_act(act.clone(), window, cx)))
}

/// The buttons under the page. `None` while a change is being written: no
/// button could act.
fn footer(v: &View<'_>, p: &Palette, cx: &mut Context<Root>) -> Option<Div> {
    use ui::Button::{Primary, Quiet};
    let mut left = Vec::new();
    let mut right = Vec::new();
    match v.page {
        Page::Working(_) if v.phase.is_some() => return None,
        Page::Working(_) => left.push(act_button("Cancel", "esc", Quiet, SetupAct::Close, p, cx)),
        Page::Ask(q) => {
            let skip = if v.phase.is_some() {
                act_button("Skip this", "esc", Quiet, SetupAct::Close, p, cx)
            } else {
                act_button("Skip setup", "", Quiet, SetupAct::SkipAll, p, cx)
            };
            left.push(skip);
            if v.back {
                right.push(act_button("Back", "⌘[", Quiet, SetupAct::Back, p, cx));
            }
            let go = act_button("Continue", "⏎", Primary, SetupAct::Continue, p, cx);
            // Nothing is picked yet, so Continue has nothing to send.
            let idle = q.kind == Kind::Pick && v.cursor.is_none();
            right.push(go.when(idle, |d| d.opacity(0.4)));
        }
        Page::NoFno | Page::Stopped(_) => {
            left.push(act_button("Not now", "esc", Quiet, SetupAct::Close, p, cx));
            right.push(act_button(
                "Check again",
                "⏎",
                Primary,
                SetupAct::Check,
                p,
                cx,
            ));
        }
        Page::Done(_) => {
            left.push(act_button(
                "Open report",
                "",
                Quiet,
                SetupAct::Report,
                p,
                cx,
            ));
            right.push(act_button(
                "New session",
                "⌘N",
                Primary,
                SetupAct::NewSession,
                p,
                cx,
            ));
        }
    }
    let row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .h(px(46.0))
        .children(left)
        .child(div().flex_1())
        .children(right);
    Some(
        div()
            .flex_none()
            .border_t_1()
            .border_color(rgb(p.border))
            .child(column(v).child(row)),
    )
}
