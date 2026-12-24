//! Where each agent sits on the fleet map, and which one is under a point.
//! Pure: a scene is a function of the agents and the box, so a repaint never
//! moves a tap target. No gpui call is made here, so the tests need no window.

use std::collections::BTreeMap;

use crate::ui;

/// The clear space on every side of the map.
pub(crate) const SIDE: f32 = 24.0;
/// An agent name's height.
pub(crate) const NAME_H: f32 = 14.0;
/// A project or machine name's height.
pub(crate) const HUB_H: f32 = 18.0;
/// An agent's dot, and a lead's.
pub(crate) const DOT_R: f32 = 8.0;
pub(crate) const LEAD_R: f32 = 10.0;
/// The ring around a lead, and the wider one around the open agent.
pub(crate) const LEAD_RING: f32 = 14.0;
pub(crate) const OPEN_RING: f32 = 18.0;
/// The room at which epic names and two-sided lines still fit.
pub(crate) const WIDE: f32 = 680.0;
/// Two dots are never closer than this.
const MIN_GAP: f32 = 22.0;
/// The first ring's radius, the step to the next, and the arc one agent
/// takes on it, all before the map is scaled to its box.
const RING: f32 = 78.0;
const RING_STEP: f32 = 46.0;
const ARC: f32 = 64.0;
/// The space between two clusters before scaling.
const CLUSTER_GAP: f32 = 50.0;
/// A cluster grows, and spreads sideways, by at most this.
const GROW: f32 = 1.6;
/// The cells an agent, project or machine name shows.
const NAME_CELLS: usize = 18;
const FULL_TURN: f32 = std::f32::consts::TAU;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Pt {
    pub(crate) x: f32,
    pub(crate) y: f32,
}

impl Pt {
    pub(crate) fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    fn to(self, other: Pt) -> f32 {
        (self.x - other.x).hypot(self.y - other.y)
    }

    fn toward(self, other: Pt, t: f32) -> Pt {
        Pt::new(
            self.x + (other.x - self.x) * t,
            self.y + (other.y - self.y) * t,
        )
    }
}

/// One agent as the map places it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MapAgent {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) state: &'static str,
    pub(crate) project: String,
    pub(crate) epic: Option<String>,
    /// The index into the live machines; it picks the dot's shape.
    pub(crate) machine: usize,
    pub(crate) lead: bool,
    /// A question of this agent waits on the user.
    pub(crate) asks: bool,
    pub(crate) started_at: Option<String>,
}

/// The box a scene fills, and what the user points at.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame<'a> {
    pub(crate) w: f32,
    pub(crate) h: f32,
    /// One mono advance at the body size.
    pub(crate) adv: f32,
    pub(crate) open: Option<&'a str>,
    pub(crate) hovered: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Dot {
    pub(crate) key: String,
    pub(crate) at: Pt,
    pub(crate) r: f32,
    pub(crate) state: &'static str,
    pub(crate) machine: usize,
    pub(crate) lead: bool,
    pub(crate) asks: bool,
}

/// What a point the agents gather around stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HubKind {
    Project,
    Epic,
    /// A machine, by its index: the map draws its ring here.
    Machine(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Hub {
    pub(crate) at: Pt,
    pub(crate) r: f32,
    pub(crate) kind: HubKind,
}

/// One cubic curve. `ink` is its strength over the ground, 0 to 1.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Link {
    pub(crate) from: Pt,
    pub(crate) a: Pt,
    pub(crate) b: Pt,
    pub(crate) to: Pt,
    pub(crate) ink: f32,
    pub(crate) width: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LabelKind {
    /// The index of the agent it names.
    Agent(usize),
    Hub,
    Epic,
}

/// A name and its box, in the scene's own points.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Label {
    pub(crate) text: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
    pub(crate) kind: LabelKind,
}

