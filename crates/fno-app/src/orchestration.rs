//! Orchestration mode: the command center board. Seats lists every
//! machine's seats and their nodes; Next lists the ready, unclaimed backlog
//! rows; Planning lists the live plans a node binds; Questions lists what
//! waits on the user, each option one click; the
//! composer routes a message to the owning lead. All read the shared HQ
//! board, so they match `/hq/model.json`. A failed read shows its error
//! above the last good rows.

use gpui::{div, prelude::*, px, rgb, Context, Div, ElementId, MouseButton, Pixels, Stateful};

use super::chat::composer::Draft;
use super::keys::Key;
use super::pane_seam;
use super::ui::{self, Role};
use super::window::{Action, AnswerState, MailState, Root};
use fno::app_api::client::org_seats::Machine;
use fno::app_api::lattice::{lattice_glyph, LatticeState};
use fno::app_api::web_hq::Board;

/// The widest node id cell in advances: an 11-character id shows whole.
/// Cells size to the widest id on the board, down to `NODE_MIN_W`.
const NODE_W: usize = 11;
const NODE_MIN_W: usize = 6;
/// The questions column's width.
pub(crate) const QUESTIONS_W: f32 = 280.0;
/// The next queue's column width.
pub(crate) const NEXT_W: f32 = 340.0;
/// The planning column's width.
const PLANS_W: f32 = 320.0;
/// The floors Next, Planning and Questions shrink to in a short window.
/// Planning's keeps its id, a `blocked` state word, its wave cell and open
/// arrow whole.
const NEXT_MIN: f32 = 180.0;
const PLANS_MIN: f32 = 270.0;
const QUESTIONS_MIN: f32 = 180.0;
/// The gap between board columns, and a seam's width.
const GAP: f32 = 16.0;
const SEAM: f32 = 6.0;
/// What the board row spends outside its columns: five gaps, two seams.
const CHROME: f32 = GAP * 5.0 + SEAM * 2.0;

/// A failed read in the error color. Before the first read the body says
/// "reading…" instead, so this shows nothing.
fn error_line(text: &str, root: &Root) -> Option<Div> {
    root.board.read_yet().then(|| {
        ui::text(text.to_string(), Role::Meta, &root.palette)
            .text_color(rgb(root.palette.error))
            .py_1()
    })
}

/// A seat status word's glyph: the lattice shapes the sidebar uses, and the
/// question diamond for a parked seat, which waits on someone.
fn status_glyph(word: &str) -> char {
    let state = match word {
        "parked" => return '◇',
        "blocked" => LatticeState::Blocked,
        "writing" | "working" => LatticeState::Working,
        "unknown" => LatticeState::Unmeasured,
        _ => LatticeState::Idle,
    };
    lattice_glyph(state).0
}

/// One fixed column `chars` advances wide, or the rest of the row when 0.
fn col(text: String, chars: usize, r: Role, root: &Root, adv: Pixels) -> Div {
    if chars == 0 {
        ui::clamp(text, r, &root.palette)
    } else {
        ui::cell(text, chars, false, r, &root.palette, adv)
    }
}

/// A machine's shown name.
fn host_name(m: &Machine) -> String {
    m.display_name.clone().unwrap_or_else(|| m.host.clone())
}

/// The seat table's column widths, in mono cells.
struct Widths {
    /// More than one host has seats, so the Machine column shows.
    hosts: bool,
    host_w: usize,
    seat_w: usize,
    node_w: usize,
    title_w: usize,
    /// Node and Title show. A row too short for four title cells drops
    /// both whole, so no heading cuts mid-glyph.
    work: bool,
    /// The narrowest the table column may get: its side padding, the glyph,
    /// Machine, Seat and Status. Next, Planning and Questions outrank the
    /// table, so in a short row its own clip cuts Node and Title first.
    min_w: Pixels,
}

