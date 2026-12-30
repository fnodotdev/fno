//! Where agents go in the Machines and Subway views. Both return the scene
//! the Projects view returns, so paint, taps and names are shared.

use std::collections::BTreeMap;

use super::scene::{
    clustered, dots, name_all, settle, Frame, Group, Hub, HubKind, Label, LabelKind, Link,
    MapAgent, Pt, Scene, DOT_R, HUB_H, NAME_H, SIDE, WIDE,
};

/// The step between two stops, and between two rows of one line.
const STOP: f32 = 26.0;

/// One cluster to a live machine, its agents sorted by project.
pub(crate) fn machines(agents: &[MapAgent], hosts: &[String], f: &Frame) -> Scene {
    let groups: Vec<Group> = hosts
        .iter()
        .enumerate()
        .map(|(at, name)| {
            let mut members: Vec<(&MapAgent, usize)> = agents
                .iter()
                .enumerate()
                .filter(|(_, a)| a.machine == at)
                .map(|(i, a)| (a, i))
                .collect();
            members.sort_by_key(|(a, _)| (a.project.as_str(), !a.lead, a.key.as_str()));
            Group {
                name: name.clone(),
                members: members.into_iter().map(|(_, i)| i).collect(),
                kind: HubKind::Machine(at),
            }
        })
        .collect();
    clustered(agents, &groups, f, false)
}

/// The columns of the subway map, left to right.
struct Tracks {
    /// The middle of the machine rings, and their radius.
    machine_x: f32,
    machine_r: f32,
    /// Where the straight part of every line starts and ends.
    from: f32,
    to: f32,
    /// One line's share of the height.
    lane: f32,
}

impl Tracks {
    fn new(projects: &BTreeMap<&str, Vec<usize>>, hosts: usize, f: &Frame) -> Self {
        let wide = f.w >= WIDE;
        let room = f.h - 2.0 * SIDE - NAME_H;
        let machine_r = (room / hosts.max(1) as f32 * 0.3).min(if wide { 32.0 } else { 20.0 });
        let machine_x = SIDE + machine_r + if wide { 24.0 } else { 8.0 };
        // A name sits past the end of its line, or above it where there is
        // no room beside it.
        let longest = projects.keys().map(|n| n.chars().count().min(18)).max();
        let names = longest.unwrap_or(0) as f32 * f.adv * 1.2;
        Tracks {
            machine_x,
            machine_r,
            from: machine_x + machine_r + if wide { 90.0 } else { 34.0 },
            to: f.w - SIDE - if wide { names + 12.0 } else { 0.0 },
            lane: room / projects.len().max(1) as f32,
        }
    }

    fn len(&self) -> f32 {
        (self.to - self.from - STOP).max(STOP)
    }

    /// How many rows `n` stops take.
    fn rows(&self, n: usize) -> f32 {
        (n as f32 * STOP / self.len()).ceil().max(1.0)
    }

    /// The stops of the line in lane `at`: one row while they fit, more
    /// rows when they do not. Crowded lanes start each at its own column,
    /// so stops of two lines do not meet.
    fn stops(&self, at: usize, n: usize, y: f32) -> Vec<Pt> {
        let len = self.len();
        let rows = self.rows(n) as usize;
        let columns = n.div_ceil(rows).max(1);
        let slots = (len / STOP).max(1.0) as usize;
        let shift = if self.lane < STOP {
            let free = slots.saturating_sub(columns) + 1;
            Some((at * 3 % free) as f32)
        } else {
            None
        };
        (0..n)
            .map(|i| {
                let (column, row) = ((i / rows) as f32 + 0.5, (i % rows) as f32);
                let x = match shift {
                    Some(shift) => (shift + column) * STOP,
                    None => column / columns as f32 * len,
                };
                Pt::new(self.from + x, y + (row - (rows as f32 - 1.0) / 2.0) * STOP)
            })
            .collect()
    }
}

