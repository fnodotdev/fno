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
/// The angle between two agents of one epic, and the widest between others.
const SIBLINGS: f32 = 1.1;
const APART: f32 = 2.2;
/// How many ways round a cluster is tried in its cell.
const TURNS: usize = 12;
/// The space between two cells.
const CELL_GAP: f32 = 8.0;
/// A cluster grows by at most this, each way.
const GROW: f32 = 1.6;
/// Under this scale a cluster gives up the room its names want.
const NAMES_FIT: f32 = 0.55;
/// The room a writing agent's glow takes around its dot, and what a dot
/// takes above and below with a ring and a name.
const AURA: f32 = 24.0;
const ABOVE: f32 = 30.0;
const BELOW: f32 = 32.0;
/// A project hub's glow, in a wide map and a narrow one.
const HUB_GLOW_R: f32 = 58.0;
const HUB_GLOW_NARROW_R: f32 = 36.0;
/// The cells an agent, project or machine name shows.
const NAME_CELLS: usize = 18;
const FULL_TURN: f32 = std::f32::consts::TAU;

/// The radius of a project hub's glow in a map this wide.
pub(crate) fn hub_glow(w: f32) -> f32 {
    if w >= WIDE {
        HUB_GLOW_R
    } else {
        HUB_GLOW_NARROW_R
    }
}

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

impl Link {
    fn at(&self, t: f32) -> Pt {
        let u = 1.0 - t;
        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        Pt::new(
            a * self.from.x + b * self.a.x + c * self.b.x + d * self.to.x,
            a * self.from.y + b * self.a.y + c * self.b.y + d * self.to.y,
        )
    }

    /// Whether the curve runs through a box, with a little room around it.
    fn crosses(&self, area: Area) -> bool {
        const STEPS: usize = 24;
        let area = area.grown(self.clear());
        // The curve stays inside the box its four points span.
        let xs = [self.from.x, self.a.x, self.b.x, self.to.x];
        let ys = [self.from.y, self.a.y, self.b.y, self.to.y];
        let least = |v: [f32; 4]| v.into_iter().fold(f32::MAX, f32::min);
        let most = |v: [f32; 4]| v.into_iter().fold(f32::MIN, f32::max);
        if most(xs) < area.x
            || least(xs) > area.x + area.w
            || most(ys) < area.y
            || least(ys) > area.y + area.h
        {
            return false;
        }
        (0..STEPS).any(|i| {
            let step = |i: usize| self.at(i as f32 / STEPS as f32);
            area.meets(step(i), step(i + 1))
        })
    }

    /// The room a line keeps from a name.
    fn clear(&self) -> f32 {
        2.0 + self.width / 2.0
    }

    /// The part of the curve between two of its points.
    fn part(&self, from: f32, to: f32) -> Link {
        let slope = |t: f32| {
            let u = 1.0 - t;
            let one = |p: f32, a: f32, b: f32, q: f32| {
                3.0 * (u * u * (a - p) + 2.0 * u * t * (b - a) + t * t * (q - b))
            };
            Pt::new(
                one(self.from.x, self.a.x, self.b.x, self.to.x),
                one(self.from.y, self.a.y, self.b.y, self.to.y),
            )
        };
        let (start, end, k) = (self.at(from), self.at(to), (to - from) / 3.0);
        let (out, back) = (slope(from), slope(to));
        Link {
            from: start,
            a: Pt::new(start.x + out.x * k, start.y + out.y * k),
            b: Pt::new(end.x - back.x * k, end.y - back.y * k),
            to: end,
            ..*self
        }
    }

    /// The curve with a break at each name it would run through.
    fn broken(self, names: &[Area]) -> Vec<Link> {
        const STEPS: usize = 64;
        if !names.iter().any(|n| self.crosses(*n)) {
            return vec![self];
        }
        let under = |i: usize| {
            let at = self.at(i as f32 / STEPS as f32);
            names.iter().any(|n| n.grown(self.clear()).holds(at))
        };
        let mut out = Vec::new();
        let mut start = None;
        for i in 0..=STEPS {
            let hidden = under(i);
            if !hidden && start.is_none() {
                start = Some(i);
            }
            let end = if hidden { i.saturating_sub(1) } else { i };
            if let Some(from) = start.filter(|_| hidden || i == STEPS) {
                if end > from {
                    let t = |i: usize| i as f32 / STEPS as f32;
                    out.push(self.part(t(from), t(end)));
                }
                start = None;
            }
        }
        out
    }
}