fn widths(root: &Root, machines: &[Machine], node_w: usize) -> Widths {
    let adv = root.adv;
    // Count only hosts with a seat row: a seatless host shows no row. One
    // host in view: a machine column would repeat one name.
    let mut names: Vec<String> = machines
        .iter()
        .filter(|m| m.leads.iter().any(|l| !l.seats.is_empty()))
        .map(host_name)
        .collect();
    names.sort();
    names.dedup();
    let hosts = names.len() > 1;
    // Machine and Seat take their widest value, capped, so the title keeps
    // the rest of the row.
    let host_w = names
        .iter()
        .map(|n| n.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(7, 14);
    let seat_w = machines
        .iter()
        .flat_map(|m| m.leads.iter().flat_map(|l| &l.seats))
        .map(|s| s.name.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(4, 18);
    Widths {
        hosts,
        host_w,
        seat_w,
        node_w,
        title_w: 0,
        work: true,
        min_w: px(24.0)
            + adv * (2 + seat_w + 9 + if hosts { host_w } else { 0 }) as f32
            + px(8.0) * if hosts { 3.0 } else { 2.0 },
    }
}

/// The seat row's width without its title: side padding, the glyph and
/// fixed cells, and one 8pt gap between each pair of cells.
fn seat_fixed(hosts: bool, host_w: usize, seat_w: usize, node_w: usize, adv: Pixels) -> Pixels {
    let cells = 2 + seat_w + 9 + node_w + if hosts { host_w } else { 0 };
    let gaps = if hosts { 5.0 } else { 4.0 };
    px(24.0) + adv * cells as f32 + px(8.0) * gaps
}

/// The node cell's width: the widest id the board shows, so a short id
/// leaves its advances to the titles.
fn node_w(root: &Root, machines: &[Machine]) -> usize {
    let seats = machines
        .iter()
        .flat_map(|m| m.leads.iter().flat_map(|l| &l.seats))
        .filter_map(|s| s.work.as_ref().map(|w| w.id.chars().count()));
    let rows = root
        .board
        .next()
        .iter()
        .chain(root.board.plans())
        .filter_map(|r| r["id"].as_str().map(|id| id.chars().count()));
    seats
        .chain(rows)
        .max()
        .unwrap_or(0)
        .clamp(NODE_MIN_W, NODE_W)
}

/// Next, Planning and Questions widths, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Side {
    next: f32,
    plans: f32,
    feed: f32,
}

/// The side columns' widths in `room` points, what the row holds beside the
/// seats table at its minimum. Each asks for its stored width. A short row
/// takes from Planning and Questions first, in proportion to how far each
/// sits above its floor, so a seam drag still moves its column. Next titles
/// carry the queue, so Next gives width only once both sit at their floors.
/// None goes under its floor; under all three floors the row overflows.
fn side_widths(room: f32, want: Side) -> Side {
    let w = Side {
        next: want.next.max(NEXT_MIN),
        plans: want.plans.max(PLANS_MIN),
        feed: want.feed.max(QUESTIONS_MIN),
    };
    let short = w.next + w.plans + w.feed - room;
    if short <= 0.0 {
        return w;
    }
    let slack = (w.plans - PLANS_MIN) + (w.feed - QUESTIONS_MIN);
    if short > slack {
        return Side {
            next: (w.next - (short - slack)).max(NEXT_MIN),
            plans: PLANS_MIN,
            feed: QUESTIONS_MIN,
        };
    }
    let keep = 1.0 - short / slack;
    Side {
        next: w.next,
        plans: PLANS_MIN + (w.plans - PLANS_MIN) * keep,
        feed: QUESTIONS_MIN + (w.feed - QUESTIONS_MIN) * keep,
    }
}

/// The board's column widths for this frame. Seats take the flex rest, so
/// the seat title gets what the side columns leave.
fn layout(root: &Root, machines: &[Machine]) -> (Widths, Side) {
    let mut seats = widths(root, machines, node_w(root, machines));
    let avail = root.width - px(root.left_w) - px(SEAM);
    let side = side_widths(
        (avail - seats.min_w) / px(1.0) - CHROME,
        Side {
            next: root.board_next_w,
            plans: PLANS_W,
            feed: root.board_feed_w,
        },
    );
    let seats_w = avail - px(CHROME + side.next + side.plans + side.feed);
    let fixed = seat_fixed(
        seats.hosts,
        seats.host_w,
        seats.seat_w,
        seats.node_w,
        root.adv,
    );
    let title_w = ((seats_w - fixed) / root.adv).floor();
    seats.work = title_w >= 4.0;
    seats.title_w = title_w.max(4.0) as usize;
    (seats, side)
}

/// The column names over the agent rows, for the columns `layout` kept.
fn column_heads(root: &Root, w: &Widths) -> Div {
    let adv = root.adv;
    let head = |t: &str, chars: usize| col(t.to_string(), chars, Role::Hint, root, adv);
    let mut heads = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .h(px(20.0))
        .px_3()
        .child(div().w(adv * 2.0).flex_none());
    if w.hosts {
        heads = heads.child(head("Machine", w.host_w));
    }
    heads = heads
        .child(head("Agent", w.seat_w))
        .child(head("Status", 9));
    if w.work {
        heads = heads.child(head("Node", w.node_w)).child(head("Title", 0));
    }
    heads
}

fn table(root: &Root, w: Widths) -> Div {
    let p = root.palette;
    let adv = root.adv;
    let machines = root
        .board
        .fleet()
        .map(|f| f.machines.as_slice())
        .unwrap_or_default();
    // The heading counts the agents at work, the same words the status
    // glyph paints as working.
    let working = machines
        .iter()
        .flat_map(|m| m.leads.iter().flat_map(|l| &l.seats))
        .filter(|s| matches!(s.status, "writing" | "working"))
        .count();
    let mut out =
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(ui::section("Agents", &p).px_3().child(ui::text(
                format!("{working} working"),
                Role::Meta,
                &p,
            )));
    if let Some(e) = root.board.fleet_error() {
        out = out.children(error_line(e, root));
    }
    let Widths {
        hosts,
        host_w,
        seat_w,
        node_w,
        title_w,
        work: show_work,
        ..
    } = w;
    out = out.child(column_heads(root, &w));
    if !root.board.read_yet() {
        return out.child(ui::quiet("reading…", &p).px_3());
    }
    for (n, m) in machines.iter().enumerate() {
        let host = host_name(m);
        for (k, seat) in m.leads.iter().flat_map(|l| &l.seats).enumerate() {
            let work = seat.work.as_ref();
            let id = ElementId::Name(format!("seat-{n}-{k}").into());
            let mut row = ui::row(id, false, &p).child(
                div()
                    .w(adv * 2.0)
                    .flex_none()
                    .text_color(rgb(p.status(seat.status)))
                    .child(status_glyph(seat.status).to_string()),
            );
            if hosts {
                row = row.child(col(host.clone(), host_w, Role::Meta, root, adv));
            }
            row = row
                .child(col(seat.name.clone(), seat_w, Role::Name, root, adv))
                .child(col(seat.status.to_string(), 9, Role::Meta, root, adv));
            if !show_work {
                out = out.child(row);
                continue;
            }
            out = out.child(
                row.child(col(
                    work.map(|w| w.id.clone()).unwrap_or_default(),
                    node_w,
                    Role::Meta,
                    root,
                    adv,
                ))
                .child(col(
                    ui::cut(
                        &work.and_then(|w| w.title.clone()).unwrap_or_default(),
                        title_w,
                    ),
                    0,
                    Role::Body,
                    root,
                    adv,
                )),
            );
        }
    }
    let any_seat = machines
        .iter()
        .any(|m| m.leads.iter().any(|l| !l.seats.is_empty()));
    if !any_seat && root.board.fleet_error().is_none() {
        out = out.child(ui::quiet("no agents", &p).px_3());
    }
    out
}

/// The options of one question, or where the answer the user clicked stands.
/// Each option is a filled row; the recommended one alone carries the
/// accent, on its glyph and its tag, never an outline.
fn options(q: &fno::needs_overlay::QuestionItem, root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let mut out = div().flex().flex_col().gap_1().pt_2();
    let state = root.answers.get(&q.id);
    let sending_words = matches!(
        state,
        Some(AnswerState::SendingWords) | Some(AnswerState::DoneWords)
    );
    if let Some(AnswerState::Sending(n) | AnswerState::Done(n)) = state {
        let (text, color) = match state {
            Some(AnswerState::Done(_)) => (format!("answered: option {n}"), p.ok),
            _ => (format!("sending option {n}…"), p.muted),
        };
        return out.child(ui::text(text, Role::Meta, &p).text_color(rgb(color)).py_1());
    }
    if sending_words {
        let done = matches!(state, Some(AnswerState::DoneWords));
        let (text, color) = if done {
            ("answered".to_string(), p.ok)
        } else {
            ("sending your answer…".to_string(), p.muted)
        };
        return out.child(ui::text(text, Role::Meta, &p).text_color(rgb(color)).py_1());
    }
    if let Some(AnswerState::Refused(why)) = state {
        out = out.child(
            ui::text(format!("answer refused: {why}"), Role::Fact, &p).text_color(rgb(p.error)),
        );
    }
    let recommended = q.recommendation.as_ref().map(|r| r.option);
    for o in &q.options {
        let action = Action::Answer {
            id: q.id.clone(),
            option: o.n,
        };
        let pick = recommended == Some(o.n);
        let id = ElementId::Name(format!("answer-{}-{}", q.id, o.n).into());
        out = out.child(
            div()
                .id(id)
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(5.0))
                .rounded(px(4.0))
                .bg(rgb(p.raised))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(p.row_fill)))
                .active(move |s| s.bg(rgb(p.pressed)))
                // On click: a press dragged off the option answers nothing.
                .on_click(cx.listener(move |root, _, _, cx| root.act(action.clone(), cx)))
                .child(
                    div()
                        .flex_none()
                        .w(root.adv * 2.0)
                        .text_color(rgb(if pick { p.accent } else { p.faint }))
                        .child(if pick { "●" } else { "○" }),
                )
                .child(
                    // A narrow Questions column wraps the tag onto its own
                    // line before the option text gives up its words.
                    div()
                        .flex_1()
                        .min_w(root.adv * 12.0)
                        .font_family(ui::PROSE)
                        .text_size(px(13.0))
                        .child(o.text.clone()),
                )
                .when(pick, |d| d.child(ui::tag("recommended", p.accent, &p))),
        );
    }
    out
}

