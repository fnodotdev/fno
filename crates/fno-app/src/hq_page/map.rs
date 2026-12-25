//! How the fleet map paints: the agents read from the board, one canvas that
//! draws their scene, and the switch and legend around it. The canvas paints
//! once per change; nothing on it moves by itself.

use gpui::{
    canvas, div, font, point, prelude::*, px, quad, rgb, size, App, BorderStyle, Bounds, BoxShadow,
    Context, Corners, Div, Edges, Font, FontWeight, Hsla, MouseMoveEvent, PathBuilder, Pixels,
    Point, Stateful, TextAlign, TextRun, Window,
};

use super::machines::{self, Ring};
use super::scene::{
    self, Dot, Frame, HubKind, Label, LabelKind, MapAgent, Pt, Scene, LEAD_RING, NAME_H, OPEN_RING,
    WIDE,
};
use super::{agent_key, seat_key, status_glyph, views, waits_on, Act, MapView};
use crate::palette::Palette;
use crate::ui::{self, Role};
use crate::window::{Action, Root};
use fno::app_api::client::agent_lattice_state;
use fno::app_api::lattice::LatticeState;

/// A project hub's glow, and a writing agent's: how much of the hue covers
/// the ground at the center.
const HUB_GLOW: f32 = 0.34;
const WRITING_GLOW: f32 = 0.50;

/// The agents on live machines, with the machines they index into.
pub(super) struct Fleet {
    agents: Vec<MapAgent>,
    hosts: Vec<String>,
    rings: Vec<Ring>,
}

pub(super) fn read(root: &Root) -> Fleet {
    let Some(fleet) = root.board.fleet() else {
        return local(root);
    };
    let mut out = Fleet {
        agents: Vec::new(),
        hosts: Vec::new(),
        rings: Vec::new(),
    };
    for (machine, m) in fleet.machines.iter().filter(|m| m.fresh).enumerate() {
        out.hosts.push(super::host_name(m));
        out.rings.push(Ring::of(m));
        for s in m.leads.iter().flat_map(|l| &l.seats) {
            let node = s.work.as_ref().map(|w| w.id.as_str());
            out.agents.push(MapAgent {
                key: seat_key(m, s),
                name: s.name.clone(),
                state: s.status,
                project: s.project.clone().unwrap_or_else(|| "no project".into()),
                epic: s
                    .work
                    .as_ref()
                    .and_then(|w| w.epic.clone())
                    .map(|(id, title)| title.unwrap_or(id)),
                machine,
                lead: s.role.is_some(),
                asks: !waits_on(&root.board, s.session_id.as_deref(), node).is_empty(),
                started_at: s.started_at.clone(),
            });
        }
    }
    out
}

/// The agent a shot opens: one with a question first.
pub(super) fn first_agent(root: &Root) -> Option<String> {
    let agents = read(root).agents;
    let asks = agents.iter().find(|a| a.asks && !a.lead);
    asks.or(agents.first()).map(|a| a.key.clone())
}

/// This machine's agents off the live layout, for the time before the first
/// fleet read.
fn local(root: &Root) -> Fleet {
    let project = |squad: Option<u64>| {
        let s = root.layout.squads.iter().find(|s| Some(s.id) == squad)?;
        Some(s.project.clone().unwrap_or_else(|| s.name.clone()))
    };
    let agents: Vec<MapAgent> = root
        .layout
        .agents
        .iter()
        .filter(|a| !a.exited && a.remote.is_none())
        .map(|a| MapAgent {
            key: agent_key(true, "", a.harness_session_id.as_deref(), &a.name),
            name: a.name.clone(),
            state: match agent_lattice_state(a) {
                LatticeState::Working => "writing",
                LatticeState::Blocked => "blocked",
                LatticeState::Unmeasured => "unknown",
                _ => "quiet",
            },
            project: project(a.squad).unwrap_or_else(|| "no project".into()),
            ..MapAgent::default()
        })
        .collect();
    let hosts = if agents.is_empty() {
        Vec::new()
    } else {
        vec!["this machine".to_string()]
    };
    Fleet {
        rings: hosts
            .iter()
            .map(|_| Ring::count(agents.iter().map(|a| a.state)))
            .collect(),
        agents,
        hosts,
    }
}