/// A box, in the scene's own points.
#[derive(Debug, Clone, Copy)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Area {
    fn grown(self, by: f32) -> Area {
        Area {
            x: self.x - by,
            y: self.y - by,
            w: self.w + 2.0 * by,
            h: self.h + 2.0 * by,
        }
    }

    fn holds(self, at: Pt) -> bool {
        at.x >= self.x && at.x <= self.x + self.w && at.y >= self.y && at.y <= self.y + self.h
    }

    /// Whether a straight line from `p` to `q` reaches into the box.
    fn meets(self, p: Pt, q: Pt) -> bool {
        let (mut enter, mut leave) = (0.0f32, 1.0f32);
        for (from, step, low, high) in [
            (p.x, q.x - p.x, self.x, self.x + self.w),
            (p.y, q.y - p.y, self.y, self.y + self.h),
        ] {
            if step.abs() < 1e-6 {
                if from < low || from > high {
                    return false;
                }
                continue;
            }
            let (a, b) = ((low - from) / step, (high - from) / step);
            enter = enter.max(a.min(b));
            leave = leave.min(a.max(b));
        }
        enter <= leave
    }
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
    fn area(&self) -> Area {
        Area {
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
        }
    }

    /// Whether two names overlap, or read as one because no cell of `gap`
    /// is between them.
    fn joins(&self, other: &Label, gap: f32) -> bool {
        self.x < other.x + other.w + gap
            && other.x < self.x + self.w + gap
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    pub(super) fn touches(&self, other: &Label) -> bool {
        self.joins(other, 0.0)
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
    /// The center's own radius in a cluster of this scale.
    fn core(&self, scale: f32) -> f32 {
        match self.kind {
            HubKind::Machine(_) => (30.0 * scale).clamp(14.0, 40.0),
            HubKind::Project | HubKind::Epic => 5.0,
        }
    }

    /// The room the center takes on every side: a glow, or a machine's ring.
    fn reach(&self, f: &Frame) -> f32 {
        match self.kind {
            HubKind::Machine(_) => 44.0,
            HubKind::Project | HubKind::Epic => hub_glow(f.w),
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
        ..Scene::default()
    };
    if groups.is_empty() {
        return scene;
    }
    let placed = place(agents, groups, f, with_epics);
    scene.hubs = groups
        .iter()
        .zip(placed.hubs.iter().zip(&placed.cores))
        .map(|(g, (at, r))| Hub {
            at: *at,
            r: *r,
            kind: g.kind,
        })
        .collect();
    let mut at = placed.dots;
    settle(&mut at, &scene.hubs, f, AURA);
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
    /// The centers' own radii.
    cores: Vec<f32>,
    /// By agent index.
    dots: Vec<Pt>,
}

/// Agents on rings around the center, by the epic of each, in order. Agents
/// of one epic are neighbors, so the lines to them never pass the center.
fn rings(epics: &[Option<&str>], turn: f32) -> Vec<Pt> {
    let n = epics.len();
    let on = |angle: f32, r: f32| {
        let angle = turn + angle;
        Pt::new(angle.sin() * r, -angle.cos() * r)
    };
    let room = |r: f32| (FULL_TURN * r / ARC) as usize;
    if n <= room(RING) {
        let joined: Vec<bool> = epics
            .iter()
            .zip(epics.iter().skip(1))
            .map(|(a, b)| a.is_some() && a == b)
            .collect();
        let siblings = joined.iter().filter(|j| **j).count();
        let runs = (n - siblings).max(1) as f32;
        let near = (FULL_TURN / n.max(1) as f32).min(SIBLINGS);
        let far = ((FULL_TURN - siblings as f32 * near) / runs).min(APART);
        let mut angles = vec![0.0f32];
        let mut angle = 0.0f32;
        for joined in joined {
            angle += if joined { near } else { far };
            angles.push(angle);
        }
        // `turn` points at the middle of the agents.
        return angles
            .into_iter()
            .take(n)
            .map(|a| on(a - angle / 2.0, RING))
            .collect();
    }
    // More rings: the agents take the seats by angle, across the rings.
    let mut seats: Vec<(f32, f32)> = Vec::with_capacity(n);
    let (mut r, mut ring) = (RING, 0.0f32);
    while seats.len() < n {
        let here = room(r).min(n - seats.len());
        for k in 0..here {
            let angle = ring * 0.45 + (k as f32 + 0.5) / here as f32 * FULL_TURN;
            seats.push((angle.rem_euclid(FULL_TURN), r));
        }
        r += RING_STEP;
        ring += 1.0;
    }
    seats.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    seats.into_iter().map(|(angle, r)| on(angle, r)).collect()
}

/// One cluster around its own center, unscaled.
struct Cluster<'a> {
    around: Vec<Pt>,
    /// Half the width of each agent's name.
    halves: &'a [f32],
    /// The room the center takes on every side.
    reach: f32,
}

/// How far a cluster is stretched each way, and whether that leaves room for
/// its names.
#[derive(Clone, Copy, Default)]
struct Fit {
    x: f32,
    y: f32,
    names: bool,
}

impl Cluster<'_> {
    /// The left and right edge at a scale, glows and names counted.
    fn across(&self, scale: f32, names: bool) -> (f32, f32) {
        self.around.iter().zip(self.halves).fold(
            (-self.reach, self.reach),
            |(left, right), (p, half)| {
                let half = if names { half.max(AURA) } else { AURA };
                let x = p.x * scale;
                (left.min(x - half), right.max(x + half))
            },
        )
    }

    /// The top and bottom edge at a scale.
    fn down(&self, scale: f32) -> (f32, f32) {
        self.around
            .iter()
            .fold((-self.reach, self.reach), |(top, bottom), p| {
                let y = p.y * scale;
                (top.min(y - ABOVE), bottom.max(y + BELOW))
            })
    }

    /// The largest stretch that keeps the cluster in a cell.
    fn fit(&self, w: f32, h: f32) -> Fit {
        let named = largest(|k| self.across(k, true), w);
        let names = named >= NAMES_FIT;
        let x = if names {
            named
        } else {
            largest(|k| self.across(k, false), w)
        };
        let y = largest(|k| self.down(k), h);
        Fit {
            x: x.min(y * 1.8),
            y: y.min(x * 1.5),
            names,
        }
    }
}