fn feed(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let mut out = div().flex().flex_col().child(ui::section("Questions", &p));
    if let Some(e) = root.board.questions_error() {
        out = out.children(error_line(e, root));
    }
    if !root.board.read_yet() {
        return out.child(ui::quiet("reading…", &p));
    }
    let questions = root.board.questions_newest_first();
    if questions.is_empty() && root.board.questions_error().is_none() {
        out = out.child(ui::quiet("nothing waits on you", &p));
    }
    for q in questions {
        let q = &q.item;
        let about = [q.node.clone(), q.node_title.clone(), q.host.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        out = out.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .mb_3()
                .p_3()
                .rounded(px(6.0))
                .bg(rgb(p.panel))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(div().flex_none().text_color(rgb(p.warn)).child("◇"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(ui::PROSE)
                                .text_size(px(13.0))
                                .text_color(rgb(p.fg))
                                .child(q.title.clone()),
                        ),
                )
                .child(ui::text(about, Role::Fact, &p))
                .child(options(q, root, cx)),
        );
    }
    out
}

/// True when a read landed, none of the three reads is failing, and seats,
/// questions and the next queue are all empty: the board area then shows the
/// designed empty state and the per-section quiet lines stand down. A fleet
/// failure counts, or an org read outage would paint "the fleet is quiet"
/// over an error the seats column never gets to show.
fn quiet_board(board: &Board) -> bool {
    board.read_yet()
        && board.fleet_error().is_none()
        && board.questions_error().is_none()
        && board.questions_newest_first().is_empty()
        && board.next_error().is_none()
        && board.next().is_empty()
        && board.plans_error().is_none()
        && board.plans().is_empty()
        && !any_seat(board)
}

