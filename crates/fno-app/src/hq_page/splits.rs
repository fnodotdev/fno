//! The two split bars: what share of the tokens each harness and each model
//! took. A bar never holds a piece without a name: what does not fit by name
//! is one piece called "others".

use std::collections::BTreeMap;

use chrono::NaiveDate;
use gpui::{div, prelude::*, px, rgb, Div};

use super::Period;
use crate::palette::Palette;
use crate::ui::{self, Role};
use fno::app_api::token_totals::TokenCell;
use fno::app_api::web_hq::Board;

/// The space between two pieces of a bar.
const GAP: f32 = 2.0;
/// The space between two keys, and what a key's swatch takes.
const KEY_GAP: f32 = 14.0;
const SWATCH: f32 = 14.0;
/// The most pieces in one bar, "others" included.
const MOST: usize = 4;
/// The cells a name shows.
const NAME_CELLS: usize = 22;
const LINE_H: f32 = 14.0;
const BAR_H: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Harness,
    Model,
}

#[derive(Debug, Clone, PartialEq)]
struct Part {
    name: String,
    tokens: u64,
    share: String,
}

impl Part {
    fn new(name: &str, tokens: u64, total: u64) -> Self {
        Self {
            name: ui::cut(name, NAME_CELLS),
            tokens,
            share: percent(tokens, total),
        }
    }

    /// Its key's width: the swatch, the name, a space and the share.
    fn width(&self, small: f32) -> f32 {
        let cells = self.name.chars().count() + 1 + self.share.chars().count();
        SWATCH + cells as f32 * small
    }
}

/// One bar with its label and its keys.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Split {
    label: String,
    /// How much of it was read from the cache.
    note: Option<String>,
    parts: Vec<Part>,
    /// What the keys' line says when there is nothing to split.
    empty: Option<String>,
}

/// A whole percent. Only everything is 100%, and only nothing is 0%.
fn percent(part: u64, total: u64) -> String {
    let share = part as f64 / total.max(1) as f64 * 100.0;
    match share.round() as u64 {
        _ if part > 0 && share < 1.0 => "<1%".into(),
        100 if part < total => "99%".into(),
        whole => format!("{whole}%"),
    }
}

fn in_period(cell: &TokenCell, start: Option<NaiveDate>) -> bool {
    start.is_none_or(|start| cell.day.is_some_and(|day| day >= start))
}

/// The tokens from `start` on, and how many of them came from the cache.
pub(super) fn spent(cells: &[TokenCell], start: Option<NaiveDate>) -> (u64, u64) {
    let cells = cells.iter().filter(|c| in_period(c, start));
    cells.fold((0, 0), |(all, cached), c| {
        (all + c.tokens, cached + c.cache_read)
    })
}

/// The pieces of one bar, largest first, whose keys fit `room` on one line.
fn parts(
    cells: &[TokenCell],
    by: By,
    start: Option<NaiveDate>,
    room: f32,
    small: f32,
) -> Vec<Part> {
    let mut sums: BTreeMap<&str, u64> = BTreeMap::new();
    for c in cells.iter().filter(|c| in_period(c, start)) {
        let name = match by {
            By::Harness => c.harness.as_str(),
            By::Model => c.model.as_deref().unwrap_or("not named"),
        };
        *sums.entry(name).or_default() += c.tokens;
    }
    let mut sums: Vec<(&str, u64)> = sums.into_iter().filter(|(_, n)| *n > 0).collect();
    sums.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let total: u64 = sums.iter().map(|(_, n)| n).sum();
    let named = |keep: usize| -> Vec<Part> {
        let mut out: Vec<Part> = sums
            .iter()
            .take(keep)
            .map(|(name, n)| Part::new(name, *n, total))
            .collect();
        let rest: u64 = sums.iter().skip(keep).map(|(_, n)| n).sum();
        if rest > 0 {
            out.push(Part::new("others", rest, total));
        }
        out
    };
    let fits = |parts: &[Part]| {
        let keys: f32 = parts.iter().map(|p| p.width(small)).sum();
        parts.len() <= MOST && keys + KEY_GAP * parts.len().saturating_sub(1) as f32 <= room
    };
    (1..=sums.len().min(MOST))
        .rev()
        .map(named)
        .find(|parts| fits(parts))
        .unwrap_or_default()
}

/// The width of each piece of a bar of `room`. A small one keeps enough to
/// be seen, and the largest gives that up.
fn widths(parts: &[Part], room: f32) -> Vec<f32> {
    let total: u64 = parts.iter().map(|p| p.tokens).sum();
    let free = room - GAP * parts.len().saturating_sub(1) as f32;
    let mut out: Vec<f32> = parts
        .iter()
        .map(|p| (free * (p.tokens as f64 / total.max(1) as f64) as f32).max(3.0))
        .collect();
    let over = out.iter().sum::<f32>() - free;
    if let Some(largest) = out.first_mut() {
        *largest -= over;
    }
    out
}