/// The largest scale at which the edges are no farther apart than `room`.
fn largest(edges: impl Fn(f32) -> (f32, f32), room: f32) -> f32 {
    let fits = |k: f32| {
        let (low, high) = edges(k);
        high - low <= room
    };
    if fits(GROW) {
        return GROW;
    }
    let (mut low, mut high) = (0.0f32, GROW);
    for _ in 0..14 {
        let middle = (low + high) / 2.0;
        if fits(middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    low
}

/// Split the box into one cell a cluster, by weight. Each cut goes across
/// the longer side, where the two halves weigh closest to the same.
fn cells(order: &[(usize, f32)], area: Area, out: &mut Vec<(usize, Area)>) {
    let [(first, _), rest @ ..] = order else {
        return;
    };
    if rest.is_empty() {
        out.push((*first, area));
        return;
    }
    let total: f32 = order.iter().map(|(_, w)| w).sum();
    let (mut at, mut share, mut off, mut sum) = (1, 0.5f32, f32::MAX, 0.0f32);
    for (i, (_, weight)) in order.iter().enumerate().take(order.len() - 1) {
        sum += weight;
        if (total - 2.0 * sum).abs() < off - 0.001 {
            off = (total - 2.0 * sum).abs();
            (at, share) = (i + 1, sum / total);
        }
    }
    let (mut a, mut b) = (area, area);
    if area.w >= area.h * 1.1 {
        a.w *= share;
        b.x += a.w;
        b.w -= a.w;
    } else {
        a.h *= share;
        b.y += a.h;
        b.h -= a.h;
    }
    let (left, right) = order.split_at(at);
    cells(left, a, out);
    cells(right, b, out);
}

/// The epic of each member, where the view shows epics.
fn epics<'a>(agents: &'a [MapAgent], g: &Group, shown: bool) -> Vec<Option<&'a str>> {
    let members = g.members.iter().filter_map(|i| agents.get(*i));
    members
        .map(|a| a.epic.as_deref().filter(|_| shown))
        .collect()
}

