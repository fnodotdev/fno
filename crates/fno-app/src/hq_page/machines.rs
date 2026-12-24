//! What the ring strip shows: one ring to a live machine, split by what its
//! agents do, with the machine's memory inside it and the agent count in the
//! middle. The map draws the same rings where a machine stands.

use gpui::{canvas, div, point, prelude::*, px, App, Div, PathBuilder, Pixels, Point, Window};

use super::host_name;
use super::map::{bold, ink, paint, state_color, text};
use crate::palette::Palette;
use crate::ui::{self, Role};
use crate::window::Root;
use fno::app_api::client::org_seats::Machine;

/// A ring's box in the strip.
const RING_BOX: f32 = 44.0;
const RING_R: f32 = 20.0;
/// The order the states take around a ring.
const STATES: [&str; 5] = ["writing", "parked", "blocked", "quiet", "unknown"];

/// What one machine's ring says.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Ring {
    /// How many agents are in each state, in ring order, no zeros.
    states: Vec<(&'static str, usize)>,
    /// The share of memory in use, 0 to 1. None draws no inner ring.
    memory: Option<f32>,
}

impl Ring {
    pub(super) fn of(m: &Machine) -> Ring {
        let seats = m.leads.iter().flat_map(|l| &l.seats).map(|s| s.status);
        Ring {
            memory: m.mem_used.map(|used| used.clamp(0.0, 1.0) as f32),
            ..Ring::count(seats)
        }
    }

    pub(super) fn count(words: impl Iterator<Item = &'static str>) -> Ring {
        let words: Vec<&str> = words.collect();
        Ring {
            states: STATES
                .into_iter()
                .map(|s| (s, words.iter().filter(|w| **w == s).count()))
                .filter(|(_, n)| *n > 0)
                .collect(),
            memory: None,
        }
    }

    fn agents(&self) -> usize {
        self.states.iter().map(|(_, n)| n).sum()
    }

    /// "4 writing · memory 68%".
    fn line(&self) -> String {
        let lead = match (self.states.first(), self.agents()) {
            (Some(("writing", n)), _) => format!("{n} writing"),
            (_, 0) => "no agents".into(),
            _ => "none writing".into(),
        };
        match self.memory {
            Some(used) => format!("{lead} · memory {:.0}%", used * 100.0),
            None => lead,
        }
    }
}

/// One machine as the strip shows it.
#[derive(Debug, PartialEq)]
enum Shown {
    Live {
        name: String,
        ring: Ring,
    },
    /// Words only: a machine that is not fresh has no reading to draw.
    Gone(String),
    /// No fleet read has landed.
    Reading,
}

fn shown(root: &Root) -> Vec<Shown> {
    match root.board.fleet() {
        Some(fleet) => {
            // The rings stay together: a machine that is gone has only words.
            let (live, gone): (Vec<_>, Vec<_>) = fleet.machines.iter().partition(|m| m.fresh);
            live.into_iter().chain(gone).map(machine).collect()
        }
        None if root.board.read_yet() => Vec::new(),
        None => vec![Shown::Reading],
    }
}

fn machine(m: &Machine) -> Shown {
    if m.fresh {
        return Shown::Live {
            name: host_name(m),
            ring: Ring::of(m),
        };
    }
    let age = m.age_s.max(0) as u64;
    let (n, unit) = match age {
        0..=3599 => (age / 60, "minute"),
        3600..=86_399 => (age / 3600, "hour"),
        _ => (age / 86_400, "day"),
    };
    let s = if n == 1 { "" } else { "s" };
    Shown::Gone(format!("{}, last seen {n} {unit}{s} ago", host_name(m)))
}

/// The rings side by side; they wrap to a new line, never past the edge.
pub(super) fn strip(root: &Root) -> Div {
    let p = root.palette;
    let mut out = div()
        .flex_none()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x(px(28.0))
        .gap_y(px(6.0))
        .px(px(20.0))
        .py_2();
    for m in shown(root) {
        out = out.child(match m {
            Shown::Live { name, ring } => {
                let line = ring.line();
                with_words(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| {
                            window
                                .paint_layer(|w| paint_ring(w, bounds.center(), RING_R, &ring, &p));
                            window.paint_layer(|w| {
                                paint_count(w, bounds.center(), RING_R, &ring, &p, cx)
                            });
                        },
                    ),
                    name,
                    line,
                    &p,
                )
            }
            Shown::Reading => with_words(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let path = PathBuilder::stroke(px(2.0)).dash_array(&[px(3.0), px(4.0)]);
                        arc(
                            window,
                            path,
                            bounds.center(),
                            RING_R,
                            0.0,
                            1.0,
                            ink(p.muted, 1.0),
                        );
                    },
                ),
                "machines".into(),
                "reading".into(),
                &p,
            ),
            Shown::Gone(line) => ui::text(line, Role::Fact, &p),
        });
    }
    out
}

