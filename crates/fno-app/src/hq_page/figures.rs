//! The badge above the map: the figures, the grid of days and the two split
//! bars, and which of them fit. Only what fno counts shows here: a figure that
//! was never read does not draw, and one that does not fit is dropped whole
//! from the right.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use gpui::{div, prelude::*, px, rgb, Context, Div};

use super::days::{self, Grid};
use super::splits::{self, Split};
use super::{choice, Act, Metric, Period};
use crate::palette::Palette;
use crate::ui::{self, Role};
use crate::window::Root;
use fno::app_api::web_hq::{Board, Count};

/// The band's own side padding, and the space between two figures.
const PAD: f32 = 20.0;
const GAP: f32 = 16.0;
/// The space between the figures and the grid, and between the two splits.
const COLS_GAP: f32 = 28.0;
/// The room at which the grid sits beside the figures and the splits above
/// the map. Under it they stack, and the splits go below the map.
const WIDE: f32 = 640.0;
/// The most the figures take beside the grid. In the widest page that leaves
/// the grid a year of weeks.
const LEFT_MOST_W: f32 = 380.0;
/// The least room for the metric choice and the line under the grid.
const CHOICE_W: f32 = 250.0;
const LINE_H: f32 = 14.0;

/// One figure over its label and the time it covers. `value` is empty for a
/// count still running.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    /// The word before a rounded value.
    about: bool,
    value: String,
    label: String,
    covers: String,
    large: bool,
}

impl Shown {
    fn new(value: String, label: &str, covers: String, large: bool) -> Self {
        Self {
            about: false,
            value,
            label: label.into(),
            covers,
            large,
        }
    }

    /// The width it takes, in points. The system font's figures run about
    /// 0.62 of their size, so each is given a little more.
    fn width(&self, adv: f32) -> usize {
        let small = adv * (ui::SMALL / ui::BODY);
        let digit = if self.large { 15.5 } else { 10.5 };
        let about = if self.about { small * 6.0 } else { 0.0 };
        let value = self.value.chars().count() as f32 * digit + about;
        let line = |text: &str| text.chars().count() as f32 * small;
        let lines = line(&self.label).max(line(&self.covers));
        value.max(lines).ceil() as usize
    }
}

/// Every figure there is to show, most telling first.
fn figures(board: &Board, today: NaiveDate, period: Period) -> Vec<Shown> {
    let start = period.start(today);
    let mut out = Vec::new();
    if let Some(t) = board.tokens().filter(|t| t.on_disk > 0) {
        if !t.is_whole() {
            let done = t.counted * 100 / t.on_disk;
            let label = format!("counting tokens, {done}%");
            out.push(Shown::new(String::new(), &label, String::new(), true));
        } else if t.tokens > 0 {
            let (n, _) = splits::spent(&t.cells, start);
            let covers = period.covers(t.since, today);
            out.push(Shown {
                about: n > 0,
                ..Shown::new(two_digits(n), "tokens, this machine", covers, true)
            });
        }
    }
    let Some(f) = board.figures() else {
        return out;
    };
    let mut count = |c: &Count, one: &str, many: &str, large: bool| {
        if c.n > 0 {
            let n = c.count_from(start);
            let label = if n == 1 { one } else { many };
            let covers = period.covers(c.since(), today);
            out.push(Shown::new(grouped(n), label, covers, large));
        }
    };
    count(&f.prs_merged, "PR merged", "PRs merged", true);
    count(&f.sessions, "backlog session", "backlog sessions", false);
    count(&f.active_days, "active day", "active days", false);
    if f.streak > 0 {
        let days = if f.streak == 1 { "day" } else { "days" };
        let value = format!("{} {days}", f.streak);
        out.push(Shown::new(value, "streak", String::new(), false));
    }
    out
}