impl Label {
    pub(super) fn touches(&self, other: &Label) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    /// Whether a circle reaches into the name's box.
    fn touches_circle(&self, at: Pt, r: f32) -> bool {
        let near = Pt::new(
            at.x.clamp(self.x, self.x + self.w),
            at.y.clamp(self.y, self.y + self.h),
        );
        near.to(at) < r
    }

    fn holds(&self, at: Pt) -> bool {
        self.touches_circle(at, f32::EPSILON)
    }
}

/// A placed map. Points are relative to its own top left; `origin` is where
/// the last paint put that corner in the window.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scene {
    pub(crate) origin: Pt,
    pub(crate) w: f32,
    pub(crate) h: f32,
    pub(crate) dots: Vec<Dot>,
    pub(crate) hubs: Vec<Hub>,
    pub(crate) links: Vec<Link>,
    pub(crate) labels: Vec<Label>,
    /// How many agent names found no room.
    pub(crate) hidden: usize,
}

impl Scene {
    /// The agent under a window point: the nearest dot in reach, else the
    /// agent whose name holds the point.
    pub(crate) fn pick(&self, at: Pt) -> Option<&str> {
        let at = Pt::new(at.x - self.origin.x, at.y - self.origin.y);
        let dot = self
            .dots
            .iter()
            .map(|d| (d.at.to(at), d))
            .filter(|(far, d)| *far <= d.r + 8.0)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, d)| d);
        dot.or_else(|| {
            self.labels.iter().find_map(|l| match l.kind {
                LabelKind::Agent(at_index) if l.holds(at) => self.dots.get(at_index),
                _ => None,
            })
        })
        .map(|d| d.key.as_str())
    }
}

/// Agents that share a center: one project, or one machine.
#[derive(Debug, Clone)]
pub(super) struct Group {
    pub(super) name: String,
    pub(super) members: Vec<usize>,
    pub(super) kind: HubKind,
}

impl Group {
    /// The center's own radius before scaling.
    fn core(&self) -> f32 {
        match self.kind {
            HubKind::Machine(_) => 30.0,
            HubKind::Project | HubKind::Epic => 5.0,
        }
    }
}

/// The Projects view: one cluster to a project, its epics between the hub
/// and their agents.
pub(crate) fn projects(agents: &[MapAgent], f: &Frame) -> Scene {
    let mut by_project: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, a) in agents.iter().enumerate() {
        by_project.entry(a.project.as_str()).or_default().push(i);
    }
    let groups = by_project
        .into_iter()
        .map(|(name, mut members)| {
            members.sort_by_key(|i| {
                agents
                    .get(*i)
                    .map(|a| (a.epic.as_deref(), !a.lead, a.key.as_str()))
            });
            Group {
                name: name.to_string(),
                members,
                kind: HubKind::Project,
            }
        })
        .collect::<Vec<_>>();
    clustered(agents, &groups, f, true)
}

/// Clusters placed in the box, with their links and names. The state of an
/// agent changes its color and its name's turn, never a position.
pub(super) fn clustered(
    agents: &[MapAgent],
    groups: &[Group],
    f: &Frame,
    with_epics: bool,
) -> Scene {
    let mut scene = Scene {
        w: f.w,
        h: f.h,
        ..Scene::default()
    };
    if groups.is_empty() {
        return scene;
    }
    let placed = place(groups, agents.len(), f);
    scene.hubs = groups
        .iter()
        .zip(&placed.hubs)
        .map(|(g, at)| Hub {
            at: *at,
            r: match g.kind {
                HubKind::Machine(_) => (g.core() * placed.scale).clamp(14.0, 40.0),
                HubKind::Project | HubKind::Epic => g.core(),
            },
            kind: g.kind,
        })
        .collect();
    let mut at = placed.dots;
    settle(&mut at, &scene.hubs, f);
    scene.dots = dots(agents, &at);
    let mut epic_names = Vec::new();
    for (g, hub) in groups.iter().zip(&placed.hubs) {
        let mut epics: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for i in &g.members {
            let epic = agents.get(*i).and_then(|a| a.epic.as_deref());
            match epic.filter(|_| with_epics) {
                Some(epic) => epics.entry(epic).or_default().push(*i),
                None => link_agent(&mut scene, *hub, *i),
            }
        }
        for (name, members) in epics {
            let dot = epic_dot(*hub, &members, &scene.dots);
            scene.links.push(bent(*hub, dot, 0.34, 2.0));
            for i in members {
                link_agent(&mut scene, dot, i);
            }
            epic_names.push((name.to_string(), dot));
        }
    }
    let hub_names = groups.iter().map(|g| g.name.clone()).collect();
    for (_, at) in &epic_names {
        scene.hubs.push(Hub {
            at: *at,
            r: 5.0,
            kind: HubKind::Epic,
        });
    }
    name_all(&mut scene, agents, Vec::new(), hub_names, epic_names, f);
    scene
}

