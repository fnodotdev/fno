//! The grid of days: which days it draws, how strong each one is, and which
//! one is under a point. The layout is a pure function of the counts and the
//! room, so its test needs no window.

use std::collections::BTreeMap;

use chrono::{Datelike, Days, NaiveDate};
use gpui::{
    canvas, div, point, prelude::*, px, quad, rgb, size, transparent_black, BorderStyle, Bounds,
    Context, Corners, Div, Edges, MouseMoveEvent, Pixels, Point, Stateful,
};

use super::scene::Pt;
use crate::ui::{self, Role};
use crate::window::Root;

const CELL: f32 = 9.0;
/// A cell and the gap after it.
const STEP: f32 = 11.0;
/// The room the month names take over the cells.
const MONTHS_H: f32 = 16.0;
/// The grid's whole height.
pub(super) const HEIGHT: f32 = MONTHS_H + 7.0 * STEP - (STEP - CELL);
/// A year and the week it began in.
const MOST_WEEKS: usize = 53;
/// Month names keep this many columns apart.
const MONTH_COLS: usize = 4;
/// A month name's width: three small letters.
const MONTH_W: f32 = 21.0;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Day {
    pub(super) date: NaiveDate,
    pub(super) n: u64,
    /// The step of ink, 0 for a day with nothing.
    shade: usize,
    at: Pt,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Grid {
    pub(super) days: Vec<Day>,
    /// Each month's name and its left edge.
    months: Vec<(f32, String)>,
}

/// The grid as last painted: the pointer reads the day under it.
#[derive(Debug, Clone, Default)]
pub(super) struct Placed {
    origin: Pt,
    grid: Grid,
}

/// The weeks from the first counted day to today, both included.
fn weeks(first: NaiveDate, today: NaiveDate) -> Option<usize> {
    let days = usize::try_from((monday(today)? - monday(first)?).num_days()).ok()?;
    Some(days / 7 + 1)
}

fn monday(day: NaiveDate) -> Option<NaiveDate> {
    day.checked_sub_days(Days::new(day.weekday().num_days_from_monday().into()))
}

/// `width` cut to a whole number of columns.
pub(super) fn whole_weeks(width: f32) -> f32 {
    let gap = STEP - CELL;
    ((width + gap) / STEP).floor() * STEP - gap
}

/// The width that shows every week of a count, up to a year of them.
pub(super) fn span(days: &BTreeMap<NaiveDate, u64>, today: NaiveDate) -> f32 {
    let weeks = days.keys().next().and_then(|first| weeks(*first, today));
    weeks.map_or(0.0, |n| n.min(MOST_WEEKS) as f32 * STEP - (STEP - CELL))
}

/// One column to a week, Monday on top, this week at the right edge. A day
/// before the first counted one has no cell: nobody counted it. None when
/// there is no day to draw.
pub(super) fn grid(days: &BTreeMap<NaiveDate, u64>, today: NaiveDate, width: f32) -> Option<Grid> {
    let first = *days.keys().next().filter(|first| **first <= today)?;
    let fit = ((width + STEP - CELL) / STEP).max(0.0) as usize;
    let cols = weeks(first, today)?.min(fit).min(MOST_WEEKS);
    let back = Days::new(7 * cols.checked_sub(1)? as u64);
    let left = monday(today)?.checked_sub_days(back)?;
    let from = first.max(left);

    let mut ranked: Vec<u64> = days.range(from..=today).map(|(_, n)| *n).collect();
    ranked.retain(|n| *n > 0);
    ranked.sort_unstable();
    // Four equal groups by rank, so one huge day does not flatten the rest.
    let shade = |n: u64| match n {
        0 => 0,
        _ => 1 + ranked.partition_point(|m| *m < n) * 4 / ranked.len().max(1),
    };

    let edge = width - (cols as f32 * STEP - (STEP - CELL));
    let mut out = Grid::default();
    let mut named: Option<usize> = None;
    for date in from.iter_days().take_while(|d| *d <= today) {
        let since = usize::try_from((date - left).num_days()).ok()?;
        let (col, row) = (since / 7, since % 7);
        let x = edge + col as f32 * STEP;
        if date.day() == 1 && named.is_none_or(|last| col >= last + MONTH_COLS) {
            named = Some(col);
            out.months.push((
                x.min(width - MONTH_W).max(0.0),
                date.format("%b").to_string(),
            ));
        }
        let n = days.get(&date).copied().unwrap_or(0);
        out.days.push(Day {
            date,
            n,
            shade: shade(n),
            at: Pt::new(x, MONTHS_H + row as f32 * STEP),
        });
    }
    Some(out)
}

impl Grid {
    /// Where its first week starts in its box.
    pub(super) fn left(&self) -> f32 {
        self.days.iter().map(|d| d.at.x).fold(f32::MAX, f32::min)
    }

    /// The day under a point of the grid. Between two cells there is none.
    pub(super) fn day_at(&self, at: Pt) -> Option<NaiveDate> {
        let on = |from: f32, at: f32| at >= from && at < from + CELL;
        self.days
            .iter()
            .find(|d| on(d.at.x, at.x) && on(d.at.y, at.y))
            .map(|d| d.date)
    }
}

/// The grid in a box of `width`. The line under it follows the pointer.
pub(super) fn body(root: &Root, grid: Grid, width: f32, cx: &mut Context<Root>) -> Stateful<Div> {
    let p = root.palette;
    let shades = p.shades();
    let placed = root.hq.days.clone();
    let months = grid.months.clone().into_iter().map(|(x, name)| {
        ui::text(name, Role::Fact, &p)
            .absolute()
            .top_0()
            .left(px(x))
            .line_height(px(MONTHS_H - 3.0))
    });
    div()
        .id("hq-days")
        .flex_none()
        .relative()
        .w(px(width))
        .h(px(HEIGHT))
        .children(months)
        .on_mouse_move(cx.listener(|root, ev: &MouseMoveEvent, _, cx| {
            let day = under(root, ev.position);
            hover(root, day, cx);
        }))
        .on_hover(cx.listener(|root, over: &bool, _, cx| {
            if !over {
                hover(root, None, cx);
            }
        }))
        .child(
            canvas(
                move |bounds, _, _| {
                    let origin = Pt::new(f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                    *placed.borrow_mut() = Placed {
                        origin,
                        grid: grid.clone(),
                    };
                    grid
                },
                move |bounds, grid, window, _| {
                    for day in &grid.days {
                        let ink = shades.get(day.shade).copied().unwrap_or(p.fg);
                        let at = point(
                            bounds.origin.x + px(day.at.x),
                            bounds.origin.y + px(day.at.y),
                        );
                        window.paint_quad(quad(
                            Bounds {
                                origin: at,
                                size: size(px(CELL), px(CELL)),
                            },
                            Corners::all(px(2.0)),
                            rgb(ink),
                            Edges::all(px(0.0)),
                            transparent_black(),
                            BorderStyle::default(),
                        ));
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}

fn under(root: &Root, at: Point<Pixels>) -> Option<NaiveDate> {
    let placed = root.hq.days.borrow();
    placed.grid.day_at(Pt::new(
        f32::from(at.x) - placed.origin.x,
        f32::from(at.y) - placed.origin.y,
    ))
}

/// Repaint only when the pointer reaches another day.
fn hover(root: &mut Root, day: Option<NaiveDate>, cx: &mut Context<Root>) {
    if root.hq.day != day {
        root.hq.day = day;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, d).unwrap()
    }

    #[test]
    fn the_grid_draws_only_counted_days() {
        // Christmas 2026 is a Friday, and 30 May a Saturday.
        let today = date(12, 25);
        let counted = BTreeMap::from([(date(5, 30), 3), (date(12, 24), 9)]);
        for (width, first, cols) in [
            (583.0, date(5, 30), 31),
            (312.0, date(6, 15), 28),
            (400.0, date(5, 30), 31),
        ] {
            let g = grid(&counted, today, width).unwrap();
            assert_eq!(g.days.first().unwrap().date, first, "{width}");
            assert_eq!(g.days.last().unwrap().date, today);
            assert_eq!(
                g.days.len() as i64,
                (today - first).num_days() + 1,
                "every day from the first on, a quiet one too"
            );
            let right = g.days.iter().map(|d| d.at.x + CELL).fold(0.0, f32::max);
            assert!((right - width).abs() < 0.01, "this week is at the edge");
            assert!(g.days.iter().all(|d| d.at.x >= 0.0));
            assert!(g
                .months
                .iter()
                .all(|(x, _)| *x >= 0.0 && x + MONTH_W <= width));
            let mut xs: Vec<i32> = g.days.iter().map(|d| d.at.x as i32).collect();
            xs.dedup();
            assert_eq!(xs.len(), cols, "{width}");
        }
        // A count older than a year stops at 53 weeks, or at the room.
        let old = BTreeMap::from([(NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(), 1)]);
        for (width, cols) in [(583.0, 53), (312.0, 28), (400.0, 36)] {
            let first = grid(&old, today, width).unwrap().days.first().unwrap().date;
            assert_eq!(weeks(first, today), Some(cols), "{width}");
        }
        assert_eq!(grid(&BTreeMap::new(), today, 583.0), None);
        assert_eq!(grid(&counted, today, 4.0), None, "no room for one week");
    }

    #[test]
    fn one_huge_day_leaves_the_others_their_shades() {
        let mut counted: BTreeMap<_, _> = (1..=9).map(|n| (date(12, n), u64::from(n))).collect();
        counted.insert(date(12, 11), 1_000);
        let g = grid(&counted, date(12, 11), 200.0).unwrap();
        let mut shades: Vec<usize> = g.days.iter().map(|d| d.shade).collect();
        assert_eq!(shades.last(), Some(&4));
        shades.sort_unstable();
        shades.dedup();
        assert_eq!(shades, [0, 1, 2, 3, 4], "10 December had none");
    }

    #[test]
    fn a_point_finds_its_day_and_a_gap_finds_none() {
        let counted = BTreeMap::from([(date(12, 1), 2)]);
        let g = grid(&counted, date(12, 25), 200.0).unwrap();
        for d in &g.days {
            let middle = Pt::new(d.at.x + CELL / 2.0, d.at.y + CELL / 2.0);
            assert_eq!(g.day_at(middle), Some(d.date));
            assert_eq!(g.day_at(Pt::new(d.at.x + CELL + 1.0, middle.y)), None);
        }
        assert_eq!(g.day_at(Pt::new(1.0, 1.0)), None);
    }
}
