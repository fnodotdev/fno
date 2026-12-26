//! HQ's pages: which one shows, how many panes it has, and in what order its
//! parts stack. Fleet is the map with the open agent beside it. Work is the
//! list of questions and nodes with the open item beside it.

mod agent_detail;
mod days;
mod demo;
mod figures;
mod machines;
mod map;
mod scene;
mod splits;
mod views;
mod work;
mod work_detail;

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use chrono::{Days, NaiveDate};
use gpui::{div, prelude::*, px, rgb, Context, Div, ElementId, FontWeight, ScrollHandle, Stateful};

use super::hq::CountGate;
use super::palette::Palette;
use super::ui::{self, Role};
use super::window::{Action, MainView, Root};
use fno::app_api::client::org_seats::{Machine, Seat};
use fno::app_api::lattice::{lattice_glyph, LatticeState};
use fno::app_api::web_hq::{Board, OpenQuestion};
use scene::Scene;

pub(crate) use demo::{opens, pose, DemoFleet};
pub use work::{Item, Section};

/// The room at which a page shows two panes.
const TWO_PANES: f32 = 720.0;
/// The agent detail's width beside the map.
const DETAIL_W: f32 = 360.0;
/// The Work list's width beside its detail.
const LIST_W: f32 = 380.0;
/// The map never gets shorter than this; the page scrolls instead.
const MAP_MIN_H: f32 = 320.0;
/// A fact list's label column.
const LABEL_W: f32 = 88.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Fleet,
    Work,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MapView {
    #[default]
    Projects,
    Machines,
    Subway,
}

/// What the grid of days counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Metric {
    #[default]
    Prs,
    Tokens,
}

/// The time the figures and the splits cover. The grid shows every day.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Period {
    #[default]
    All,
    Month,
    Week,
}

impl Period {
    /// Its first day. Today is the last one.
    fn start(self, today: NaiveDate) -> Option<NaiveDate> {
        let back = match self {
            Period::All => return None,
            Period::Month => 29,
            Period::Week => 6,
        };
        today.checked_sub_days(Days::new(back))
    }

    fn words(self) -> &'static str {
        match self {
            Period::All => "",
            Period::Month => "last 30 days",
            Period::Week => "last 7 days",
        }
    }

    /// The time a count covers: the period, or since its first day when the
    /// count is younger than that.
    fn covers(self, first: Option<NaiveDate>, today: NaiveDate) -> String {
        match self.start(today) {
            Some(start) if first.is_none_or(|first| first <= start) => self.words().into(),
            _ => figures::since(first, today),
        }
    }
}

/// What a click on an HQ page does.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Page(Page),
    View(MapView),
    Metric(Metric),
    Period(Period),
    /// Open one agent's detail, by its map key.
    OpenAgent(String),
    CloseAgent,
    /// Open one question or node on the Work page.
    OpenItem(Item),
    /// Back to the Work list, where only one pane shows.
    CloseItem,
    ShowAll(Section),
    /// Pick one choice of the open question. Nothing is sent.
    Pick(u32),
    /// The question's own field takes the keys, until a click elsewhere.
    TypeAnswer,
    /// The message row takes the keys back.
    TypeMessage,
    SendAnswer,
}

/// What HQ remembers between paints.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) page: Page,
    view: MapView,
    metric: Metric,
    period: Period,
    /// The open agent's map key.
    agent: Option<String>,
    item: Option<Item>,
    /// Where the open item sat in the list, for the row that takes its place.
    item_at: usize,
    /// The sections that show every row.
    all: HashSet<Section>,
    hovered: Option<String>,
    /// The scene as last painted: a click reads the agent under it.
    placed: Rc<RefCell<Scene>>,
    /// The day under the pointer, and the grid as last painted.
    day: Option<NaiveDate>,
    days: Rc<RefCell<days::Placed>>,
    /// The Fleet page's own scroll.
    scroll: ScrollHandle,
    /// Holds the token count while HQ is off screen.
    gate: Arc<CountGate>,
    /// The token count may read the user's transcripts.
    may_count: bool,
}

