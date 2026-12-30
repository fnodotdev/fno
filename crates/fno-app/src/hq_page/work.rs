//! What the Work list shows, and which row is open. Three sections in one
//! list: the questions that wait on the user, the plans in flight, and the
//! nodes that are ready. A node shows in one of them only.

use std::collections::HashSet;

use gpui::{div, prelude::*, px, rgb, Context, Div, ElementId, Stateful};

use super::{column, read_error, seat_key, seat_on, two_panes, work_detail, Act, Page, LIST_W};
use crate::answer::Sheet;
use crate::ui::{self, Role};
use crate::window::{Action, Root};
use fno::app_api::web_hq::{Board, OpenQuestion, WorkRow};

/// One row of the list, by the thing it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Question(String),
    Node(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    Questions,
    Planning,
    Next,
}

impl Section {
    const ALL: [Section; 3] = [Section::Questions, Section::Planning, Section::Next];

    pub(super) fn name(self) -> &'static str {
        match self {
            Section::Questions => "Questions",
            Section::Planning => "Planning",
            Section::Next => "Next",
        }
    }

    /// How many rows it shows before "Show all".
    fn short(self) -> usize {
        match self {
            Section::Questions => 3,
            Section::Planning => 4,
            Section::Next => 5,
        }
    }

    fn empty(self) -> &'static str {
        match self {
            Section::Questions => "nothing waits on you",
            Section::Planning => "no plans in flight",
            Section::Next => "nothing queued",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Row<'a> {
    Question(&'a OpenQuestion),
    Node(&'a WorkRow),
}

impl Row<'_> {
    fn item(&self) -> Item {
        match self {
            Row::Question(q) => Item::Question(q.item.id.clone()),
            Row::Node(n) => Item::Node(n.id.clone().unwrap_or_default()),
        }
    }
}

/// Every row of one section. Questions an agent waits on come first.
fn rows(board: &Board, section: Section) -> Vec<Row<'_>> {
    match section {
        Section::Questions => {
            let mut all = board.questions_newest_first();
            all.sort_by_key(|q| q.watch_pane.is_none());
            all.into_iter().map(Row::Question).collect()
        }
        Section::Planning => board.planning().into_iter().map(Row::Node).collect(),
        Section::Next => board.next().iter().map(Row::Node).collect(),
    }
}

/// The rows a section shows: its first few, or all once asked.
fn shown<'a>(board: &'a Board, section: Section, all: &HashSet<Section>) -> Vec<Row<'a>> {
    let mut rows = rows(board, section);
    if !all.contains(&section) {
        rows.truncate(section.short());
    }
    rows
}

fn shown_items(board: &Board, all: &HashSet<Section>) -> Vec<Item> {
    Section::ALL
        .into_iter()
        .flat_map(|s| shown(board, s, all))
        .map(|r| r.item())
        .collect()
}

/// A section's first row.
pub(super) fn first(board: &Board, section: Section) -> Option<Item> {
    rows(board, section).first().map(Row::item)
}

/// The row an item stands for, with its section.
pub(super) fn find<'a>(board: &'a Board, item: &Item) -> Option<(Section, Row<'a>)> {
    Section::ALL
        .into_iter()
        .flat_map(|s| rows(board, s).into_iter().map(move |r| (s, r)))
        .find(|(_, r)| r.item() == *item)
}

/// The open item. One that left the board gives way to the row in its place,
/// and with two panes the first row opens by itself.
fn current(root: &Root) -> Option<Item> {
    match &root.hq.item {
        Some(item) if find(&root.board, item).is_some() => return Some(item.clone()),
        None if !two_panes(root) => return None,
        _ => {}
    }
    let items = shown_items(&root.board, &root.hq.all);
    let last = items.len().checked_sub(1)?;
    items.get(root.hq.item_at.min(last)).cloned()
}

pub(super) fn shows_question(root: &Root, id: &str) -> bool {
    matches!(current(root), Some(Item::Question(open)) if open == id)
}