/// The figures that fit whole in `room` points.
fn fitted(mut all: Vec<Shown>, room: f32, adv: f32) -> Vec<Shown> {
    let widths: Vec<usize> = all.iter().map(|s| s.width(adv)).collect();
    all.truncate(ui::fit(&widths, room.max(0.0) as usize, GAP as usize));
    all
}

fn row_width(row: &[Shown], adv: f32) -> f32 {
    let figures: usize = row.iter().map(|s| s.width(adv)).sum();
    figures as f32 + GAP * row.len().saturating_sub(1) as f32
}

/// The grid of days and what stands around it.
#[derive(Debug, PartialEq)]
struct Calendar {
    /// The metrics that have days to draw.
    choices: Vec<Metric>,
    metric: Metric,
    grid: Grid,
    /// The grid's box, the same for every metric, so a day keeps its place.
    width: f32,
}

/// Token days show once the count is whole: files are counted in no day
/// order. Before the backlog is read there is no grid at all.
fn calendar(board: &Board, today: NaiveDate, metric: Metric, room: f32) -> Option<Calendar> {
    let prs = &board.figures()?.prs_merged.days;
    let mut tokens: BTreeMap<NaiveDate, u64> = BTreeMap::new();
    if let Some(t) = board.tokens().filter(|t| t.is_whole()) {
        for c in &t.cells {
            if let Some(day) = c.day.filter(|_| c.tokens > 0) {
                *tokens.entry(day).or_default() += c.tokens;
            }
        }
    }
    let width = days::span(prs, today).max(days::span(&tokens, today));
    let width = days::whole_weeks(width.max(CHOICE_W).min(room));
    let mut grids: Vec<(Metric, Grid)> = [(Metric::Prs, prs), (Metric::Tokens, &tokens)]
        .into_iter()
        .filter_map(|(metric, counts)| Some((metric, days::grid(counts, today, width)?)))
        .collect();
    let choices: Vec<Metric> = grids.iter().map(|(metric, _)| *metric).collect();
    let at = choices.iter().position(|m| *m == metric).unwrap_or(0);
    if grids.is_empty() {
        return None;
    }
    let (metric, grid) = grids.swap_remove(at);
    Some(Calendar {
        choices,
        metric,
        grid,
        width,
    })
}

impl Calendar {
    /// The day under the pointer and its count, else the first day drawn.
    fn line(&self, over: Option<NaiveDate>, today: NaiveDate) -> String {
        let Some(day) = self.grid.days.iter().find(|d| Some(d.date) == over) else {
            return since(self.grid.days.first().map(|d| d.date), today);
        };
        let date = named(day.date, today);
        let what = match (self.metric, day.n) {
            (Metric::Prs, 0) => "no PRs merged".to_string(),
            (Metric::Prs, 1) => "1 PR merged".to_string(),
            (Metric::Prs, n) => format!("{} PRs merged", grouped(n)),
            (Metric::Tokens, 0) => "no tokens".to_string(),
            (Metric::Tokens, n) => format!("about {} tokens", two_digits(n)),
        };
        format!("{} {date}, {what}", day.date.format("%a"))
    }
}

/// Everything the badge shows in a room, before any of it is drawn.
#[derive(Debug, PartialEq)]
struct Badge {
    /// One row of figures in a narrow room, two in a wide one.
    rows: Vec<Vec<Shown>>,
    calendar: Option<Calendar>,
    splits: Option<[Split; 2]>,
    /// The width of the figures' column, and of one split.
    left: f32,
    split: f32,
}

fn is_wide(room: f32) -> bool {
    room >= WIDE
}