/// The view switch, and what a tap does.
pub(super) fn switch(root: &Root, width: f32, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let choice = |view: MapView, label: &'static str, cx: &mut Context<Root>| {
        let on = root.hq.view == view;
        div()
            .id(label)
            .px_2()
            .py(px(3.0))
            .rounded(px(4.0))
            .text_color(rgb(if on { p.fg } else { p.muted }))
            .when(on, |d| d.bg(rgb(p.raised)))
            .cursor_pointer()
            .hover(move |s| s.text_color(rgb(p.fg)))
            .on_click(cx.listener(move |root, _, _, cx| root.act(Action::Hq(Act::View(view)), cx)))
            .child(label)
    };
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .px(px(12.0))
        .py_1()
        .child(choice(MapView::Projects, "Projects", cx))
        .child(choice(MapView::Machines, "Machines", cx))
        .child(choice(MapView::Subway, "Subway", cx))
        .child(div().flex_1())
        .when(width >= WIDE, |d| {
            d.child(ui::text("Tap an agent for its detail", Role::Meta, &p).pr_2())
        })
}

/// The map, or the one line that says why there is none.
pub(super) fn body(root: &Root, fleet: &Fleet, cx: &mut Context<Root>) -> Stateful<Div> {
    let p = root.palette;
    let frame = div()
        .id("fleet-map")
        .flex_1()
        .min_h(px(super::MAP_MIN_H))
        .w_full()
        .relative()
        .overflow_hidden();
    if fleet.agents.is_empty() {
        let quiet = if root.board.read_yet() {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .child(ui::text("No agents are running", Role::Body, &p))
                .child(
                    ui::button("hq-new-agent", "New agent", ui::Button::Primary, &p).on_click(
                        cx.listener(|root, _, _, cx| root.act(Action::OpenLaunch(None), cx)),
                    ),
                )
        } else {
            div().child(ui::text("reading…", Role::Meta, &p))
        };
        return frame.flex().items_center().justify_center().child(quiet);
    }
    let paint = Paint {
        agents: fleet.agents.clone(),
        hosts: fleet.hosts.clone(),
        rings: fleet.rings.clone(),
        view: root.hq.view,
        open: root.hq.agent.clone(),
        hovered: root.hq.hovered.clone(),
        adv: f32::from(root.adv),
        palette: p,
    };
    let placed = root.hq.placed.clone();
    frame
        .when(root.hq.hovered.is_some(), |d| d.cursor_pointer())
        .on_click(cx.listener(|root, ev: &gpui::ClickEvent, _, cx| {
            let key = under(root, ev.position());
            if let Some(key) = key {
                root.act(Action::Hq(Act::OpenAgent(key)), cx);
            }
        }))
        .on_mouse_move(cx.listener(|root, ev: &MouseMoveEvent, _, cx| {
            let key = under(root, ev.position);
            hover(root, key, cx);
        }))
        .on_hover(cx.listener(|root, over: &bool, _, cx| {
            if !over {
                hover(root, None, cx);
            }
        }))
        .child(
            canvas(
                move |bounds, window, _| {
                    let scene = paint.scene(bounds);
                    let hidden = placed.borrow().hidden;
                    if hidden != scene.hidden {
                        // The legend above this canvas already read the old
                        // count: one more frame shows the new one.
                        window.on_next_frame(|window, _| window.refresh());
                    }
                    *placed.borrow_mut() = scene.clone();
                    (paint, scene)
                },
                |bounds, (paint, scene), window, cx| paint.draw(&scene, bounds.origin, window, cx),
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}

fn under(root: &Root, at: Point<Pixels>) -> Option<String> {
    let at = Pt::new(f32::from(at.x), f32::from(at.y));
    root.hq.placed.borrow().pick(at).map(str::to_string)
}

/// Repaint only when the pointer reaches another agent.
fn hover(root: &mut Root, key: Option<String>, cx: &mut Context<Root>) {
    if root.hq.hovered != key {
        root.hq.hovered = key;
        cx.notify();
    }
}

/// What the colors and shapes mean, and how many names found no room.
pub(super) fn legend(root: &Root, fleet: &Fleet, width: f32) -> Div {
    let p = root.palette;
    let mut out = ui::role(div(), Role::Fact, &p)
        .flex_none()
        .h(px(24.0))
        .overflow_hidden()
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(if width < WIDE { 12.0 } else { 16.0 }))
        .px(px(20.0));
    if fleet.agents.is_empty() {
        return out;
    }
    for word in ["writing", "parked", "blocked", "quiet"] {
        if fleet.agents.iter().any(|a| a.state == word) {
            out = out.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_color(rgb(state_color(&p, word)))
                            .child(status_glyph(word).to_string()),
                    )
                    .child(word),
            );
        }
    }
    let hidden = root.hq.placed.borrow().hidden;
    if hidden > 0 {
        let names = if hidden == 1 { "name" } else { "names" };
        let how = if width < WIDE { "" } else { ", point at a dot" };
        out = out.child(
            div()
                .flex_none()
                .child(format!("{hidden} {names} hidden{how}")),
        );
    }
    if fleet.agents.iter().any(|a| a.asks) {
        let mark = div().text_color(rgb(p.warn)).child("◆");
        out = out.child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(mark.text_size(px(9.0)))
                .child("asks you"),
        );
    }
    if width < WIDE {
        return out;
    }
    // The machine names go last: they are the ones a narrow line can lose.
    if fleet.hosts.len() > 1 {
        for (i, host) in fleet.hosts.iter().take(4).enumerate() {
            out = out.child(div().flex_none().child(format!("{} {host}", shape_word(i))));
        }
    }
    if fleet.agents.iter().any(|a| a.lead) {
        out = out.child(div().flex_none().child("ring: lead"));
    }
    out
}