/// Open one item on the Work page. A node the list does not hold opens the
/// agent that works it, or the question about it.
pub(super) fn open(root: &mut Root, item: Item) {
    let Some((section, _)) = find(&root.board, &item) else {
        let Item::Node(id) = &item else {
            root.hq.page = Page::Work;
            return;
        };
        if let Some(key) = seat_on(&root.board, id).map(|(m, s)| seat_key(m, s)) {
            root.hq.page = Page::Fleet;
            root.hq.agent = Some(key);
            return;
        }
        root.hq.page = Page::Work;
        let asked = root.board.questions_newest_first();
        let about = asked.iter().find(|q| q.item.node.as_ref() == Some(id));
        root.hq.item = about.map(|q| Item::Question(q.item.id.clone()));
        return;
    };
    root.hq.page = Page::Work;
    if !shown_items(&root.board, &root.hq.all).contains(&item) {
        root.hq.all.insert(section);
    }
    let items = shown_items(&root.board, &root.hq.all);
    root.hq.item_at = items.iter().position(|i| *i == item).unwrap_or(0);
    // Words typed for another question never reach this one.
    if root
        .answer
        .as_ref()
        .is_some_and(|s| s.inline && item != Item::Question(s.id.clone()))
    {
        root.answer = None;
    }
    root.hq.item = Some(item);
}

/// Move the open row up or down. False when no row is open to move from.
pub(super) fn step(root: &mut Root, by: isize) -> bool {
    let Some(now) = current(root) else {
        return false;
    };
    let items = shown_items(&root.board, &root.hq.all);
    let at = items.iter().position(|i| *i == now).unwrap_or(0);
    let to = at
        .saturating_add_signed(by)
        .min(items.len().saturating_sub(1));
    if let Some(item) = items.get(to).cloned() {
        open(root, item);
    }
    true
}

/// The sheet of the open question, made on first use. None when the open
/// row is no question.
pub(super) fn sheet(root: &mut Root) -> Option<&mut Sheet> {
    let Some(Item::Question(id)) = current(root) else {
        return None;
    };
    let held = root.answer.as_ref().is_some_and(|s| s.inline && s.id == id);
    if !held {
        root.answer = Some(Sheet::inline(id));
    }
    root.answer.as_mut()
}

pub(super) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let (two, open) = (two_panes(root), current(root));
    let out = div().flex().flex_row().flex_1().min_h_0().w_full();
    if !root.board.read_yet() {
        return out.child(ui::quiet("reading…", &p).px_3().py_3());
    }
    let row = open.as_ref().and_then(|item| find(&root.board, item));
    let width = if two { LIST_W } else { super::room(root) };
    let out = out.when(two || row.is_none(), |d| {
        d.child(
            column("hq-work-list")
                .map(|d| match two {
                    true => d
                        .flex_none()
                        .w(px(width))
                        .border_r_1()
                        .border_color(rgb(p.border)),
                    false => d.flex_1(),
                })
                .pb(px(16.0))
                .children(
                    Section::ALL
                        .into_iter()
                        .map(|s| section(root, s, open.as_ref(), width, cx))
                        .collect::<Vec<_>>(),
                ),
        )
    });
    out.children(row.map(|(section, row)| {
        column("hq-work-item")
            .flex_1()
            .child(work_detail::render(root, section, row, two, cx))
    }))
}