fn with_words(ring: gpui::Canvas<()>, name: String, line: String, p: &Palette) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(ring.flex_none().w(px(RING_BOX)).h(px(RING_BOX)))
        .child(
            div()
                .flex()
                .flex_col()
                .whitespace_nowrap()
                .child(ui::text(name, Role::Heading, p))
                .child(ui::text(line, Role::Fact, p)),
        )
}

/// The outer ring splits by state, the inner one is memory in use.
pub(super) fn paint_ring(window: &mut Window, at: Point<Pixels>, r: f32, ring: &Ring, p: &Palette) {
    let stroke = || PathBuilder::stroke(px(r * 0.13));
    if let Some(used) = ring.memory {
        arc(window, stroke(), at, r * 0.74, 0.0, 1.0, ink(p.raised, 1.0));
        arc(window, stroke(), at, r * 0.74, 0.0, used, ink(p.fg, 0.6));
    }
    let all = ring.agents() as f32;
    if all == 0.0 {
        arc(window, stroke(), at, r, 0.0, 1.0, ink(p.raised, 1.0));
        return;
    }
    // A gap sets the states apart; one state alone closes the ring.
    let gap = if ring.states.len() > 1 { 0.012 } else { 0.0 };
    let mut from = 0.0;
    for (word, n) in &ring.states {
        let to = from + *n as f32 / all;
        let color = ink(state_color(p, word), 1.0);
        arc(window, stroke(), at, r, from + gap, to - gap, color);
        from = to;
    }
}

/// The agent count in the middle of a ring.
pub(super) fn paint_count(
    window: &mut Window,
    at: Point<Pixels>,
    r: f32,
    ring: &Ring,
    p: &Palette,
    cx: &mut App,
) {
    let size = (r * 0.5).max(9.0);
    let count = ring.agents().to_string();
    text(
        window,
        &count,
        at,
        (size, size * 1.3),
        bold(ui::PROSE),
        p.fg,
        cx,
    );
}

/// An arc from one share of the turn to another, clockwise from the top. A
/// long arc is drawn in two parts: one arc cannot end where it starts.
fn arc(
    window: &mut Window,
    mut path: PathBuilder,
    at: Point<Pixels>,
    r: f32,
    from: f32,
    to: f32,
    color: gpui::Hsla,
) {
    if to <= from {
        return;
    }
    let on = |t: f32| {
        let angle = t * std::f32::consts::TAU;
        point(at.x + px(angle.sin() * r), at.y - px(angle.cos() * r))
    };
    let radii = point(px(r), px(r));
    path.move_to(on(from));
    path.arc_to(radii, px(0.0), false, true, on((from + to) / 2.0));
    path.arc_to(radii, px(0.0), false, true, on(to));
    paint(window, path, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_machine_has_a_ring_and_an_old_one_only_words() {
        let mut live = Machine {
            host: "studio".into(),
            fresh: true,
            mem_used: Some(0.41),
            ..Machine::default()
        };
        let seat = |status| fno::app_api::client::org_seats::Seat {
            status,
            ..Default::default()
        };
        live.leads = vec![fno::app_api::client::org_seats::Lead {
            name: "no lead".into(),
            seats: vec![seat("quiet"), seat("writing"), seat("writing")],
        }];
        let Shown::Live { name, ring } = machine(&live) else {
            panic!("a fresh machine is live");
        };
        assert_eq!((name.as_str(), ring.agents()), ("studio", 3));
        assert_eq!(ring.states, [("writing", 2), ("quiet", 1)]);
        assert_eq!(ring.line(), "2 writing · memory 41%");
        live.mem_used = None;
        assert_eq!(Ring::of(&live).line(), "2 writing");

        let old = Machine {
            host: "old-mbp".into(),
            age_s: 35 * 86_400,
            ..Machine::default()
        };
        assert_eq!(
            machine(&old),
            Shown::Gone("old-mbp, last seen 35 days ago".into())
        );
    }
}