fn badge(
    board: &Board,
    today: NaiveDate,
    (metric, period): (Metric, Period),
    room: f32,
    adv: f32,
) -> Badge {
    let inside = (room - 2.0 * PAD).max(0.0);
    let all = figures(board, today, period);
    let (rows, left, split, grid) = if is_wide(room) {
        let (large, small): (Vec<_>, Vec<_>) = all.into_iter().partition(|s| s.large);
        let most = (inside - COLS_GAP - CHOICE_W).min(LEFT_MOST_W);
        let rows = [large, small].map(|row| fitted(row, most, adv)).to_vec();
        // The grid takes what the figures leave.
        let left = rows.iter().map(|r| row_width(r, adv)).fold(0.0, f32::max);
        let split = ((inside - COLS_GAP) / 2.0).floor();
        (rows, left, split, inside - COLS_GAP - left)
    } else {
        (vec![fitted(all, inside, adv)], inside, inside, inside)
    };
    Badge {
        rows: rows.into_iter().filter(|row| !row.is_empty()).collect(),
        calendar: calendar(board, today, metric, grid),
        splits: splits::read(board, today, period, split, adv),
        left,
        split,
    }
}

/// "16 Jul", with the year when it is not this one.
fn named(day: NaiveDate, today: NaiveDate) -> String {
    let form = if day.year() == today.year() {
        "%-d %b"
    } else {
        "%-d %b %Y"
    };
    day.format(form).to_string()
}

/// "since 16 Jul", or nothing for a count with no day.
pub(super) fn since(first: Option<NaiveDate>, today: NaiveDate) -> String {
    first.map_or_else(String::new, |d| format!("since {}", named(d, today)))
}

/// A count rounded to two digits: 48B, 4.8B, 120M. A forked session copies
/// old rows, so more digits would claim more than the count knows.
fn two_digits(n: u64) -> String {
    let step = 10u64.pow(n.checked_ilog10().unwrap_or(0).saturating_sub(1));
    let n = (n + step / 2) / step * step;
    let units = [
        (1_000_000_000_000, "T"),
        (1_000_000_000, "B"),
        (1_000_000, "M"),
        (1_000, "K"),
    ];
    match units.into_iter().find(|(size, _)| n >= *size) {
        Some((size, unit)) if n < size * 10 => format!("{:.1}{unit}", n as f64 / size as f64),
        Some((size, unit)) => format!("{}{unit}", n / size),
        None => n.to_string(),
    }
}

/// 5696 as 5,696.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn shown(root: &Root, room: f32) -> Badge {
    let today = chrono::Local::now().date_naive();
    let choice = (root.hq.metric, root.hq.period);
    badge(&root.board, today, choice, room, f32::from(root.adv))
}

/// The badge above the rings. It sets no height of its own, so a taller one
/// pushes the map down.
pub(super) fn band(root: &Root, room: f32, cx: &mut Context<Root>) -> Option<Div> {
    let p = root.palette;
    let badge = shown(root, room);
    if badge.rows.is_empty() && badge.calendar.is_none() {
        return None;
    }
    let figures = div()
        .flex_none()
        .w(px(badge.left))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .children(badge.rows.iter().map(|row| {
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(GAP))
                .children(row.iter().map(|s| figure(s, &p)))
        }));
    let top = div()
        .flex()
        .map(|d| match is_wide(room) {
            true => d.flex_row().justify_between().gap(px(COLS_GAP)),
            false => d.flex_col().gap(px(10.0)),
        })
        .child(figures)
        .children(badge.calendar.map(|c| draw_calendar(root, c, cx)));
    let old = root.board.figures_age().map(|age| {
        let age = ui::age_secs(age.as_secs());
        ui::text(
            format!("backlog not read, counts are {age} old"),
            Role::Fact,
            &p,
        )
        .text_color(rgb(p.error))
    });
    let splits = badge.splits.filter(|_| is_wide(room)).map(|both| {
        div()
            .flex()
            .flex_row()
            .justify_between()
            .children(both.map(|s| splits::draw(&s, badge.split, &p)))
    });
    Some(
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .px(px(PAD))
            .py_3()
            .border_b_1()
            .border_color(rgb(p.border))
            .child(top)
            .children(splits)
            .children(old),
    )
}