/// True when any machine's fold lists a seat.
fn any_seat(board: &Board) -> bool {
    board.fleet().is_some_and(|f| {
        f.machines
            .iter()
            .any(|m| m.leads.iter().any(|l| !l.seats.is_empty()))
    })
}

/// The designed empty state: one quiet block, the idle lattice glyph, one
/// hint line. The composer stays visible under it.
fn empty_state(root: &Root) -> Div {
    let p = root.palette;
    div()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .child(
            div()
                .text_color(rgb(p.faint))
                .child(lattice_glyph(LatticeState::Idle).0.to_string()),
        )
        .child(ui::text("the fleet is quiet", Role::Body, &p))
        .child(ui::text(
            "seats, next work and questions appear here",
            Role::Meta,
            &p,
        ))
}

/// The Next column: ready, unclaimed rows in keeper order, one line each in
/// the app's one-line density. A failed read shows its error above the last good
/// rows, as the seats and questions do.
fn next_column(root: &Root, width: f32, node_w: usize) -> Div {
    let p = root.palette;
    let adv = root.adv;
    let mut out = div().flex().flex_col().child(ui::section("Next", &p));
    if let Some(e) = root.board.next_error() {
        out = out.children(error_line(e, root));
    }
    if !root.board.read_yet() {
        return out.child(ui::quiet("reading…", &p));
    }
    let rows = root.board.next();
    if rows.is_empty() && root.board.next_error().is_none() {
        out = out.child(ui::quiet("nothing queued", &p));
    }
    // The row's side padding and three gaps come off the column, then the
    // glyph, id and priority cells.
    let fixed = adv * (2 + node_w + 2) as f32 + px(24.0 + 8.0 * 3.0);
    let title_w = ((px(width) - fixed) / adv).floor().max(4.0) as usize;
    for row in rows.iter() {
        let id = row["id"].as_str().unwrap_or_default();
        let title = row["title"].as_str().unwrap_or_default();
        let priority = row["priority"].as_str().unwrap_or_default();
        let line = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .h(px(20.0))
            .px_3()
            .child(
                div()
                    .w(adv * 2.0)
                    .flex_none()
                    .text_color(rgb(p.faint))
                    .child(lattice_glyph(LatticeState::Unmeasured).0.to_string()),
            )
            .child(col(id.to_string(), node_w, Role::Meta, root, adv))
            .child(col(priority.to_string(), 2, Role::Hint, root, adv))
            .child(col(ui::cut_words(title, title_w), 0, Role::Body, root, adv));
        out = out.child(line);
    }
    out
}