fn section(
    root: &Root,
    section: Section,
    open: Option<&Item>,
    width: f32,
    cx: &mut Context<Root>,
) -> Div {
    let p = root.palette;
    let all = rows(&root.board, section);
    let error = match section {
        Section::Questions => root.board.questions_error(),
        Section::Planning => root.board.plans_error(),
        Section::Next => root.board.next_error(),
    };
    let head = ui::section(section.name(), &p)
        .px_3()
        .child(all.len().to_string());
    let mut out = div()
        .flex()
        .flex_col()
        .child(head)
        .children(read_error(error, root).map(|e| e.px_3()));
    if all.is_empty() {
        return out.children(
            error
                .is_none()
                .then(|| ui::quiet(section.empty(), &p).px_3()),
        );
    }
    let rows = shown(&root.board, section, &root.hq.all);
    let waited = all
        .iter()
        .filter(|r| matches!(r, Row::Question(q) if q.watch_pane.is_some()))
        .count();
    let mut group = None;
    for row in &rows {
        if let Row::Question(q) = row {
            let waits = q.watch_pane.is_some();
            if group != Some(waits) {
                group = Some(waits);
                let head = match waits {
                    true => format!("An agent waits {waited}"),
                    false => format!("No agent waits {}", all.len() - waited),
                };
                out = out.child(ui::text(head, Role::Hint, &p).px_3().py_1());
            }
        }
        out = out.child(line(
            root,
            section,
            *row,
            open == Some(&row.item()),
            width,
            cx,
        ));
    }
    if rows.len() < all.len() {
        out = out.child(
            ui::role(div(), Role::Meta, &p)
                .id(ElementId::Name(format!("hq-all-{}", section.name()).into()))
                .pl(px(35.0))
                .py_1()
                .cursor_pointer()
                .hover(move |s| s.text_color(rgb(p.fg)))
                .on_click(cx.listener(move |root, _, _, cx| {
                    root.act(Action::Hq(Act::ShowAll(section)), cx)
                }))
                .child(format!("Show all {}", all.len())),
        );
    }
    out
}

/// One row: the title, then what it is about with one fact at the right.
fn line(
    root: &Root,
    section: Section,
    row: Row,
    on: bool,
    width: f32,
    cx: &mut Context<Root>,
) -> Stateful<Div> {
    let p = root.palette;
    let adv = f32::from(root.adv);
    let cells = ((width - 24.0 - 8.0) / adv).floor().max(8.0) as usize - 2;
    let now = fno::app_api::digest_overlay::now_secs();
    let (glyph, color, title, about, right) = match row {
        Row::Question(q) => {
            let asker = q.item.asker.as_ref().map(|a| a.handle.clone());
            let who = match q.watch_pane {
                Some(_) => asker.unwrap_or_else(|| "an agent".into()),
                None => "no agent now".into(),
            };
            let about = [q.item.node.clone(), Some(who)];
            let age = ui::age(&q.item.created_at, now);
            ('◇', p.warn, q.item.title.as_str(), about.to_vec(), age)
        }
        Row::Node(n) => {
            let status = n.status.as_deref().unwrap_or_default();
            let state = match section {
                Section::Next => n.priority.clone(),
                _ => Some(plan_state(status)),
            };
            (
                plan_glyph(status),
                plan_color(status, &p),
                n.title.as_deref().unwrap_or_default(),
                vec![n.id.clone(), state, n.holder.clone()],
                wave_cell(n.waves, n.current_wave),
            )
        }
    };
    let about = about.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    // Prose is not mono, so the paint cuts it where its own room ends.
    let title = match row {
        Row::Question(_) => super::prose(title.to_string(), &p).w_full().truncate(),
        Row::Node(_) => ui::text(ui::cut_words(title, cells), Role::Body, &p),
    };
    let item = row.item();
    let id = match &item {
        Item::Question(id) => format!("hq-row-q-{id}"),
        Item::Node(id) => format!("hq-row-n-{id}"),
    };
    let act = Action::Hq(Act::OpenItem(item));
    let base = div()
        .id(ElementId::Name(id.into()))
        .w_full()
        .flex_none()
        .px_3()
        .py_1()
        .flex()
        .flex_row()
        .gap(px(8.0))
        .when(on, |d| d.bg(rgb(p.row_fill)));
    ui::clickable(base, &p)
        .on_click(cx.listener(move |root, _, _, cx| root.act(act.clone(), cx)))
        .child(
            div()
                .flex_none()
                .w(root.adv * 2.0)
                .text_color(rgb(color))
                .child(glyph.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(title.whitespace_nowrap().overflow_hidden())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.0))
                        .child(ui::clamp(about, Role::Fact, &p))
                        .child(
                            ui::text(right, Role::Fact, &p)
                                .flex_none()
                                .whitespace_nowrap(),
                        ),
                ),
        )
}