/// Half the width of each member's name.
fn halves(agents: &[MapAgent], g: &Group, adv: f32) -> Vec<f32> {
    let members = g.members.iter().filter_map(|i| agents.get(*i));
    members.map(|a| name_width(&a.name, adv) / 2.0).collect()
}

/// Each cluster in the middle of its own cell, turned the way that lets it
/// grow most and leaves its center's name a side with no line.
fn place(agents: &[MapAgent], groups: &[Group], f: &Frame, with_epics: bool) -> Placement {
    let mut order: Vec<(usize, f32)> = groups
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let halves = halves(agents, g, f.adv);
            let cluster = Cluster {
                around: rings(&epics(agents, g, with_epics), 0.8),
                halves: &halves,
                reach: g.reach(f),
            };
            let ((left, right), (top, bottom)) = (cluster.across(1.0, true), cluster.down(1.0));
            (i, (right - left) * (bottom - top))
        })
        .collect();
    let size = |i: usize| groups.get(i).map_or(0, |g| g.members.len());
    order.sort_by_key(|(i, _)| (std::cmp::Reverse(size(*i)), *i));
    let whole = Area {
        x: SIDE,
        y: SIDE,
        w: (f.w - 2.0 * SIDE).max(1.0),
        h: (f.h - 2.0 * SIDE).max(1.0),
    };
    let mut areas = Vec::with_capacity(groups.len());
    cells(&order, whole, &mut areas);
    let mut out = Placement {
        hubs: vec![Pt::default(); groups.len()],
        cores: vec![0.0; groups.len()],
        dots: vec![Pt::default(); agents.len()],
    };
    for (i, area) in areas {
        let Some(g) = groups.get(i) else { continue };
        let (epics, halves) = (epics(agents, g, with_epics), halves(agents, g, f.adv));
        let (cluster, fit) = turned(g, &epics, &halves, area, f);
        let (left, right) = cluster.across(fit.x, fit.names);
        let (top, bottom) = cluster.down(fit.y);
        let hub = Pt::new(
            area.x + (area.w - left - right) / 2.0,
            area.y + (area.h - top - bottom) / 2.0,
        );
        if let (Some(at), Some(core)) = (out.hubs.get_mut(i), out.cores.get_mut(i)) {
            *at = hub;
            *core = g.core(fit.x.min(fit.y));
        }
        for (agent, p) in g.members.iter().zip(&cluster.around) {
            if let Some(at) = out.dots.get_mut(*agent) {
                *at = Pt::new(hub.x + p.x * fit.x, hub.y + p.y * fit.y);
            }
        }
    }
    out
}

/// The best way round for one cluster in its cell.
fn turned<'a>(
    g: &Group,
    epics: &[Option<&str>],
    halves: &'a [f32],
    area: Area,
    f: &Frame,
) -> (Cluster<'a>, Fit) {
    let try_turn = |turn: f32| {
        let cluster = Cluster {
            around: rings(epics, turn),
            halves,
            reach: g.reach(f),
        };
        let fit = cluster.fit(area.w - CELL_GAP, area.h - CELL_GAP);
        let r = g.core(fit.x.min(fit.y));
        let w = hub_name_width(&g.name, f.adv);
        let free = |y: f32| {
            let name = Area {
                x: -w / 2.0,
                y,
                w,
                h: HUB_H,
            };
            !cluster.around.iter().any(|p| {
                let to = Pt::new(p.x * fit.x, p.y * fit.y);
                bent(Pt::default(), to, 0.0, 1.3).crosses(name)
            })
        };
        let worth = if free(r + 4.0) {
            1.0
        } else if free(-r - 4.0 - HUB_H) {
            0.93
        } else {
            0.75
        };
        (fit.x.min(fit.y) * worth, cluster, fit)
    };
    const FIRST: f32 = 0.26;
    let mut best = try_turn(FIRST);
    for k in 1..TURNS {
        let next = try_turn(FIRST + k as f32 * FULL_TURN / TURNS as f32);
        if next.0 > best.0 + 0.001 {
            best = next;
        }
    }
    (best.1, best.2)
}