impl State {
    /// A new gate for a new poll, set for the view on screen. The poll before
    /// it closed its own for good, as a switch to a remote host does.
    pub(crate) fn gate(&mut self, view: MainView) -> Arc<CountGate> {
        self.gate = Arc::default();
        if self.may_count {
            self.gate.allow();
        }
        self.gate.set_on_screen(view == MainView::Orchestration);
        self.gate.clone()
    }

    /// Let the token count read the user's transcripts. A shot never calls
    /// this: its world must not read the user's files.
    pub(crate) fn allow_count(&mut self) {
        self.may_count = true;
        self.gate.allow();
    }

    /// A view is about to show. HQ always opens on the map.
    pub(crate) fn shown(&mut self, view: MainView) {
        self.gate.set_on_screen(view == MainView::Orchestration);
        if view == MainView::Orchestration {
            self.page = Page::Fleet;
            self.agent = None;
        }
    }
}

pub(crate) fn act(root: &mut Root, act: Act, cx: &mut Context<Root>) {
    if root.main != MainView::Orchestration {
        root.show(MainView::Orchestration, cx);
    }
    match act {
        Act::Page(page) => root.hq.page = page,
        Act::View(view) => root.hq.view = view,
        Act::Metric(metric) => root.hq.metric = metric,
        Act::Period(period) => root.hq.period = period,
        Act::OpenAgent(key) => {
            root.hq.page = Page::Fleet;
            root.hq.agent = Some(key);
        }
        Act::CloseAgent => root.hq.agent = None,
        Act::OpenItem(item) => work::open(root, item),
        Act::CloseItem => root.hq.item = None,
        Act::ShowAll(section) => {
            root.hq.all.insert(section);
        }
        Act::Pick(option) => {
            if let Some(sheet) = work::sheet(root) {
                sheet.pick = Some(option);
            }
        }
        Act::TypeAnswer => {
            if let Some(sheet) = work::sheet(root) {
                sheet.typing = true;
            }
        }
        Act::TypeMessage => {
            if let Some(sheet) = root.answer.as_mut() {
                sheet.typing = false;
            }
        }
        Act::SendAnswer => {
            if work::sheet(root).is_some() {
                super::answer::submit(root, cx);
            }
        }
    }
}

/// True while the Work page has question `id` open on screen.
pub(crate) fn shows_question(root: &Root, id: &str) -> bool {
    root.main == MainView::Orchestration
        && root.hq.page == Page::Work
        && work::shows_question(root, id)
}

/// The keys a page takes while the message row is empty. True when taken.
pub(crate) fn key(root: &mut Root, key: &str) -> bool {
    match (root.hq.page, key) {
        (Page::Fleet, "escape") => root.hq.agent.take().is_some(),
        (Page::Work, "escape") if !two_panes(root) => root.hq.item.take().is_some(),
        (Page::Work, "up") => work::step(root, -1),
        (Page::Work, "down") => work::step(root, 1),
        _ => false,
    }
}

/// The width the page has, beside the sidebar.
fn room(root: &Root) -> f32 {
    f32::from(root.width) - root.left_w
}

fn two_panes(root: &Root) -> bool {
    room(root) >= TWO_PANES
}

/// The Fleet page's panes: the map's width and the detail's. In one pane an
/// open detail takes the map's place.
fn fleet_panes(room: f32, open: bool) -> (Option<f32>, Option<f32>) {
    match (open, room >= TWO_PANES) {
        (false, _) => (Some(room), None),
        (true, true) => (Some(room - DETAIL_W), Some(DETAIL_W)),
        (true, false) => (None, Some(room)),
    }
}

/// The page bar, then the page.
pub(crate) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    let body = match root.hq.page {
        Page::Fleet => fleet(root, cx),
        Page::Work => work::render(root, cx),
    };
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(page_bar(root, cx))
        .child(body)
}

fn page_bar(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let tab = |page: Page, label: String, cx: &mut Context<Root>| {
        let on = root.hq.page == page;
        div()
            .id(ElementId::Name(format!("hq-page-{page:?}").into()))
            .h_full()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(rgb(if on { p.fg } else { p.bg }))
            .text_color(rgb(if on { p.fg } else { p.muted }))
            .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
            .cursor_pointer()
            .hover(move |s| s.text_color(rgb(p.fg)))
            .on_click(cx.listener(move |root, _, _, cx| root.act(Action::Hq(Act::Page(page)), cx)))
            .child(label)
    };
    let open = root.board.questions().len();
    let work = match open {
        0 => "Work".to_string(),
        n => format!("Work {n}"),
    };
    div()
        .flex_none()
        .h(px(40.0))
        .px_3()
        .flex()
        .flex_row()
        .gap(px(20.0))
        .border_b_1()
        .border_color(rgb(p.border))
        .child(tab(Page::Fleet, "Fleet".into(), cx))
        .child(tab(Page::Work, work, cx))
        .children(periods(root, cx))
}