/// A plan row's glyph: a set of its own, apart from Next's and the seats'.
fn plan_glyph(status: &str) -> char {
    match status {
        "in_progress" => '▶',
        "ready" => '□',
        "blocked" => '■',
        "in_review" => '◐',
        _ => '◌',
    }
}

/// The in-flight cell: running and who holds it, else the status word.
fn plan_state(status: &str, holder: Option<&str>) -> String {
    match (status, holder) {
        ("in_progress", Some(h)) => format!("running {h}"),
        ("in_progress", None) => "running".into(),
        (word, _) => word.replace('_', " "),
    }
}

/// The wave cell: how many waves the plan declares.
fn wave_cell(waves: Option<u64>) -> String {
    match waves {
        None | Some(0) => "no waves".into(),
        Some(1) => "1 wave".into(),
        Some(n) => format!("{n} waves"),
    }
}

/// The Planning column: live plans a node binds, in keeper order, two lines
/// each: glyph, node, the in-flight cell, the wave cell and the open arrow,
/// then the title. A failed read shows its error above the last good rows.
fn plans_column(root: &Root, width: f32, node_w: usize, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let adv = root.adv;
    let mut out = div().flex().flex_col().child(ui::section("Planning", &p));
    if let Some(e) = root.board.plans_error() {
        let line = if root.board.plans().is_empty() {
            format!("plans not read: {e}")
        } else {
            format!("plans not read: {e}; showing the last read")
        };
        out = out.children(error_line(&line, root));
    }
    if !root.board.read_yet() {
        return out.child(ui::quiet("reading…", &p));
    }
    let rows = root.board.plans();
    if rows.is_empty() && root.board.plans_error().is_none() {
        return out
            .child(ui::quiet("no active plans", &p))
            .child(ui::text("plans appear here when a node binds one", Role::Hint, &p).px_3());
    }
    // The title sits under the id: the side padding and the glyph's indent
    // come off the column.
    let title_w = ((px(width - 24.0 - 8.0) / adv).floor() as usize)
        .saturating_sub(2)
        .max(4);
    for row in rows.iter() {
        let id = row["id"].as_str().unwrap_or_default();
        let status = row["status"].as_str().unwrap_or_default();
        let title = row["title"].as_str().unwrap_or_default();
        let color = match status {
            "in_progress" => p.ok,
            "blocked" => p.error,
            "in_review" => p.warn,
            _ => p.faint,
        };
        let link = row["plan_uri"]
            .as_str()
            .or_else(|| row["plan_file"].as_str())
            .map(str::to_string);
        let mut head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .h(px(20.0))
            .child(
                div()
                    .w(adv * 2.0)
                    .flex_none()
                    .text_color(rgb(color))
                    .child(plan_glyph(status).to_string()),
            )
            .child(col(id.to_string(), node_w, Role::Meta, root, adv))
            .child(div().flex_1().min_w_0().child(col(
                plan_state(status, row["holder"].as_str()),
                0,
                Role::Meta,
                root,
                adv,
            )))
            .child(ui::text(wave_cell(row["waves"].as_u64()), Role::Hint, &p));
        if let Some(url) = link {
            head = head.child(
                div()
                    .id(ElementId::Name(format!("plan-open-{id}").into()))
                    .cursor_pointer()
                    .text_color(rgb(p.faint))
                    .child("↗")
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
            );
        }
        let line = div().flex().flex_col().px_3().pb_1().child(head).child(
            div().pl(adv * 2.0 + px(8.0)).child(ui::text(
                ui::cut_words(title, title_w),
                Role::Body,
                &p,
            )),
        );
        out = out.child(line);
    }
    out
}