/// How wide an agent's or an epic's name paints.
fn name_width(name: &str, adv: f32) -> f32 {
    ui::cut_words(name, NAME_CELLS).chars().count() as f32 * adv
}

/// The same for a project or a machine: the system font at 14 pt runs wider
/// than a mono cell.
fn hub_name_width(name: &str, adv: f32) -> f32 {
    name_width(name, adv * 1.2)
}

/// Push dots apart until each has its own room, and off the hubs. A fleet
/// that fits at its scale leaves here untouched. Every dot keeps `room` more
/// than the map's own clear space from the edge.
pub(super) fn settle(at: &mut [Pt], hubs: &[Hub], f: &Frame, room: f32) {
    let near = SIDE + room;
    let right = (f.w - near).max(near);
    let bottom = (f.h - SIDE - room.max(NAME_H)).max(near);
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
            *p = Pt::new(p.x.clamp(near, right), p.y.clamp(near, bottom));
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
/// is room, then agents by [`turn`]. A name takes the first free side with no
/// line: below, above, right, left. An agent's name can also lie on a line,
/// below or above; with no side free it hides. A line breaks at the name of a
/// project or a machine that it cannot miss.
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
        links: &scene.links,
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
    let placed = names.placed;
    let hubs: Vec<Area> = placed
        .iter()
        .filter(|l| l.kind == LabelKind::Hub)
        .map(Label::area)
        .collect();
    scene.links = std::mem::take(&mut scene.links)
        .into_iter()
        .flat_map(|link| link.broken(&hubs))
        .collect();
    scene.hidden = hidden;
    scene.labels = placed;
}

/// The names placed so far, and what a name must keep off.
struct Names<'a> {
    f: &'a Frame<'a>,
    solid: Vec<(Pt, f32)>,
    links: &'a [Link],
    placed: Vec<Label>,
}

