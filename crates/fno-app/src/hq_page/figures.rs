//! Which figures fit above the map, and what they say. Only what fno counts
//! shows here: a figure that was never read does not draw, and one that does
//! not fit is dropped whole from the right.

use chrono::{Datelike, NaiveDate};
use gpui::{div, prelude::*, px, rgb, Div};

use crate::ui::{self, Role};
use crate::window::Root;
use fno::app_api::web_hq::{Board, Count};

/// The space between two figures, and the band's own side padding.
const GAP: f32 = 28.0;
const PAD: f32 = 20.0;

/// One figure over its label. `value` is empty for a count still running.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    /// The word before a rounded value.
    about: bool,
    value: String,
    label: String,
    large: bool,
}

impl Shown {
    fn new(value: String, label: String, large: bool) -> Self {
        Self {
            about: false,
            value,
            label,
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
        value.max(self.label.chars().count() as f32 * small).ceil() as usize
    }
}

/// Every figure there is to show, most telling first.
fn figures(board: &Board, today: NaiveDate) -> Vec<Shown> {
    let mut out = Vec::new();
    if let Some(t) = board.tokens().filter(|t| t.on_disk > 0) {
        out.push(if t.is_whole() {
            let first = t.since.as_deref().and_then(|d| d.parse().ok());
            Shown {
                about: true,
                ..Shown::new(
                    two_digits(t.tokens),
                    format!("tokens, this machine{}", since(first, today)),
                    true,
                )
            }
        } else {
            let done = t.counted * 100 / t.on_disk;
            Shown::new(String::new(), format!("counting tokens, {done}%"), true)
        });
    }
    let Some(f) = board.figures() else {
        return out;
    };
    let mut count = |c: &Count, label: String, large: bool| {
        if c.n > 0 {
            out.push(Shown::new(grouped(c.n), label, large));
        }
    };
    let word = |c: &Count, one: &str, many: &str| {
        let word = if c.n == 1 { one } else { many };
        word.to_string()
    };
    count(
        &f.prs_merged,
        word(&f.prs_merged, "PR merged", "PRs merged"),
        true,
    );
    let from = since(f.sessions.since, today);
    let sessions = word(&f.sessions, "session", "sessions");
    count(
        &f.sessions,
        format!("{sessions} on backlog work{from}"),
        false,
    );
    let days = word(&f.active_days, "active day", "active days");
    count(&f.active_days, days, false);
    if f.streak > 0 {
        let days = if f.streak == 1 { "day" } else { "days" };
        out.push(Shown::new(
            format!("{} {days}", f.streak),
            "streak".into(),
            false,
        ));
    }
    out
}

/// The figures that fit whole in `room` points.
fn fitted(mut all: Vec<Shown>, room: f32, adv: f32) -> Vec<Shown> {
    let widths: Vec<usize> = all.iter().map(|s| s.width(adv)).collect();
    let inside = (room - 2.0 * PAD).max(0.0) as usize;
    all.truncate(ui::fit(&widths, inside, GAP as usize));
    all
}

/// ", since 16 Jul", with the year when it is not this one.
fn since(first: Option<NaiveDate>, today: NaiveDate) -> String {
    match first {
        Some(d) if d.year() == today.year() => format!(", since {}", d.format("%-d %b")),
        Some(d) => format!(", since {}", d.format("%-d %b %Y")),
        None => String::new(),
    }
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

/// The strip above the rings. It sets no height of its own, so a taller one
/// pushes the map down.
pub(super) fn band(root: &Root, room: f32) -> Option<Div> {
    let p = root.palette;
    let today = chrono::Local::now().date_naive();
    let shown = fitted(figures(&root.board, today), room, f32::from(root.adv));
    if shown.is_empty() {
        return None;
    }
    let row = shown.into_iter().map(|s| {
        let size = if s.large {
            Role::Figure
        } else {
            Role::FigureSmall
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
                        .items_baseline()
                        .gap(px(6.0))
                        .when(s.about, |d| d.child(ui::text("about", Role::Fact, &p)))
                        .child(ui::text(s.value, size, &p).font_family(ui::PROSE)),
                )
            })
            .child(ui::text(s.label, Role::Fact, &p))
    });
    let old = root.board.figures_age().map(|age| {
        let age = ui::age_secs(age.as_secs());
        ui::text(
            format!("backlog not read, counts are {age} old"),
            Role::Fact,
            &p,
        )
        .text_color(rgb(p.error))
    });
    Some(
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .px(px(PAD))
            .py_3()
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(px(GAP))
                    .children(row),
            )
            .children(old),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use fno::app_api::token_totals::TokenTotals;
    use fno::backlog_model::Inputs;
    use fno::needs_overlay::QuestionsFold;
    use serde_json::json;

    fn labels(board: &Board, room: f32) -> Vec<String> {
        let today = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let shown = fitted(figures(board, today), room, 7.22);
        let used: usize = shown.iter().map(|s| s.width(7.22) + GAP as usize).sum();
        assert!(used <= room as usize, "{shown:?} is wider than {room}");
        shown
            .iter()
            .map(|s| format!("{} {}", s.value, s.label).trim().to_string())
            .collect()
    }

    #[test]
    fn the_band_draws_what_was_read_and_fits_its_room() {
        let mut board = Board::default();
        assert!(labels(&board, 1040.0).is_empty(), "nothing read, no zero");

        let mut backlog = Inputs::default();
        backlog.rows = fno::node_row::rows_from_values(vec![json!({
            "id": "x-1", "pr_number": 7, "merge_status": "merged",
            "sessions": [{"session_id": "a", "started_at": "2026-07-16T12:00:00Z"}]
        })]);
        let questions = || Ok(QuestionsFold::default());
        board.record(Err("none".into()), questions(), None, &backlog, 1, &[]);
        let mut tokens = TokenTotals {
            tokens: 48_213_000_000,
            since: Some("2026-10-02".into()),
            counted: 24,
            on_disk: 100,
        };
        board.set_tokens(tokens.clone());
        assert_eq!(
            labels(&board, 1040.0),
            [
                "counting tokens, 24%",
                "1 PR merged",
                "1 session on backlog work, since 16 Jul",
                "1 active day",
            ]
        );
        tokens.counted = 100;
        board.set_tokens(tokens);
        let narrow = labels(&board, 440.0);
        assert_eq!(
            narrow,
            ["48B tokens, this machine, since 2 Oct", "1 PR merged"]
        );
        assert!(labels(&board, 120.0).is_empty(), "a figure never shows cut");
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