/// The HQ composer: a hairline-split row under the columns, a `to:` chip
/// naming the owning lead, the draft line with a caret, and the send state.
/// Enter routes the draft through the poll thread's mail door.
fn composer(root: &Root) -> Div {
    let p = root.palette;
    let target = super::hq::owning_lead(root.board.fleet())
        .unwrap_or_else(|| "no lead on this machine".into());
    let mut out = div()
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .pb_2()
        .pt_1()
        .border_t_1()
        .border_color(rgb(p.border));
    match &root.mail {
        Some(MailState::Sending) => {
            out = out.child(ui::text("sending", Role::Meta, &p).text_color(rgb(p.muted)))
        }
        Some(MailState::Sent(v)) => {
            out = out.child(ui::text(v.clone(), Role::Meta, &p).text_color(rgb(p.ok)))
        }
        Some(MailState::Refused(v)) => {
            out = out.child(ui::text(v.clone(), Role::Fact, &p).text_color(rgb(p.error)))
        }
        None => {}
    }
    let draft = root.board_draft.text();
    let (body, role) = if draft.is_empty() {
        ("message the lead".to_string(), Role::Meta)
    } else {
        (draft.to_string(), Role::Body)
    };
    out.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(ui::tag(format!("to: {target}"), p.accent, &p))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(ui::text(body, role, &p))
                    .child(div().text_color(rgb(p.faint)).child("|")),
            ),
    )
}