impl Names<'_> {
    /// Place one name. `must` lets it cover a dot when both sides are
    /// taken, because the user asked for this one. It never covers a name.
    fn put(&mut self, name: &str, kind: LabelKind, at: Pt, r: f32, must: bool) -> bool {
        let text = ui::cut_words(name, NAME_CELLS);
        let (w, h) = match kind {
            LabelKind::Hub => (hub_name_width(name, self.f.adv), HUB_H),
            LabelKind::Epic | LabelKind::Agent(_) => (name_width(name, self.f.adv), NAME_H),
        };
        let (right, bottom) = (self.f.w - SIDE, self.f.h - SIDE);
        let middle = (at.x - w / 2.0).min(right - w).max(SIDE);
        let side = |x: f32, y: f32| Label {
            text: text.clone(),
            x,
            y,
            w,
            h,
            kind,
        };
        let below = side(middle, at.y + r + 4.0);
        let above = side(middle, at.y - r - 4.0 - h);
        // A machine's ring is large enough to own a name a step away, over
        // the line that arrives beside it.
        let higher = side(middle, above.y - h);
        let step = (matches!(kind, LabelKind::Hub) && r > LEAD_R).then_some(&higher);
        let beside = [
            side(at.x + r + 6.0, at.y - h / 2.0),
            side(at.x - r - 6.0 - w, at.y - h / 2.0),
        ];
        let free = |l: &Label, over_dots: bool| {
            l.x >= SIDE - 0.01
                && l.y >= SIDE - 0.01
                && l.x + l.w <= right + 0.01
                && l.y + l.h <= bottom + 0.01
                && !self.placed.iter().any(|p| p.joins(l, self.f.adv))
                && (over_dots
                    || !self
                        .solid
                        .iter()
                        .any(|(c, r)| *c != at && l.touches_circle(*c, *r)))
        };
        let lines = |l: &Label| self.links.iter().filter(|k| k.crosses(l.area())).count();
        let agent = matches!(kind, LabelKind::Agent(_));
        // The first of the sides with the fewest lines. An agent's name goes
        // beside its dot only where no line runs.
        let pick = |over_dots: bool| {
            let stacked = [&below, &above].into_iter().map(|l| (l, false));
            let sides = stacked
                .chain(beside.iter().map(|l| (l, agent)))
                .chain(step.map(|l| (l, false)));
            sides
                .filter(|(l, _)| free(l, over_dots))
                .map(|(l, bare)| (lines(l), bare, l))
                .filter(|(lines, bare, _)| *lines == 0 || !bare)
                .min_by_key(|(lines, _, _)| if agent { (*lines).min(1) } else { *lines })
                .map(|(_, _, l)| l.clone())
        };
        let spot = pick(false).or_else(|| if must { pick(true) } else { None });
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
    use std::collections::BTreeSet;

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

    /// Around its project's hub, an epic's agents have no other agent between
    /// them, so the lines to them stay on one side.
    fn epics_stay_together(agents: &[MapAgent], s: &Scene, at: &str) {
        let projects: BTreeSet<&str> = agents.iter().map(|a| a.project.as_str()).collect();
        for (project, hub) in projects.into_iter().zip(&s.hubs) {
            let mut around: Vec<(f32, Option<&str>)> = agents
                .iter()
                .zip(&s.dots)
                .filter(|(a, _)| a.project == project)
                .map(|(a, d)| {
                    let angle = (d.at.y - hub.at.y).atan2(d.at.x - hub.at.x);
                    (angle, a.epic.as_deref())
                })
                .collect();
            around.sort_by(|a, b| a.0.total_cmp(&b.0));
            let before = around.iter().cycle().skip(around.len().max(1) - 1);
            let starts: Vec<&str> = around
                .iter()
                .zip(before)
                .filter(|(now, before)| now.1 != before.1)
                .filter_map(|(now, _)| now.1)
                .collect();
            let epics: BTreeSet<&&str> = starts.iter().collect();
            assert_eq!(
                epics.len(),
                starts.len(),
                "{at}: an epic of {project} splits"
            );
        }
    }

    #[test]
    fn every_agent_count_fits_every_width() {
        for n in [0, 2, 10, 40] {
            for (w, h) in [(1040.0, 440.0), (680.0, 440.0), (440.0, 330.0)] {
                let agents = fleet(n);
                for (view, s) in scenes(&agents, &frame(w, h)) {
                    let at = format!("{view}, {n} agents at {w}");
                    assert_eq!(s.dots.len(), n, "{at}");
                    let runs_through = |name: Area| {
                        let mut steps = s.links.iter().flat_map(|k| {
                            (0..24)
                                .map(move |i| (k.at(i as f32 / 24.0), k.at((i + 1) as f32 / 24.0)))
                        });
                        steps.any(|(p, q)| name.meets(p, q))
                    };
                    for l in s.labels.iter().filter(|l| l.kind == LabelKind::Hub) {
                        assert!(!runs_through(l.area()), "{at}: a line crosses {}", l.text);
                    }
                    let inside = |p: Pt, room: f32| {
                        let near = SIDE + room - 0.1;
                        p.x >= near && p.x <= w - near && p.y >= near && p.y <= h - near
                    };
                    if view != "subway" {
                        for d in &s.dots {
                            assert!(inside(d.at, AURA), "{at}: the glow of {} is cut", d.key);
                        }
                    }
                    for hub in s.hubs.iter().filter(|h| h.kind == HubKind::Project) {
                        assert!(inside(hub.at, hub_glow(w)), "{at}: a hub's glow is cut");
                    }
                    if view == "projects" {
                        epics_stay_together(&agents, &s, &at);
                    }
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
                            l.x >= SIDE - 0.1
                                && l.y >= SIDE - 0.1
                                && l.x + l.w <= w - SIDE + 0.1
                                && l.y + l.h <= h - SIDE + 0.1,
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
                            assert!(!a.joins(b, 7.2), "{at}: {} meets {}", a.text, b.text);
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