/// The splits of a narrow page, which go below the map.
pub(super) fn splits_below(root: &Root, room: f32) -> Option<Div> {
    if is_wide(room) {
        return None;
    }
    let p = root.palette;
    let badge = shown(root, room);
    let both = badge.splits?;
    Some(
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .px(px(PAD))
            .py_3()
            .border_t_1()
            .border_color(rgb(p.border))
            .children(both.map(|s| splits::draw(&s, badge.split, &p))),
    )
}

/// A value over its two quiet lines. The second keeps its height when it is
/// empty, so the figures of a row stand on one line.
fn figure(s: &Shown, p: &Palette) -> Div {
    let (size, height) = if s.large {
        (Role::Figure, 28.0)
    } else {
        (Role::FigureSmall, 20.0)
    };
    let line = |text: &str| {
        ui::text(text.to_string(), Role::Fact, p)
            .h(px(LINE_H))
            .line_height(px(LINE_H))
    };
    div()
        .flex_none()
        .flex()
        .flex_col()
        .whitespace_nowrap()
        .when(!s.value.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(px(6.0))
                    .when(s.about, |d| {
                        // The pad puts it on the value's baseline.
                        let about = ui::text("about", Role::Fact, p);
                        d.child(about.line_height(px(LINE_H)).pb(px(2.0)))
                    })
                    .child(
                        ui::text(s.value.clone(), size, p)
                            .line_height(px(height))
                            .font_family(ui::PROSE),
                    ),
            )
        })
        .child(line(&s.label))
        .child(line(&s.covers))
}