pub(super) fn dots(agents: &[MapAgent], at: &[Pt]) -> Vec<Dot> {
    agents
        .iter()
        .zip(at)
        .map(|(a, at)| Dot {
            key: a.key.clone(),
            at: *at,
            r: if a.lead { LEAD_R } else { DOT_R },
            state: a.state,
            machine: a.machine,
            lead: a.lead,
            asks: a.asks,
        })
        .collect()
}

fn link_agent(scene: &mut Scene, from: Pt, agent: usize) {
    let Some(dot) = scene.dots.get(agent) else {
        return;
    };
    let ink = if dot.state == "writing" { 0.46 } else { 0.24 };
    let link = bent(from, dot.at, ink, 1.3);
    scene.links.push(link);
}

/// A gentle bow from one point to another.
fn bent(from: Pt, to: Pt, ink: f32, width: f32) -> Link {
    let mid = from.toward(to, 0.5);
    let bow = Pt::new(
        mid.x - (to.y - from.y) * 0.14,
        mid.y + (to.x - from.x) * 0.14,
    );
    Link {
        from,
        a: from.toward(bow, 2.0 / 3.0),
        b: to.toward(bow, 2.0 / 3.0),
        to,
        ink,
        width,
    }
}

/// Halfway between the hub and the middle of the epic's agents, or the
/// nearest step along that line that touches no agent.
fn epic_dot(hub: Pt, members: &[usize], dots: &[Dot]) -> Pt {
    let n = members.len().max(1) as f32;
    let sum = members
        .iter()
        .filter_map(|i| dots.get(*i))
        .fold(Pt::default(), |s, d| Pt::new(s.x + d.at.x, s.y + d.at.y));
    let mut middle = Pt::new(sum.x / n, sum.y / n);
    // Agents all round the hub have no middle direction: follow the first.
    if middle.to(hub) < MIN_GAP {
        if let Some(first) = members.first().and_then(|i| dots.get(*i)) {
            middle = first.at;
        }
    }
    let on = |t: f32| hub.toward(middle, t);
    [0.5, 0.42, 0.58, 0.35, 0.65]
        .into_iter()
        .map(on)
        .find(|at| dots.iter().all(|d| d.at.to(*at) > d.r + 8.0))
        .unwrap_or_else(|| on(0.5))
}

struct Placement {
    hubs: Vec<Pt>,
    /// By agent index.
    dots: Vec<Pt>,
    scale: f32,
}

/// One cluster around its own center, unscaled.
struct Cluster {
    around: Vec<Pt>,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

impl Cluster {
    fn w(&self) -> f32 {
        self.right - self.left
    }