/// A key in orchestration mode edits the mail draft. An IME draft takes the
/// keys.
pub(super) fn key(root: &mut Root, key: &Key, cx: &mut Context<Root>) {
    if root.board_draft.marked().is_some() {
        return;
    }
    let (shift, cmd) = (key.shift, key.cmd);
    match key.key {
        "enter" if !shift && !cmd && !key.ctrl => {
            // A whitespace draft stays put, as chat's submit does; a real
            // one goes out through the same action a click would take, so
            // the send records its usage event.
            if !root.board_draft.text().trim().is_empty() {
                let text = root.board_draft.take();
                root.act(Action::Mail(text), cx);
            }
        }
        "escape" if !root.board_draft.is_empty() => {
            root.board_draft = Draft::default();
            cx.stop_propagation();
            cx.notify();
        }
        "backspace" => root.board_draft.backspace(),
        "delete" => root.board_draft.delete(),
        "left" => root.board_draft.left(shift),
        "right" => root.board_draft.right(shift),
        "home" => root.board_draft.home(shift),
        "end" => root.board_draft.end(shift),
        _ => {
            // Only real text lands in the one-line draft: named keys kept
            // their control characters (shift-enter's `\r`, tab's `\t`),
            // which would ship to the mail door verbatim.
            if let Some(ch) = key
                .key_char
                .filter(|t| !cmd && !key.ctrl && !t.chars().any(char::is_control))
            {
                root.board_draft.replace_selection(ch);
                cx.stop_propagation();
            } else {
                return;
            }
        }
    }
    cx.notify();
}