/// A seat state's color on the map. A quiet agent is an outline.
pub(super) fn state_color(p: &Palette, word: &str) -> u32 {
    match word {
        "quiet" | "unknown" => p.muted,
        _ => p.status(word),
    }
}

fn shape_word(machine: usize) -> &'static str {
    match machine % 4 {
        0 => "circle",
        1 => "diamond",
        2 => "square",
        _ => "triangle",
    }
}

/// Everything one paint needs, off the root so the canvas can own it.
struct Paint {
    agents: Vec<MapAgent>,
    hosts: Vec<String>,
    rings: Vec<Ring>,
    view: MapView,
    open: Option<String>,
    hovered: Option<String>,
    adv: f32,
    palette: Palette,
}

impl Paint {
    fn scene(&self, bounds: Bounds<Pixels>) -> Scene {
        let frame = Frame {
            w: f32::from(bounds.size.width),
            h: f32::from(bounds.size.height),
            adv: self.adv,
            open: self.open.as_deref(),
            hovered: self.hovered.as_deref(),
        };
        let mut scene = match self.view {
            MapView::Projects => scene::projects(&self.agents, &frame),
            MapView::Machines => views::machines(&self.agents, &self.hosts, &frame),
            MapView::Subway => views::subway(&self.agents, &self.hosts, &frame),
        };
        scene.origin = Pt::new(f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        scene
    }

    /// Glows, links, dots, then names, each in a layer over the last.
    fn draw(&self, scene: &Scene, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let at = |p: Pt| point(origin.x + px(p.x), origin.y + px(p.y));
        let p = &self.palette;
        window.paint_layer(|window| {
            for hub in &scene.hubs {
                let (radius, peak) = match hub.kind {
                    HubKind::Project => (scene::hub_glow(scene.w), HUB_GLOW),
                    HubKind::Machine(_) => (hub.r * 3.0, HUB_GLOW * 0.45),
                    HubKind::Epic => continue,
                };
                glow(window, at(hub.at), radius, p.fg, p.glow_peak(p.fg, peak));
            }
            let writing = p.glow_peak(p.ok, WRITING_GLOW);
            for dot in scene.dots.iter().filter(|d| d.state == "writing") {
                glow(window, at(dot.at), dot.r * 3.0, p.ok, writing);
            }
        });
        window.paint_layer(|window| {
            for link in &scene.links {
                let mut path = PathBuilder::stroke(px(link.width));
                path.move_to(at(link.from));
                path.cubic_bezier_to(at(link.to), at(link.a), at(link.b));
                paint(window, path, ink(p.fg, link.ink));
            }
        });
        // A line passes behind a center's name: the ground covers it there,
        // soft at the edge so no box shows on the glow.
        window.paint_layer(|window| {
            for name in scene.labels.iter().filter(|l| l.on_line) {
                let area = Bounds {
                    origin: at(Pt::new(name.x + 2.0, name.y + 4.0)),
                    size: size(px(name.w - 4.0), px(name.h - 8.0)),
                };
                let ground = BoxShadow::new(px(0.0), px(0.0), ink(p.bg, 0.92)).blur_radius(px(4.0));
                window.paint_drop_shadows(area, Corners::all(px(5.0)), &[ground]);
            }
        });
        window.paint_layer(|window| {
            for hub in &scene.hubs {
                match hub.kind {
                    HubKind::Project => disc(window, at(hub.at), hub.r, p.fg),
                    HubKind::Epic => disc(window, at(hub.at), hub.r, p.muted),
                    HubKind::Machine(i) => {
                        disc(window, at(hub.at), hub.r * 1.12, p.bg);
                        if let Some(ring) = self.rings.get(i) {
                            machines::paint_ring(window, at(hub.at), hub.r, ring, p);
                        }
                    }
                }
            }
            for dot in &scene.dots {
                // A stop breaks its line, so the line never crosses it.
                if self.view == MapView::Subway {
                    disc(window, at(dot.at), dot.r + 4.0, p.bg);
                }
                self.dot(window, dot, at(dot.at));
            }
        });
        window.paint_layer(|window| {
            for (hub, i) in scene.hubs.iter().filter_map(|h| match h.kind {
                HubKind::Machine(i) => Some((h, i)),
                _ => None,
            }) {
                if let Some(ring) = self.rings.get(i) {
                    machines::paint_count(window, at(hub.at), hub.r, ring, p, cx);
                }
            }
            for label in &scene.labels {
                self.name(window, label, origin, cx);
            }
        });
    }

    fn dot(&self, window: &mut Window, dot: &Dot, at: Point<Pixels>) {
        let p = &self.palette;
        let color = state_color(p, dot.state);
        let hollow = matches!(dot.state, "quiet" | "unknown");
        match dot.machine % 4 {
            0 if hollow => ring(window, at, dot.r, 1.6, color, Some(p.bg)),
            0 => disc(window, at, dot.r, color),
            shape => {
                let points = corners(shape, at, dot.r);
                let mut path = PathBuilder::fill();
                path.add_polygon(&points, true);
                paint(window, path, rgb(if hollow { p.bg } else { color }).into());
                if hollow {
                    let mut path = PathBuilder::stroke(px(1.6));
                    path.add_polygon(&points, true);
                    paint(window, path, rgb(color).into());
                }
            }
        }
        if dot.lead {
            ring(window, at, LEAD_RING, 1.4, p.fg, None);
        }
        if self.open.as_deref() == Some(dot.key.as_str()) {
            ring(window, at, OPEN_RING, 2.0, p.fg, None);
        }
        if dot.asks {
            let off = px(dot.r);
            let mark = point(at.x + off, at.y - off);
            let mut path = PathBuilder::fill();
            path.add_polygon(&corners(1, mark, 4.0), true);
            paint(window, path, rgb(p.warn).into());
        }
    }

    fn name(&self, window: &mut Window, label: &Label, origin: Point<Pixels>, cx: &mut App) {
        let p = &self.palette;
        let (size, face, color) = match label.kind {
            LabelKind::Hub => (14.0, bold(ui::PROSE), p.on_glow(p.fg, HUB_GLOW).fg),
            LabelKind::Epic => (ui::SMALL, font(ui::MONO), p.on_glow(p.fg, HUB_GLOW).muted),
            LabelKind::Agent(_) => (ui::BODY, font(ui::MONO), p.on_glow(p.ok, WRITING_GLOW).fg),
        };
        let middle = point(
            origin.x + px(label.x + label.w / 2.0),
            origin.y + px(label.y + label.h / 2.0),
        );
        text(
            window,
            &label.text,
            middle,
            (size, label.h.max(NAME_H)),
            face,
            color,
            cx,
        );
    }
}

pub(super) fn bold(family: &'static str) -> Font {
    Font {
        weight: FontWeight::SEMIBOLD,
        ..font(family)
    }
}

/// One line of text centered on a point.
pub(super) fn text(
    window: &mut Window,
    text: &str,
    middle: Point<Pixels>,
    (size, height): (f32, f32),
    font: Font,
    color: u32,
    cx: &mut App,
) {
    let run = TextRun {
        len: text.len(),
        font,
        color: rgb(color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text.to_string().into(), px(size), &[run], None);
    let at = point(middle.x - line.width() * 0.5, middle.y - px(height / 2.0));
    // A glyph the atlas cannot raster leaves a gap in one name, and the next
    // paint tries again.
    line.paint(at, px(height), TextAlign::Left, None, window, cx)
        .ok();
}

pub(super) fn ink(color: u32, strength: f32) -> Hsla {
    Hsla::from(rgb(color)).alpha(strength)
}

/// Paint a built path. A path with no length builds nothing to draw.
pub(super) fn paint(window: &mut Window, path: PathBuilder, color: Hsla) {
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn square(at: Point<Pixels>, r: f32) -> Bounds<Pixels> {
    Bounds::centered_at(at, size(px(r * 2.0), px(r * 2.0)))
}

fn disc(window: &mut Window, at: Point<Pixels>, r: f32, color: u32) {
    window.paint_quad(quad(
        square(at, r),
        Corners::all(px(r)),
        rgb(color),
        Edges::all(px(0.0)),
        gpui::transparent_black(),
        BorderStyle::default(),
    ));
}

/// A circle's outline, on `fill` when it has one.
fn ring(window: &mut Window, at: Point<Pixels>, r: f32, width: f32, color: u32, fill: Option<u32>) {
    let fill = fill.map_or(gpui::transparent_black(), |c| rgb(c).into());
    window.paint_quad(quad(
        square(at, r),
        Corners::all(px(r)),
        fill,
        Edges::all(px(width)),
        rgb(color),
        BorderStyle::default(),
    ));
}

/// The corners of the shape that names a machine, about as large as a circle
/// of radius `r`.
fn corners(shape: usize, at: Point<Pixels>, r: f32) -> Vec<Point<Pixels>> {
    let to = |x: f32, y: f32| point(at.x + px(x * r), at.y + px(y * r));
    match shape {
        1 => vec![to(0.0, -1.2), to(1.2, 0.0), to(0.0, 1.2), to(-1.2, 0.0)],
        2 => vec![to(-0.9, -0.9), to(0.9, -0.9), to(0.9, 0.9), to(-0.9, 0.9)],
        _ => vec![to(0.0, -1.2), to(1.1, 0.8), to(-1.1, 0.8)],
    }
}

/// A soft light around a point. gpui has no radial gradient: a blurred shadow
/// of a small disc stands in. Its center reaches 0.72 of the color's
/// strength, so the strength is raised by that much.
fn glow(window: &mut Window, at: Point<Pixels>, radius: f32, color: u32, peak: f32) {
    let side = 0.9 * radius;
    let shadow = BoxShadow::new(px(0.0), px(0.0), ink(color, (peak / 0.72).min(1.0)))
        .blur_radius(px(0.28 * radius));
    window.paint_drop_shadows(
        square(at, side / 2.0),
        Corners::all(px(side / 2.0)),
        &[shadow],
    );
}