    fn h(&self) -> f32 {
        self.bottom - self.top
    }
}

/// Agents on rings around the center. `turn` starts each cluster at another
/// angle, so small ones do not all point the same way.
fn rings(g: &Group, turn: f32) -> Cluster {
    let mut around = Vec::with_capacity(g.members.len());
    let (mut r, mut ring) = (RING, 0.0);
    while around.len() < g.members.len() {
        let room = (FULL_TURN * r / ARC) as usize;
        let n = room.min(g.members.len() - around.len());
        for k in 0..n {
            let angle = turn + ring * 0.45 + (k as f32 + 0.5) / n as f32 * FULL_TURN;
            around.push(Pt::new(angle.sin() * r, -angle.cos() * r));
        }
        r += RING_STEP;
        ring += 1.0;
    }
    let core = g.core();
    let edge = |pick: fn(&Pt) -> f32, far: fn(f32, f32) -> f32, start: f32| {
        around.iter().map(pick).fold(start, far)
    };
    Cluster {
        left: edge(|p| p.x, f32::min, -core),
        right: edge(|p| p.x, f32::max, core),
        top: edge(|p| p.y, f32::min, -core),
        bottom: edge(|p| p.y, f32::max, core),
        around,
    }
}

/// Clusters in rows, largest first, at the largest scale any row count
/// allows. Room left over goes between the rows and lifts every other
/// cluster, so a wide box does not read as one line.
fn place(groups: &[Group], agents: usize, f: &Frame) -> Placement {
    let clusters: Vec<Cluster> = groups
        .iter()
        .enumerate()
        .map(|(i, g)| rings(g, i as f32 * 2.4))
        .collect();
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_by_key(|i| {
        (
            std::cmp::Reverse(groups.get(*i).map_or(0, |g| g.members.len())),
            *i,
        )
    });
    let (room_w, room_h) = (
        (f.w - 2.0 * SIDE).max(1.0),
        (f.h - 2.0 * SIDE - NAME_H).max(1.0),
    );
    let mut best = Rows::default();
    for count in 1..=groups.len() {
        let rows = Rows::split(&order, &clusters, count, room_w, room_h);
        if rows.scale > best.scale + 0.001 {
            best = rows;
        }
    }
    let scale = best.scale;
    let wide = (room_w / (best.w * scale).max(1.0)).min(GROW) * scale;
    let spare = (room_h - best.h * scale).max(0.0) / best.rows.len().max(1) as f32;
    let mut out = Placement {
        hubs: vec![Pt::default(); groups.len()],
        dots: vec![Pt::default(); agents],
        scale,
    };
    let (mut top, mut nth) = (SIDE, 0usize);
    for row in &best.rows {
        let slot = row.h * scale + spare;
        let mut x = (f.w - row.w * wide) / 2.0;
        for i in &row.clusters {
            let (Some(c), Some(g)) = (clusters.get(*i), groups.get(*i)) else {
                continue;
            };
            let free = slot - c.h() * scale;
            let lift = if nth.is_multiple_of(2) { 0.8 } else { 0.2 };
            nth += 1;
            let hub = Pt::new(x - c.left * wide, top + free * lift - c.top * scale);
            if let Some(at) = out.hubs.get_mut(*i) {
                *at = hub;
            }
            for (agent, p) in g.members.iter().zip(&c.around) {
                if let Some(at) = out.dots.get_mut(*agent) {
                    *at = Pt::new(hub.x + p.x * wide, hub.y + p.y * scale);
                }
            }
            x += (c.w() + CLUSTER_GAP) * wide;
        }
        top += slot + CLUSTER_GAP * scale;
    }
    out
}

#[derive(Default)]
struct Row {
    clusters: Vec<usize>,
    w: f32,
    h: f32,
}

/// One way to split the clusters into rows, and the scale it allows.
#[derive(Default)]
struct Rows {
    rows: Vec<Row>,
    w: f32,
    h: f32,
    scale: f32,
}

impl Rows {
    fn split(
        order: &[usize],
        clusters: &[Cluster],
        count: usize,
        room_w: f32,
        room_h: f32,
    ) -> Rows {
        let total: f32 = clusters.iter().map(|c| c.w() + CLUSTER_GAP).sum();
        let target = total / count as f32;
        let mut rows: Vec<Row> = Vec::new();
        let mut row = Row::default();
        for i in order {
            let Some(c) = clusters.get(*i) else { continue };
            let full = !row.clusters.is_empty() && row.w + c.w() / 2.0 > target;
            if full && rows.len() + 1 < count {
                rows.push(std::mem::take(&mut row));
            }
            row.w += c.w()
                + if row.clusters.is_empty() {
                    0.0
                } else {
                    CLUSTER_GAP
                };
            row.h = row.h.max(c.h());
            row.clusters.push(*i);
        }
        rows.push(row);
        let w = rows.iter().map(|r| r.w).fold(0.0, f32::max);
        let gaps = CLUSTER_GAP * (rows.len() - 1) as f32;
        let h = rows.iter().map(|r| r.h).sum::<f32>() + gaps;
        Rows {
            scale: (room_w / w.max(1.0)).min(room_h / h.max(1.0)).min(GROW),
            rows,
            w,
            h,
        }
    }
}

/// Push dots apart until each has its own room, and off the hubs. A fleet
/// that fits at its scale leaves here untouched.
pub(super) fn settle(at: &mut [Pt], hubs: &[Hub], f: &Frame) {
    let (right, bottom) = ((f.w - SIDE).max(SIDE), (f.h - SIDE - NAME_H).max(SIDE));
    for _ in 0..200 {
        let mut moved = false;
        for i in 1..at.len() {
            let (before, rest) = at.split_at_mut(i);
            let Some(b) = rest.first_mut() else { continue };
            for (j, a) in before.iter_mut().enumerate() {
                let far = a.to(*b);
                if far >= MIN_GAP + 0.5 {
                    continue;
                }
                moved = true;
                // Two dots on one spot have no direction between them.
                let turn = i as f32 + j as f32 * 1.7;
                let (dx, dy) = if far < 0.01 {
                    (turn.sin(), turn.cos())
                } else {
                    ((b.x - a.x) / far, (b.y - a.y) / far)
                };
                let push = (MIN_GAP + 1.5 - far) / 2.0;
                *a = Pt::new(a.x - dx * push, a.y - dy * push);
                *b = Pt::new(b.x + dx * push, b.y + dy * push);
            }
        }
        for p in at.iter_mut() {
            for hub in hubs {
                let (clear, far) = (hub.r + DOT_R + 4.0, hub.at.to(*p));
                if far < clear {
                    moved = true;
                    let (dx, dy) = if far < 0.01 {
                        (0.0, 1.0)
                    } else {
                        ((p.x - hub.at.x) / far, (p.y - hub.at.y) / far)
                    };
                    let out = clear + 0.5;
                    *p = Pt::new(hub.at.x + dx * out, hub.at.y + dy * out);
                }
            }
            *p = Pt::new(p.x.clamp(SIDE, right), p.y.clamp(SIDE, bottom));
        }
        if !moved {
            return;
        }
    }
}

/// How early an agent's name takes its place, lowest first.
fn turn(dot: &Dot, f: &Frame) -> u8 {
    let is = |key: Option<&str>| key == Some(dot.key.as_str());
    match dot.state {
        _ if is(f.open) => 0,
        _ if is(f.hovered) => 1,
        _ if dot.asks => 2,
        "blocked" => 3,
        "parked" => 4,
        _ if dot.lead => 5,
        "writing" => 6,
        _ => 7,
    }
}

/// Place the names: `fixed` ones a view put itself, hubs, epics where there
/// is room, then agents by [`turn`]. A name goes below its dot, else above,
/// else it hides.
pub(super) fn name_all(
    scene: &mut Scene,
    agents: &[MapAgent],
    fixed: Vec<Label>,
    hub_names: Vec<String>,
    epic_names: Vec<(String, Pt)>,
    f: &Frame,
) {
    let solid: Vec<(Pt, f32)> = scene
        .dots
        .iter()
        .map(|d| (d.at, d.r + 1.0))
        .chain(scene.hubs.iter().map(|h| (h.at, h.r + 1.0)))
        .collect();
    let mut names = Names {
        f,
        solid,
        placed: fixed,
    };
    let hubs: Vec<(Pt, f32)> = scene.hubs.iter().map(|h| (h.at, h.r)).collect();
    for (name, (at, r)) in hub_names.iter().zip(hubs) {
        names.put(name, LabelKind::Hub, at, r, true);
    }
    if f.w >= WIDE {
        for (name, at) in &epic_names {
            names.put(name, LabelKind::Epic, *at, 5.0, false);
        }
    }
    let mut order: Vec<(u8, usize, &Dot)> = scene
        .dots
        .iter()
        .enumerate()
        .map(|(i, d)| (turn(d, f), i, d))
        .collect();
    order.sort_by_key(|(turn, i, _)| (*turn, *i));
    let mut hidden = 0;
    for (turn, i, dot) in order {
        let r = match turn {
            0 => OPEN_RING,
            _ if dot.lead => LEAD_RING,
            _ => dot.r,
        };
        let name = agents.get(i).map_or("", |a| a.name.as_str());
        if !names.put(name, LabelKind::Agent(i), dot.at, r, turn < 2) {
            hidden += 1;
        }
    }
    scene.hidden = hidden;
    scene.labels = names.placed;
}

/// The names placed so far, and what a name must keep off.
struct Names<'a> {
    f: &'a Frame<'a>,
    solid: Vec<(Pt, f32)>,
    placed: Vec<Label>,
}