/// The time the figures cover, at the page bar's right edge while the map
/// and its figures show.
fn periods(root: &Root, cx: &mut Context<Root>) -> Option<Div> {
    let (map, _) = fleet_panes(room(root), root.hq.agent.is_some());
    if root.hq.page != Page::Fleet || map.is_none() {
        return None;
    }
    let short = !two_panes(root);
    let choices = [
        (Period::Week, "7 days", "7d"),
        (Period::Month, "30 days", "30d"),
        (Period::All, "All time", "All"),
    ];
    let row = div()
        .flex_1()
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(2.0));
    Some(row.children(choices.map(|(period, long, brief)| {
        let label = if short { brief } else { long };
        let on = root.hq.period == period;
        choice(label, on, Act::Period(period), &root.palette, cx)
    })))
}

/// One of a row of choices.
fn choice(
    label: &'static str,
    on: bool,
    act: Act,
    p: &Palette,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let p = *p;
    div()
        .id(label)
        .flex_none()
        .px_2()
        .py(px(3.0))
        .rounded(px(4.0))
        .whitespace_nowrap()
        .text_color(rgb(if on { p.fg } else { p.muted }))
        .when(on, |d| d.bg(rgb(p.raised)))
        .cursor_pointer()
        .hover(move |s| s.text_color(rgb(p.fg)))
        .on_click(cx.listener(move |root, _, _, cx| root.act(Action::Hq(act.clone()), cx)))
        .child(label)
}

/// The Fleet page is one column that scrolls down: the badge, rings, the view
/// switch, the map. A taller part pushes the map down, never sideways. In a
/// narrow window the splits go under the map, so the map is on the first
/// screen.
fn fleet(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let (main, detail) = fleet_panes(room(root), root.hq.agent.is_some());
    let mut out = div().flex().flex_row().flex_1().min_h_0().w_full();
    if let Some(width) = main {
        let fleet = map::read(root);
        out = out.child(
            column("hq-fleet")
                .track_scroll(&root.hq.scroll)
                .flex_1()
                .flex()
                .flex_col()
                .children(figures::band(root, width, cx))
                .children(read_error(root.board.fleet_error(), root).map(|e| e.px(px(20.0))))
                .child(machines::strip(root))
                .child(map::switch(root, width, cx))
                .child(map::body(root, &fleet, cx))
                .child(map::legend(root, &fleet, width))
                .children(figures::splits_below(root, width)),
        );
    }
    if let (Some(width), Some(key)) = (detail, root.hq.agent.as_deref()) {
        let beside = main.is_some();
        out = out.child(
            column("hq-agent")
                .map(|d| match beside {
                    true => d
                        .flex_none()
                        .w(px(width))
                        .border_l_1()
                        .border_color(rgb(p.border)),
                    false => d.flex_1(),
                })
                .child(agent_detail::render(root, key, beside, cx)),
        );
    }
    out
}

/// A pane that scrolls down on its own and never sideways.
fn column(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .h_full()
        .min_w_0()
        .overflow_x_hidden()
        .overflow_y_scroll()
}

/// A detail pane's content column.
fn detail_body() -> Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(688.0))
        .px(px(24.0))
        .pt_3()
        .pb(px(24.0))
}

/// A failed read in the error color. Before the first read the page says
/// "reading…" instead, so this shows nothing.
fn read_error(why: Option<&str>, root: &Root) -> Option<Div> {
    why.filter(|_| root.board.read_yet()).map(|why| {
        ui::text(why.to_string(), Role::Meta, &root.palette)
            .text_color(rgb(root.palette.error))
            .py_1()
    })
}

/// A machine's shown name.
pub(crate) fn host_name(m: &Machine) -> String {
    m.display_name.clone().unwrap_or_else(|| m.host.clone())
}