/// Seats, Next, Planning and Questions side by side, each scrolling on its own, so a
/// long seat list never pushes the questions out of sight. The composer row
/// sits under the columns; when a read lands with everything empty, the
/// board area shows the designed empty state and the composer stays.
pub(super) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let quiet = quiet_board(&root.board);
    let column = |id: &'static str| -> Stateful<Div> {
        div()
            .id(id)
            .h_full()
            .overflow_x_hidden()
            .overflow_y_scroll()
            .pb_8()
    };
    let machines = root
        .board
        .fleet()
        .map(|f| f.machines.as_slice())
        .unwrap_or_default();
    let (w, side) = layout(root, machines);
    let (table_min, node_w) = (w.min_w, w.node_w);
    let columns = div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .w_full()
        .gap(px(GAP))
        .child(
            column("board-table")
                .flex_1()
                .min_w(table_min)
                .child(table(root, w)),
        )
        .child(
            pane_seam::seam(pane_seam::SeamKind::BoardNext, &p).on_mouse_down(
                MouseButton::Left,
                cx.listener(|root, ev, _, cx| {
                    root.seam_down(pane_seam::SeamKind::BoardNext, ev, cx)
                }),
            ),
        )
        .child(
            column("board-next")
                .w(px(side.next))
                .flex_none()
                .child(next_column(root, side.next, node_w)),
        )
        .child(
            column("board-plans")
                .w(px(side.plans))
                .flex_none()
                .child(plans_column(root, side.plans, node_w, cx)),
        )
        .child(
            pane_seam::seam(pane_seam::SeamKind::BoardFeed, &p).on_mouse_down(
                MouseButton::Left,
                cx.listener(|root, ev, _, cx| {
                    root.seam_down(pane_seam::SeamKind::BoardFeed, ev, cx)
                }),
            ),
        )
        .child(
            column("board-feed")
                .w(px(side.feed))
                .flex_none()
                .pr_4()
                .child(feed(root, cx)),
        );
    if quiet {
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(empty_state(root))
            .child(composer(root));
    }
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(columns)
        .child(composer(root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fno::app_api::web_hq::Board;
    use fno::backlog_model::Inputs;
    use serde_json::json;

    fn empty_board_after_read() -> Board {
        let mut b = Board::default();
        b.record(
            Ok(json!({ "machines": [] })),
            Ok(fno::needs_overlay::QuestionsFold::default()),
            None,
            &Inputs::default(),
            1,
            &[],
        );
        b
    }

    #[test]
    fn the_empty_state_needs_a_read_and_three_empty_folds() {
        assert!(!quiet_board(&Board::default()));
        assert!(quiet_board(&empty_board_after_read()));
    }

    #[test]
    fn next_rows_block_the_empty_state() {
        let rows = vec![json!({"id": "x-1", "status": "ready", "title": "t"})];
        let mut inputs = Inputs::default();
        inputs.rows = fno::node_row::rows_from_values(rows);
        let mut b = Board::default();
        b.record(
            Ok(json!({ "machines": [] })),
            Ok(fno::needs_overlay::QuestionsFold::default()),
            None,
            &inputs,
            1,
            &[],
        );
        assert!(!quiet_board(&b));
        // A plan in flight is not in Next, and still blocks the empty state.
        let rows = vec![json!({"id": "x-2", "status": "in_progress", "plan_path": "/v/p.md"})];
        inputs.rows = fno::node_row::rows_from_values(rows);
        b.record(
            Ok(json!({ "machines": [] })),
            Ok(fno::needs_overlay::QuestionsFold::default()),
            None,
            &inputs,
            2,
            &[],
        );
        assert!(b.next().is_empty() && !quiet_board(&b));
    }

    #[test]
    fn plan_rows_read_their_own_glyphs_state_and_wave_count() {
        let cases = [
            (
                "in_progress",
                Some("tty-1"),
                Some(3),
                ('▶', "running tty-1", "3 waves"),
            ),
            ("ready", None, Some(0), ('□', "ready", "no waves")),
            ("blocked", None, Some(1), ('■', "blocked", "1 wave")),
            ("in_review", None, None, ('◐', "in review", "no waves")),
        ];
        for (status, holder, waves, (glyph, state, wave)) in cases {
            assert_eq!(
                (
                    plan_glyph(status),
                    plan_state(status, holder),
                    wave_cell(waves)
                ),
                (glyph, state.to_string(), wave.to_string()),
                "{status}"
            );
        }
    }

    #[test]
    fn a_short_board_row_shrinks_planning_and_questions_before_next() {
        let want = Side {
            next: NEXT_W,
            plans: PLANS_W,
            feed: QUESTIONS_W,
        };
        assert_eq!(side_widths(2000.0, want), want, "a roomy row keeps them");
        // A 1360pt window: a 300pt sidebar, its seam, the seats minimum and
        // the row chrome leave about 800.
        let w = side_widths(800.0, want);
        assert!((w.next + w.plans + w.feed - 800.0).abs() < 0.01, "{w:?}");
        assert_eq!(w.next, NEXT_W, "{w:?}");
        assert!(w.plans > PLANS_MIN && w.feed > QUESTIONS_MIN, "{w:?}");
        // Past both floors Next gives the rest.
        let tight = side_widths(690.0, want);
        assert_eq!((tight.plans, tight.feed), (PLANS_MIN, QUESTIONS_MIN));
        assert!((tight.next - (690.0 - PLANS_MIN - QUESTIONS_MIN)).abs() < 0.01);
        // A wider Questions want still widens Questions: its seam drag moves.
        let wider = side_widths(
            800.0,
            Side {
                feed: 400.0,
                ..want
            },
        );
        assert!(wider.feed > w.feed, "{wider:?} vs {w:?}");
        let floors = Side {
            next: NEXT_MIN,
            plans: PLANS_MIN,
            feed: QUESTIONS_MIN,
        };
        assert_eq!(side_widths(100.0, want), floors, "never under a floor");
    }

    #[test]
    fn a_failed_fleet_read_blocks_the_empty_state() {
        let mut b = Board::default();
        b.record(
            Err("org unreachable".into()),
            Ok(fno::needs_overlay::QuestionsFold::default()),
            None,
            &Inputs::default(),
            1,
            &[],
        );
        assert!(!quiet_board(&b));
    }

    #[test]
    fn the_composer_routes_to_the_local_machines_first_lead() {
        use fno::app_api::client::org_seats::{Fleet, Lead, Machine};
        let mut m = Machine::default();
        m.local = true;
        m.leads = vec![
            Lead {
                name: "philip".into(),
                seats: vec![],
            },
            Lead {
                name: "gus".into(),
                seats: vec![],
            },
        ];
        let fleet = Fleet {
            machines: vec![m],
            ..Default::default()
        };
        assert_eq!(
            super::super::hq::owning_lead(Some(&fleet)).as_deref(),
            Some("philip")
        );
        assert_eq!(super::super::hq::owning_lead(None), None);
    }
}