impl Names<'_> {
    /// Place one name. `must` lets it cover a dot when both sides are
    /// taken, because the user asked for this one. It never covers a name.
    fn put(&mut self, name: &str, kind: LabelKind, at: Pt, r: f32, must: bool) -> bool {
        let text = ui::cut_words(name, NAME_CELLS);
        let (cell, h) = match kind {
            // The system font at 14 pt runs wider than a mono cell.
            LabelKind::Hub => (self.f.adv * 1.2, HUB_H),
            LabelKind::Epic | LabelKind::Agent(_) => (self.f.adv, NAME_H),
        };
        let w = text.chars().count() as f32 * cell;
        let x = (at.x - w / 2.0).min(self.f.w - 4.0 - w).max(4.0);
        let side = |y: f32| Label {
            text: text.clone(),
            x,
            y,
            w,
            h,
            kind,
        };
        let sides = [side(at.y + r + 4.0), side(at.y - r - 4.0 - h)];
        let free = |l: &&Label, over_dots: bool| {
            l.y >= 0.0
                && l.y + l.h <= self.f.h
                && l.x + l.w <= self.f.w
                && !self.placed.iter().any(|p| p.touches(l))
                && (over_dots
                    || !self
                        .solid
                        .iter()
                        .any(|(c, r)| *c != at && l.touches_circle(*c, *r)))
        };
        let spot = sides
            .iter()
            .find(|l| free(l, false))
            .or_else(|| sides.iter().find(|l| must && free(l, true)))
            .cloned();
        match spot {
            Some(label) => {
                self.placed.push(label);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hq_page::views;

    /// `n` agents over five projects of falling size, two epics and three
    /// machines, with every state in the mix.
    fn fleet(n: usize) -> Vec<MapAgent> {
        let states = ["writing", "writing", "parked", "quiet", "blocked"];
        (0..n)
            .map(|i| MapAgent {
                key: format!("local/{i:03}"),
                name: format!("builder number {i}"),
                state: states.get(i % 5).copied().unwrap_or("quiet"),
                project: [
                    "shop",
                    "shop",
                    "payments",
                    "docs",
                    "shop",
                    "site",
                    "a-long-project-name",
                ]
                .get(i % 7)
                .unwrap_or(&"shop")
                .to_string(),
                epic: i.is_multiple_of(3).then(|| format!("Epic {}", i % 2)),
                machine: i % 3,
                lead: i.is_multiple_of(9),
                asks: i % 11 == 1,
                started_at: Some(format!("2026-12-{:02}T00:00:00Z", 1 + i % 28)),
            })
            .collect()
    }

    fn frame(w: f32, h: f32) -> Frame<'static> {
        Frame {
            w,
            h,
            adv: 7.3,
            open: None,
            hovered: None,
        }
    }

    fn scenes(agents: &[MapAgent], f: &Frame) -> [(&'static str, Scene); 3] {
        let hosts: Vec<String> = ["demo-host", "studio", "attic"].map(String::from).to_vec();
        [
            ("projects", projects(agents, f)),
            ("machines", views::machines(agents, &hosts, f)),
            ("subway", views::subway(agents, &hosts, f)),
        ]
    }

    #[test]
    fn every_agent_count_fits_every_width() {
        for n in [0, 2, 10, 40] {
            for (w, h) in [(1040.0, 440.0), (680.0, 440.0), (440.0, 330.0)] {
                let agents = fleet(n);
                for (view, s) in scenes(&agents, &frame(w, h)) {
                    let at = format!("{view}, {n} agents at {w}");
                    assert_eq!(s.dots.len(), n, "{at}");
                    for d in &s.dots {
                        let r = OPEN_RING;
                        assert!(
                            d.at.x >= r && d.at.x <= w - r && d.at.y >= r && d.at.y <= h - r,
                            "{at}: {} is outside at {:?}",
                            d.key,
                            d.at
                        );
                    }
                    for l in &s.labels {
                        assert!(
                            l.x >= 0.0 && l.y >= 0.0 && l.x + l.w <= w && l.y + l.h <= h,
                            "{at}: {l:?} is outside"
                        );
                    }
                    for (i, a) in s.dots.iter().enumerate() {
                        for b in s.dots.iter().skip(i + 1) {
                            assert!(a.at.to(b.at) >= MIN_GAP, "{at}: {} meets {}", a.key, b.key);
                        }
                    }
                    for (i, a) in s.labels.iter().enumerate() {
                        for b in s.labels.iter().skip(i + 1) {
                            assert!(!a.touches(b), "{at}: {} covers {}", a.text, b.text);
                        }
                    }
                    let named = s
                        .labels
                        .iter()
                        .filter(|l| matches!(l.kind, LabelKind::Agent(_)))
                        .count();
                    assert_eq!(named + s.hidden, n, "{at}: each name shows or is counted");
                }
            }
        }
    }

    #[test]
    fn a_new_state_moves_nothing_and_a_point_finds_its_agent() {
        let f = frame(1040.0, 440.0);
        let agents = fleet(10);
        let mut later = agents.clone();
        for a in &mut later {
            a.state = "quiet";
            a.asks = !a.asks;
        }
        for ((_, before), (_, after)) in scenes(&agents, &f).iter().zip(&scenes(&later, &f)) {
            let at = |s: &Scene| s.dots.iter().map(|d| d.at).collect::<Vec<_>>();
            assert_eq!(at(before), at(after));
        }

        let mut s = projects(&agents, &f);
        s.origin = Pt::new(320.0, 90.0);
        let window = |x: f32, y: f32| Pt::new(x + 320.0, y + 90.0);
        let dot = s.dots.first().cloned().unwrap();
        assert_eq!(
            s.pick(window(dot.at.x + 3.0, dot.at.y)),
            Some(dot.key.as_str())
        );
        let name = s
            .labels
            .iter()
            .find(|l| l.kind == LabelKind::Agent(0))
            .cloned()
            .unwrap();
        let end = window(name.x + 2.0, name.y + name.h / 2.0);
        assert_eq!(s.pick(end), Some(dot.key.as_str()));
        assert_eq!(s.pick(window(1.0, 1.0)), None);
    }
}