/// Each project is a line from its machines on the left to its name on the
/// right. Agents are the stops, oldest first.
pub(crate) fn subway(agents: &[MapAgent], hosts: &[String], f: &Frame) -> Scene {
    let mut scene = Scene {
        w: f.w,
        ..Scene::default()
    };
    if agents.is_empty() {
        return scene;
    }
    let mut lines: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, a) in agents.iter().enumerate() {
        lines.entry(a.project.as_str()).or_default().push(i);
    }
    let t = Tracks::new(&lines, hosts.len(), f);
    let machine_at = |m: usize| {
        let share = (f.h - 2.0 * SIDE - NAME_H) / hosts.len().max(1) as f32;
        Pt::new(t.machine_x, SIDE + share * (m as f32 + 0.5) - 6.0)
    };
    let wide = f.w >= WIDE;
    let mut at = vec![Pt::default(); agents.len()];
    let mut ends = Vec::new();
    for (lane, (project, stops)) in lines.iter_mut().enumerate() {
        stops.sort_by_key(|i| {
            agents
                .get(*i)
                .map(|a| (a.started_at.as_deref(), a.key.as_str()))
        });
        let dip = if wide { 0.0 } else { (t.lane * 0.15).min(8.0) };
        let y = SIDE + t.lane * (lane as f32 + 0.5) + dip;
        for (i, p) in stops.iter().zip(t.stops(lane, stops.len(), y)) {
            if let Some(slot) = at.get_mut(*i) {
                *slot = p;
            }
        }
        let start = Pt::new(t.from, y);
        let end = Pt::new(t.to, y);
        let ink = [0.62, 0.50, 0.38, 0.28]
            .get(lane % 4)
            .copied()
            .unwrap_or(0.4);
        let mut from: Vec<usize> = stops
            .iter()
            .filter_map(|i| agents.get(*i).map(|a| a.machine))
            .collect();
        from.sort_unstable();
        from.dedup();
        // A line leaves at the side of its ring, clear of the name below.
        scene.links.extend(from.iter().map(|m| {
            let ring = machine_at(*m);
            curve(Pt::new(ring.x + t.machine_r, ring.y), start, ink)
        }));
        scene.links.push(curve(start, end, ink));
        // Above the topmost row of stops, where the name has no room beside.
        let rows = t.rows(stops.len());
        let above = y - (rows - 1.0) / 2.0 * STOP - DOT_R - HUB_H - 2.0;
        ends.push((project.to_string(), end, above));
    }
    scene.hubs = (0..hosts.len())
        .map(|m| Hub {
            at: machine_at(m),
            r: t.machine_r,
            kind: HubKind::Machine(m),
        })
        .collect();
    settle(&mut at, &scene.hubs, f, 0.0);
    scene.dots = dots(agents, &at);
    let fixed = line_names(&ends, wide, f);
    name_all(&mut scene, agents, fixed, hosts.to_vec(), Vec::new(), f);
    scene
}

/// The project names: past the ends of their lines, or above them in a
/// narrow box. A name with no room of its own is left out.
fn line_names(ends: &[(String, Pt, f32)], wide: bool, f: &Frame) -> Vec<Label> {
    let mut out: Vec<Label> = Vec::new();
    for (name, end, above) in ends {
        let text = crate::ui::cut_words(name, 18);
        let w = text.chars().count() as f32 * f.adv * 1.2;
        let (x, y) = if wide {
            (end.x + 10.0, end.y - HUB_H / 2.0)
        } else {
            (end.x - w, *above)
        };
        let label = Label {
            text,
            x: x.min(f.w - 4.0 - w).max(4.0),
            y: y.clamp(0.0, (f.h - HUB_H).max(0.0)),
            w,
            h: HUB_H,
            kind: LabelKind::Hub,
            on_line: false,
        };
        if !out.iter().any(|l| l.touches(&label)) {
            out.push(label);
        }
    }
    out
}

/// A line that leaves and arrives level.
fn curve(from: Pt, to: Pt, ink: f32) -> Link {
    let mid = (from.x + to.x) / 2.0;
    Link {
        from,
        a: Pt::new(mid, from.y),
        b: Pt::new(mid, to.y),
        to,
        ink,
        width: 5.0,
    }
}