/// A node row's glyph: a set of its own, apart from the seats'.
pub(super) fn plan_glyph(status: &str) -> char {
    match status {
        "in_progress" => '▶',
        "ready" => '□',
        "blocked" => '■',
        "in_review" => '◐',
        _ => '◌',
    }
}

pub(super) fn plan_color(status: &str, p: &crate::palette::Palette) -> u32 {
    match status {
        "in_progress" => p.ok,
        "blocked" => p.error,
        "in_review" => p.warn,
        _ => p.muted,
    }
}

/// The state word a reader sees.
pub(super) fn plan_state(status: &str) -> String {
    match status {
        "in_progress" => "running".into(),
        word => word.replace('_', " "),
    }
}

/// How many waves the plan declares, and which one runs.
pub(super) fn wave_cell(waves: Option<u64>, current: Option<u64>) -> String {
    if let (Some(total), Some(current)) = (waves, current) {
        if current > 0 && current <= total {
            return format!("wave {current}/{total}");
        }
    }
    match waves {
        None | Some(0) => "no waves".into(),
        Some(1) => "1 wave".into(),
        Some(n) => format!("{n} waves"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fno::backlog_model::Inputs;
    use fno::needs_overlay::{QuestionItem, QuestionsFold};
    use serde_json::json;

    #[test]
    fn the_list_shows_a_few_of_each_and_no_node_twice() {
        let fold = QuestionsFold {
            items: (0..12)
                .map(|i| QuestionItem {
                    id: format!("q-{i}"),
                    state: "open".into(),
                    ..QuestionItem::default()
                })
                .collect(),
            ..QuestionsFold::default()
        };
        // 18 plans in flight, and 24 ready nodes that all have a plan too.
        let node = |i: usize, status: &str| json!({"id": format!("x-{i}"), "status": status, "plan_path": "/v/p.md"});
        let rows = (0..42).map(|i| node(i, if i < 18 { "in_progress" } else { "ready" }));
        let mut backlog = Inputs::default();
        backlog.rows = fno::node_row::rows_from_values(rows.collect());
        let mut board = Board::default();
        board.record(Err("none".into()), Ok(fold), None, &backlog, 1, &[]);

        let mut all = HashSet::new();
        let counts = |all: &HashSet<Section>| Section::ALL.map(|s| shown(&board, s, all).len());
        assert_eq!(counts(&all), [3, 4, 5]);
        all.insert(Section::Next);
        assert_eq!(counts(&all), [3, 4, 24]);
        all.extend(Section::ALL);
        let mut items = shown_items(&board, &all);
        assert_eq!(items.len(), 12 + 18 + 24);
        items.sort_by_key(|i| format!("{i:?}"));
        items.dedup();
        assert_eq!(items.len(), 12 + 18 + 24, "a row shows once");
    }

    #[test]
    fn plan_rows_read_their_own_glyphs_state_and_wave_count() {
        assert_eq!(wave_cell(Some(3), Some(2)), "wave 2/3");
        assert_eq!(wave_cell(None, Some(2)), "no waves");
        let cases = [
            ("in_progress", Some(3), ('▶', "running", "3 waves")),
            ("ready", Some(0), ('□', "ready", "no waves")),
            ("blocked", Some(1), ('■', "blocked", "1 wave")),
            ("in_review", None, ('◐', "in review", "no waves")),
        ];
        for (status, waves, (glyph, state, wave)) in cases {
            assert_eq!(
                (
                    plan_glyph(status),
                    plan_state(status),
                    wave_cell(waves, None)
                ),
                (glyph, state.to_string(), wave.to_string()),
                "{status}"
            );
        }
    }
}