/// Both splits, each `room` wide. None while the first count runs: files are
/// counted in no day order, so a part of them gives wrong shares.
pub(super) fn read(
    board: &Board,
    today: NaiveDate,
    period: Period,
    room: f32,
    adv: f32,
) -> Option<[Split; 2]> {
    let t = board.tokens().filter(|t| t.is_whole() && t.tokens > 0)?;
    let small = adv * (ui::SMALL / ui::BODY);
    let start = period.start(today);
    let from = period.covers(t.since, today);
    let (all, cached) = spent(&t.cells, start);
    let split = |by: By, what: &str| {
        let label = match from.as_str() {
            "" => format!("Tokens by {what}"),
            from => format!("Tokens by {what}, {from}"),
        };
        let note = Some(format!("{} from cache", percent(cached, all)))
            .filter(|_| by == By::Harness && all > 0)
            .filter(|note| {
                let cells = label.chars().count() + 2 + note.chars().count();
                cells as f32 * small <= room
            });
        Split {
            parts: parts(&t.cells, by, start, room, small),
            empty: (all == 0).then(|| format!("no tokens in the {}", period.words())),
            label,
            note,
        }
    };
    Some([split(By::Harness, "harness"), split(By::Model, "model")])
}

/// One split in a box of `room`: the label, the bar and the keys.
pub(super) fn draw(split: &Split, room: f32, p: &Palette) -> Div {
    let line = || {
        div()
            .flex()
            .flex_row()
            .h(px(LINE_H))
            .line_height(px(LINE_H))
            .whitespace_nowrap()
    };
    let word = |text: &str| ui::text(text.to_string(), Role::Fact, p);
    let shades = p.shades();
    // The strongest ink goes to the largest piece.
    let inks = || shades.into_iter().rev();
    let bar = div()
        .flex()
        .flex_row()
        .h(px(BAR_H))
        .gap(px(GAP))
        .children(
            widths(&split.parts, room)
                .into_iter()
                .zip(inks())
                .map(|(w, ink)| {
                    div()
                        .flex_none()
                        .w(px(w))
                        .h_full()
                        .rounded(px(2.0))
                        .bg(rgb(ink))
                }),
        )
        .when(split.parts.is_empty(), |d| {
            d.rounded(px(2.0)).bg(rgb(p.raised))
        });
    let keys = split.parts.iter().zip(inks()).map(|(part, ink)| {
        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .flex_none()
                    .w(px(8.0))
                    .h(px(8.0))
                    .mr(px(SWATCH - 8.0))
                    .rounded(px(2.0))
                    .bg(rgb(ink)),
            )
            .child(word(&part.name).text_color(rgb(p.fg)))
            .child(word(&format!(" {}", part.share)))
    });
    div()
        .flex_none()
        .w(px(room))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            line()
                .justify_between()
                .child(word(&split.label))
                .children(split.note.as_deref().map(word)),
        )
        .child(bar)
        .child(
            line()
                .gap(px(KEY_GAP))
                .children(keys)
                .children(split.empty.as_deref().map(word)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(day: Option<u32>, model: Option<&str>, tokens: u64) -> TokenCell {
        TokenCell {
            day: day.and_then(|d| NaiveDate::from_ymd_opt(2026, 12, d)),
            harness: "claude".into(),
            model: model.map(str::to_string),
            tokens,
            cache_read: tokens / 2,
        }
    }

    #[test]
    fn every_part_of_a_split_has_a_name() {
        let cells = [
            cell(Some(1), Some("claude-opus-5-6"), 600_000),
            cell(Some(2), Some("gpt-6.1-sol"), 200_000),
            cell(Some(2), Some("claude-sonnet-5-6"), 150_000),
            cell(
                Some(3),
                Some("a-model-with-a-very-long-name-indeed"),
                49_000,
            ),
            cell(Some(3), None, 1_000),
        ];
        for (room, count) in [(1_000.0, 4), (486.0, 3), (400.0, 3), (306.0, 2)] {
            let got = parts(&cells, By::Model, None, room, 6.62);
            assert_eq!(got.len(), count, "{room}: {got:?}");
            assert_eq!(got.last().unwrap().name, "others");
            assert_eq!(got.iter().map(|p| p.tokens).sum::<u64>(), 1_000_000);
            let keys: f32 = got.iter().map(|p| p.width(6.62)).sum();
            assert!(keys + KEY_GAP * (count - 1) as f32 <= room);
            let bar = widths(&got, room);
            let used = bar.iter().sum::<f32>() + GAP * (count - 1) as f32;
            assert!((used - room).abs() < 0.1, "{room}: the bar is {used}");
            assert!(bar.iter().all(|w| *w >= 3.0));
        }
        for (n, want) in [(0, "0%"), (7, "<1%"), (600, "60%"), (999, "99%")] {
            assert_eq!(percent(n, 1_000), want);
        }
        assert_eq!(percent(9, 9), "100%");
    }

    #[test]
    fn a_split_covers_its_period_and_nothing_undated() {
        let cells = [cell(Some(1), Some("opus"), 10), cell(None, None, 5)];
        let week = NaiveDate::from_ymd_opt(2026, 12, 19);
        assert!(parts(&cells, By::Model, week, 400.0, 6.62).is_empty());
        assert_eq!(spent(&cells, week), (0, 0));
        let all = parts(&cells, By::Model, None, 400.0, 6.62);
        let named: Vec<_> = all.iter().map(|p| (p.name.as_str(), p.tokens)).collect();
        assert_eq!(named, [("opus", 10), ("not named", 5)]);
        assert_eq!(spent(&cells, None), (15, 7));
    }
}