fn draw_calendar(root: &Root, c: Calendar, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let today = chrono::Local::now().date_naive();
    let line = c.line(root.hq.day, today);
    // The line stays by the grid: under its left end when the grid fills the
    // box, else at the right edge, where the newest week is.
    let fills = c.grid.left() < 1.0;
    let mut choices = div().flex().flex_row().gap(px(2.0));
    for metric in &c.choices {
        let label = match metric {
            Metric::Prs => "PRs merged a day",
            Metric::Tokens => "Tokens a day",
        };
        let on = c.metric == *metric;
        choices = choices.child(choice(label, on, Act::Metric(*metric), &p, cx));
    }
    div()
        .flex_none()
        .w(px(c.width))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(choices)
        .child(days::body(root, c.grid, c.width, cx))
        .child(
            ui::text(line, Role::Fact, &p)
                .flex()
                .when(!fills, |d| d.justify_end())
                .h(px(LINE_H))
                .line_height(px(LINE_H))
                .whitespace_nowrap(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hq_page::DemoFleet;
    use fno::app_api::token_totals::{TokenCell, TokenTotals};
    use fno::backlog_model::Inputs;
    use fno::needs_overlay::QuestionsFold;
    use serde_json::json;

    const ADV: f32 = 7.42;
    const OPEN: (Metric, Period) = (Metric::Prs, Period::All);

    fn date(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, d).unwrap()
    }

    fn labels(badge: &Badge) -> Vec<String> {
        let shown = badge.rows.iter().flatten();
        shown
            .map(|s| format!("{} {} {}", s.value, s.label, s.covers))
            .map(|s| s.trim().to_string())
            .collect()
    }

    fn read(board: &mut Board, rows: Vec<serde_json::Value>) {
        let mut backlog = Inputs::default();
        backlog.rows = fno::node_row::rows_from_values(rows);
        let questions = Ok(QuestionsFold::default());
        board.record(Err("none".into()), questions, None, &backlog, 1, &[]);
    }

    fn spent(day: NaiveDate, tokens: u64) -> TokenCell {
        TokenCell {
            day: Some(day),
            harness: "claude".into(),
            model: Some("opus".into()),
            tokens,
            cache_read: tokens / 2,
        }
    }

    #[test]
    fn the_badge_shows_what_was_read_for_its_period() {
        let today = date(12, 24);
        let at = |board: &Board, choice| badge(board, today, choice, 1040.0, ADV);
        let mut board = Board::default();
        let cells = vec![spent(date(10, 2), 48_213_000_000), spent(today, 700)];
        board.set_tokens(TokenTotals::of(cells.clone(), 24, 100));
        let none = at(&board, OPEN);
        assert_eq!(labels(&none), ["counting tokens, 24%"]);
        assert_eq!(none.calendar, None, "no backlog read, no grid and no zero");

        read(
            &mut board,
            vec![
                json!({"id": "x-1", "pr_number": 7, "merge_status": "merged",
                    "completed_at": "2026-12-20T12:00:00Z",
                    "sessions": [{"session_id": "a", "started_at": "2026-07-16T12:00:00Z"}]}),
                json!({"id": "x-2", "pr_number": 8, "merge_status": "merged",
                    "completed_at": "2026-05-30T12:00:00Z"}),
            ],
        );
        let part = at(&board, (Metric::Tokens, Period::All));
        assert_eq!(
            labels(&part),
            [
                "counting tokens, 24%",
                "2 PRs merged since 30 May",
                "1 backlog session since 16 Jul",
                "1 active day since 16 Jul",
            ]
        );
        // A part of the tokens has wrong days, so it gives none.
        assert_eq!(part.splits, None);
        let grid = part.calendar.unwrap();
        assert_eq!(
            (grid.choices, grid.metric),
            (vec![Metric::Prs], Metric::Prs)
        );

        board.set_tokens(TokenTotals::of(cells, 100, 100));
        let whole = at(&board, (Metric::Tokens, Period::Week));
        assert_eq!(
            labels(&whole),
            [
                "700 tokens, this machine last 7 days",
                "1 PR merged last 7 days",
                "0 backlog sessions last 7 days",
                "0 active days last 7 days",
            ]
        );
        let grid = whole.calendar.unwrap();
        assert_eq!(grid.choices, [Metric::Prs, Metric::Tokens]);
        assert_eq!(grid.line(None, today), "since 2 Oct");
        let over = |day| grid.line(Some(day), today);
        assert_eq!(over(date(10, 2)), "Fri 2 Oct, about 48B tokens");
        assert_eq!(over(date(10, 3)), "Sat 3 Oct, no tokens");
        assert!(whole.splits.is_some());
    }

    #[test]
    fn everything_in_the_badge_fits_its_room() {
        let demo = DemoFleet::new(10, 1_794_096_000);
        let today = chrono::Local::now().date_naive();
        for (room, shown) in [(1040.0, 5), (680.0, 5), (440.0, 3)] {
            let b = badge(&demo.board, today, OPEN, room, ADV);
            assert_eq!(b.rows.iter().flatten().count(), shown, "at {room}: {b:?}");
            for row in &b.rows {
                assert!(row_width(row, ADV) <= b.left, "{row:?} in {}", b.left);
            }
            // The splits' own test holds their keys inside `split`.
            let inside = room - 2.0 * PAD;
            let grid = b.calendar.unwrap().width;
            let (figures_and_grid, splits) = if is_wide(room) {
                (b.left + COLS_GAP + grid, 2.0 * b.split + COLS_GAP)
            } else {
                (b.left.max(grid), b.split)
            };
            assert!(figures_and_grid <= inside && splits <= inside, "at {room}");
            assert!(b.splits.is_some());
        }
        let none = badge(&demo.board, today, OPEN, 120.0, ADV);
        assert!(none.rows.is_empty(), "a figure never shows cut");
    }

    #[test]
    fn a_count_rounds_to_two_digits() {
        assert_eq!(two_digits(0), "0");
        assert_eq!(two_digits(96), "96");
        assert_eq!(two_digits(4_849), "4.8K");
        assert_eq!(two_digits(123_400_000), "120M");
        assert_eq!(two_digits(999_600_000), "1.0B");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(grouped(127), "127");
    }
}