/// One agent's key on the map. This machine has one name in it whatever its
/// host is called, so an agent seen before the first fleet read keeps its key.
pub(crate) fn agent_key(local: bool, host: &str, session: Option<&str>, name: &str) -> String {
    let host = if local { "local" } else { host };
    format!("{host}/{}", session.unwrap_or(name))
}

pub(crate) fn seat_key(m: &Machine, s: &Seat) -> String {
    agent_key(m.local, &m.host, s.session_id.as_deref(), &s.name)
}

/// The seat behind a map key, with its machine and its lead's name.
fn seat_of<'a>(board: &'a Board, key: &str) -> Option<(&'a Machine, &'a str, &'a Seat)> {
    board
        .fleet()?
        .machines
        .iter()
        .flat_map(|m| m.leads.iter().map(move |l| (m, l)))
        .flat_map(|(m, l)| l.seats.iter().map(move |s| (m, l.name.as_str(), s)))
        .find(|(m, _, s)| seat_key(m, s) == key)
}

/// The seat that works a node, with its machine.
fn seat_on<'a>(board: &'a Board, node: &str) -> Option<(&'a Machine, &'a Seat)> {
    board
        .fleet()?
        .machines
        .iter()
        .flat_map(|m| m.leads.iter().flat_map(|l| &l.seats).map(move |s| (m, s)))
        .find(|(_, s)| s.work.as_ref().is_some_and(|w| w.id == node))
}

/// The open questions one agent waits on: those its session asked, and those
/// on its node that name no session.
fn waits_on<'a>(
    board: &'a Board,
    session: Option<&str>,
    node: Option<&str>,
) -> Vec<&'a OpenQuestion> {
    board
        .questions_newest_first()
        .into_iter()
        .filter(|q| {
            let asked = q.item.origin.as_ref().and_then(|o| o.session_id.as_deref());
            match asked {
                Some(asked) => session == Some(asked),
                None => node.is_some() && q.item.node.as_deref() == node,
            }
        })
        .collect()
}

/// A seat status word's glyph: the lattice shapes the sidebar uses, and the
/// question diamond for a parked seat, which waits on someone.
pub(crate) fn status_glyph(word: &str) -> char {
    let state = match word {
        "parked" => return '◇',
        "blocked" => LatticeState::Blocked,
        "writing" | "working" => LatticeState::Working,
        "unknown" => LatticeState::Unmeasured,
        _ => LatticeState::Idle,
    };
    lattice_glyph(state).0
}

/// The back or close line on top of a detail.
fn leave(
    id: &'static str,
    label: &'static str,
    act: Act,
    p: &Palette,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let p = *p;
    ui::role(div(), Role::Meta, &p)
        .id(id)
        .h(px(ui::ROW_H))
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(move |s| s.text_color(rgb(p.fg)))
        .on_click(cx.listener(move |root, _, _, cx| root.act(Action::Hq(act.clone()), cx)))
        .child(label)
}

/// A detail's section heading.
fn heading(text: impl Into<gpui::SharedString>, p: &Palette) -> Div {
    ui::section(text, p)
}

/// Prose a user reads at length.
fn prose(text: impl Into<gpui::SharedString>, p: &Palette) -> Div {
    div()
        .w_full()
        .font_family(ui::PROSE)
        .text_size(px(13.0))
        .line_height(px(19.0))
        .text_color(rgb(p.fg))
        .child(text.into())
}

/// One fact: a quiet label and its value.
fn fact(label: &'static str, value: impl IntoElement, p: &Palette) -> Div {
    div()
        .flex()
        .flex_row()
        .items_baseline()
        .gap(px(8.0))
        .py(px(2.0))
        .child(ui::text(label, Role::Meta, p).flex_none().w(px(LABEL_W)))
        .child(
            ui::role(div(), Role::Body, p)
                .flex_1()
                .min_w_0()
                .child(value),
        )
}

/// A fact that opens a page in the browser when there is one.
fn link_fact(
    label: &'static str,
    text: String,
    url: Option<&str>,
    p: &Palette,
    cx: &mut Context<Root>,
) -> Div {
    let Some(url) = url.map(str::to_string) else {
        return fact(label, text, p);
    };
    let p = *p;
    let link = div()
        .id(ElementId::Name(format!("hq-link-{label}").into()))
        .cursor_pointer()
        .hover(move |s| s.text_color(rgb(p.accent)))
        .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
        .child(format!("{text} ↗"));
    fact(label, link, &p)
}

/// Open chat and Open plan, each only when it leads somewhere.
fn open_buttons(
    chat: Option<Action>,
    plan: Option<&str>,
    p: &Palette,
    cx: &mut Context<Root>,
) -> Option<Div> {
    if chat.is_none() && plan.is_none() {
        return None;
    }
    let plan_kind = match chat {
        Some(_) => ui::Button::Quiet,
        None => ui::Button::Primary,
    };
    let row = div().flex().flex_row().flex_wrap().gap_2().pt_3();
    let row = row.children(chat.map(|action| {
        ui::button("hq-open-chat", "Open chat", ui::Button::Primary, p)
            .on_click(cx.listener(move |root, _, _, cx| root.act(action.clone(), cx)))
    }));
    Some(row.children(plan.map(str::to_string).map(|url| {
        ui::button("hq-open-plan", "Open plan ↗", plan_kind, p)
            .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
    })))
}

/// What opens a session's chat here: its row's own click. None when no row
/// on this machine runs it.
fn chat_action(root: &Root, session: Option<&str>) -> Option<Action> {
    let session = session?;
    root.layout
        .agents
        .iter()
        .find(|a| !a.exited && a.harness_session_id.as_deref() == Some(session))
        .map(super::left_pane::agent_row_action)
}

/// The questions that wait on the user, each a click from its answer.
fn waiting(questions: &[&OpenQuestion], p: &Palette, cx: &mut Context<Root>) -> Option<Div> {
    if questions.is_empty() {
        return None;
    }
    let p = *p;
    let rows = questions.iter().map(|q| {
        let open = Action::Hq(Act::OpenItem(Item::Question(q.item.id.clone())));
        div()
            .id(ElementId::Name(format!("hq-waits-{}", q.item.id).into()))
            .flex()
            .flex_row()
            .gap_2()
            .px_2()
            .py(px(7.0))
            .mb_1()
            .rounded(px(4.0))
            .bg(rgb(p.raised))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.row_fill)))
            .active(move |s| s.bg(rgb(p.pressed)))
            .on_click(cx.listener(move |root, _, _, cx| root.act(open.clone(), cx)))
            .child(div().flex_none().text_color(rgb(p.warn)).child("◇"))
            .child(prose(q.item.title.clone(), &p).flex_1().min_w_0())
    });
    let rows: Vec<_> = rows.collect();
    Some(
        div()
            .flex()
            .flex_col()
            .child(heading("Waits on you", &p))
            .children(rows),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_window_keeps_the_map_beside_an_open_agent() {
        let room = |window: f32| window - crate::left_pane::WIDTH;
        assert_eq!(fleet_panes(room(1360.0), false), (Some(1040.0), None));
        assert_eq!(fleet_panes(room(1360.0), true), (Some(680.0), Some(360.0)));
        assert_eq!(fleet_panes(room(760.0), true), (None, Some(440.0)));
    }

    #[test]
    fn a_period_holds_today_and_names_a_younger_count() {
        let day = |m, d| NaiveDate::from_ymd_opt(2026, m, d);
        let today = day(12, 25).unwrap();
        assert_eq!(Period::Week.start(today), day(12, 19));
        assert_eq!(Period::Month.start(today), day(11, 26));
        assert_eq!(Period::All.start(today), None);
        let week = |first| Period::Week.covers(first, today);
        assert_eq!(week(day(12, 19)), "last 7 days");
        assert_eq!(week(day(12, 20)), "since 20 Dec");
        assert_eq!(Period::All.covers(day(5, 30), today), "since 30 May");
        assert_eq!(Period::All.covers(None, today), "");
    }

    #[test]
    fn hq_opens_on_the_map_from_any_other_view() {
        let mut hq = State {
            page: Page::Work,
            agent: Some("local/a".into()),
            ..State::default()
        };
        hq.shown(MainView::Chat);
        assert_eq!(hq.page, Page::Work, "leaving HQ changes no page");
        hq.shown(MainView::Orchestration);
        assert_eq!((hq.page, hq.agent), (Page::Fleet, None));
    }
}
