//! The sideline agents view's group-by axes (workspace / team / cwd /
//! status / harness) and the manual-reorder editor behind the Manual sort column.
//! Split from client.rs under the file-budget gate; everything here reaches
//! the client's private items through `super::*`.

use super::*;

/// The team a row renders under: the row itself when teamed, else the first
/// teamed ancestor on its lineage (the same walk [`View::lead_label`]
/// runs). `None` = no teamed ancestor: the `~ unteamed` band.
pub(super) fn team_lead<'a>(view: &'a View, a: &'a AgentRow) -> Option<&'a AgentRow> {
    if a.role_level.is_some() {
        return Some(a);
    }
    let mut parent = lineage_parent(a);
    let mut steps = 0;
    while let Some(pid) = parent {
        if steps >= view.layout.agents.len() {
            return None;
        }
        let row = view
            .layout
            .agents
            .iter()
            .find(|r| r.harness_session_id.as_deref() == Some(pid))?;
        if row.role_level.is_some() {
            return Some(row);
        }
        parent = lineage_parent(row);
        steps += 1;
    }
    None
}

/// The lead's name: the label a team band and a row-1 lead tag render.
pub(super) fn team_lead_name(view: &View, a: &AgentRow) -> Option<String> {
    team_lead(view, a).map(|lead| lead.name.clone())
}

/// The key a Team row buckets on: its lead's row id, so two leads sharing a
/// name stay two bands. No lead reads the `~ unteamed` label.
fn band_key(view: &View, a: &AgentRow) -> String {
    team_lead(view, a).map_or_else(|| "~ unteamed".into(), AgentRow::row_id)
}

/// The bucket key a row lands in on the active axis, shared by the row
/// builder and the reorder guard so the two cannot disagree about membership.
/// Only the Team axis keys on something other than its label.
fn group_key_of(view: &View, a: &AgentRow) -> String {
    match view.agent_group {
        AgentGroup::Workspace => view
            .layout
            .squads
            .iter()
            .find(|s| a.squad == Some(s.id))
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "~ elsewhere".into()),
        AgentGroup::Team => band_key(view, a),
        AgentGroup::Cwd | AgentGroup::Harness => keyed_label(view, a),
        AgentGroup::Flat => String::new(),
        AgentGroup::Status => match agent_lattice_state(a) {
            LatticeState::Blocked | LatticeState::DoneUnseen => "Needs input".into(),
            LatticeState::Working | LatticeState::Unmeasured | LatticeState::Empty => {
                "Working".into()
            }
            LatticeState::Idle | LatticeState::Exited => "Completed".into(),
        },
    }
}

/// The band a row joins on an axis whose bands are named by a row field.
fn keyed_label(view: &View, a: &AgentRow) -> String {
    match view.agent_group {
        AgentGroup::Team => team_lead_name(view, a).unwrap_or_else(|| "~ unteamed".into()),
        // A linked worktree's folder name is per-session noise: the repo it
        // belongs to is the band, so worktree sessions share their project's.
        AgentGroup::Cwd => a
            .project_root
            .as_deref()
            .and_then(|root| root.trim_end_matches('/').rsplit('/').next())
            .filter(|base| !base.is_empty())
            .map(str::to_string)
            .or_else(|| a.cwd_base.clone())
            .unwrap_or_else(|| "(no cwd)".into()),
        _ => a.harness.clone().unwrap_or_else(|| "(no harness)".into()),
    }
}

/// What a harness band spent: its rows' session cost and tokens summed, or
/// `None` off the harness axis or when no row in the band carries a figure.
pub(super) fn band_spend(view: &View, label: &str) -> Option<String> {
    if view.agent_group != AgentGroup::Harness {
        return None;
    }
    let (mut cents, mut tokens, mut seen) = (0u64, 0u64, false);
    for a in view
        .layout
        .agents
        .iter()
        .filter(|a| keyed_label(view, a) == label)
    {
        if let Some(c) = a.session_cost_cents {
            cents += c;
            seen = true;
        }
        if let Some(t) = a.session_tokens {
            tokens += t;
            seen = true;
        }
    }
    seen.then(|| {
        format!(
            "{} · {}",
            super::row_meter::cost_cell(cents),
            super::row_meter::token_cell(tokens)
        )
    })
}

/// The [`ChromeHit`] for an agent row: focus its pane, else reach a paneless
/// live row through the ONE dedicated thread pane, else resume a resumable row
/// through its harness, else say it has no pane here. Shared by a sideline
/// click ([`View::row_action`]) and the navigator's goto ([`View::nav_rows`])
/// so the two inputs resolve the same entity identically. Pure - the
/// agent's own fields decide, so no `&self` needed.
pub(super) fn agent_hit(a: &AgentRow, _active_squad: u64) -> ChromeHit {
    if let Some(remote) = &a.remote {
        return ChromeHit::OpenRemote(remote.clone());
    }
    match a.pane_id {
        Some(pid) => ChromeHit::Cmds(vec![Command::FocusPane(pid)]),
        None if !a.exited => {
            // Every paneless live row reaches a portal: Drive
            // attaches, Follow tails the transcript, Locate renders the
            // explanation screen. One command, no placement dialog - the
            // server owns the tier (the row set lives there). The command's id
            // is the attach id for a claude row and the row NAME for every
            // other harness (Follow/Locate rows carry no attach id); the
            // refusal invariant holds by construction because the
            // client never chooses between attach and focus.
            //
            ChromeHit::Cmds(vec![Command::AttachAgent {
                id: a.reach_key(),
                placement: enter_placement(),
            }])
        }
        None => {
            // A paneless row whose harness owns a resume form resumes
            // through that form: the server spawns `claude --resume <sid>` /
            // `codex resume <sid>` as a pane in the recorded cwd. The
            // operator's explicit gesture - restore never sends this.
            if a.resumable {
                ChromeHit::Cmds(vec![Command::ResumeAgent {
                    name: a.name.clone(),
                }])
            } else {
                ChromeHit::Notice(no_pane_notice(a))
            }
        }
    }
}

/// Where Enter shows a paneless row, local or far: portal 0, which is exactly
/// where the single thread pane always landed. `P` opens the next free
/// portal beside it.
pub(super) fn enter_placement() -> PanePlacement {
    PanePlacement {
        portal: Some(0),
        ..PanePlacement::default()
    }
}

/// What a click on an agent row does: send a command, or say why it sends
/// none.
pub enum RowClick {
    Send(Command),
    Notice(String),
}

/// The one command a click on an agent row sends: the sideline click's own
/// [`agent_hit`].
pub fn click_command(a: &AgentRow) -> RowClick {
    let none = || RowClick::Notice(format!("{}: no action", a.name));
    match agent_hit(a, 0) {
        ChromeHit::Cmds(cmds) => cmds.into_iter().next().map_or_else(none, RowClick::Send),
        ChromeHit::OpenRemote(remote) => RowClick::Send(Command::ReachRemote {
            remote,
            placement: enter_placement(),
        }),
        ChromeHit::Notice(notice) => RowClick::Notice(notice),
        _ => none(),
    }
}

/// One band: the key rows join it on, the label its header paints, and its
/// members. Key and label differ on the Team axis only.
type Bucket<'a> = (String, String, Vec<&'a AgentRow>);

fn push<'a>(buckets: &mut Vec<Bucket<'a>>, key: String, label: String, a: &'a AgentRow) {
    match buckets.iter_mut().find(|(k, _, _)| *k == key) {
        Some((_, _, members)) => members.push(a),
        None => buckets.push((key, label, vec![a])),
    }
}

/// The row list on a non-workspace axis: one band per bucket, agents in
/// layout order inside it. The post-pass run sort (`sort_agent_runs`) orders
/// each band's contiguous agent run by the active column, exactly as it does
/// the workspace sections.
pub(super) fn grouped_rows_with_depths(view: &View) -> (Vec<DisplayRow<'_>>, Vec<usize>) {
    let buckets: Vec<Bucket<'_>> = match view.agent_group {
        AgentGroup::Workspace => Vec::new(), // unreachable: the caller guards
        // No header to fold, so exited rows stay hidden, as a fresh band hides them.
        AgentGroup::Flat => {
            let rows: Vec<_> = (view.layout.agents.iter())
                .filter(|a| !a.exited)
                .map(DisplayRow::Agent)
                .collect();
            let depths = vec![0; rows.len()];
            return (rows, depths);
        }
        AgentGroup::Team | AgentGroup::Cwd | AgentGroup::Harness => {
            let mut buckets: Vec<Bucket<'_>> = Vec::new();
            for a in &view.layout.agents {
                push(&mut buckets, group_key_of(view, a), keyed_label(view, a), a);
            }
            buckets
        }
        AgentGroup::Status => {
            let mut needs: Vec<&AgentRow> = Vec::new();
            let mut working: Vec<&AgentRow> = Vec::new();
            let mut done: Vec<&AgentRow> = Vec::new();
            for a in &view.layout.agents {
                match agent_lattice_state(a) {
                    LatticeState::Blocked | LatticeState::DoneUnseen => needs.push(a),
                    LatticeState::Working | LatticeState::Unmeasured | LatticeState::Empty => {
                        working.push(a)
                    }
                    LatticeState::Idle | LatticeState::Exited => done.push(a),
                }
            }
            vec![
                ("Needs input".into(), "Needs input".into(), needs),
                ("Working".into(), "Working".into(), working),
                ("Completed".into(), "Completed".into(), done),
            ]
        }
    };
    emit(view, buckets)
}

fn emit<'a>(view: &'a View, buckets: Vec<Bucket<'a>>) -> (Vec<DisplayRow<'a>>, Vec<usize>) {
    let mut out: Vec<DisplayRow<'a>> = Vec::new();
    let mut depth_at: HashMap<usize, usize> = HashMap::new();
    for (_, label, members) in buckets.iter() {
        // An empty band renders nothing: a `Completed (0)` header is noise,
        // and the Status axis always builds all three buckets.
        if members.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(DisplayRow::Blank);
        }
        let key = SectionKey::Group(label.clone());
        let sview = view.section_view(&key);
        let rollup = section_rollup(members.iter().map(|a| agent_lattice_state(a)));
        out.push(DisplayRow::Header {
            label: label.clone(),
            rollup,
            key,
            view: sview,
        });
        if sview == SectionView::Collapsed {
            continue;
        }
        for a in members {
            if sview == SectionView::Expanded || !a.exited {
                depth_at.insert(out.len(), 0);
                out.push(DisplayRow::Agent(a));
            }
        }
    }
    let depths = (0..out.len())
        .map(|i| depth_at.get(&i).copied().unwrap_or(0))
        .collect();
    (out, depths)
}

/// Shift+up/down in the row selector: swap the focused agent with its
/// neighbour agent row and record the display sequence as the manual order,
/// switching the sort to Manual so the swap is visible at once. A band-edge
/// move refuses on every axis: the run sort orders inside each contiguous
/// band, so a cross-band swap would be silently undone on the next paint.
pub(super) fn reorder_agent_rows(view: &mut View, cur: usize, delta: isize) {
    // The selector cursor indexes display_rows(), the same catalog every
    // other selector command reads - painted_rows() names a different row in
    // full-screen mode, where the two catalogs diverge.
    let rows = view.display_rows();
    let held = match rows.get(cur) {
        Some(DisplayRow::Agent(a)) if a.remote.is_some() => {
            view.set_notice("reorder works on this machine's rows".into());
            return;
        }
        Some(DisplayRow::Agent(a)) => (*a).clone(),
        _ => {
            view.set_notice("shift+arrow reorders an agent row".into());
            return;
        }
    };
    let dir = delta.signum();
    let mut j = cur as isize + dir;
    let neighbor = loop {
        if j < 0 || j as usize >= rows.len() {
            view.set_notice("no agent row that way".into());
            return;
        }
        if let DisplayRow::Agent(n) = &rows[j as usize] {
            break (*n).clone();
        }
        j += dir;
    };
    // Every axis guards the band edge, workspace included: the run sort
    // orders inside each contiguous run, so a cross-band swap would persist
    // an order the paint can never show.
    if group_key_of(view, &held) != group_key_of(view, &neighbor) {
        view.set_notice("reorder stays inside one band".into());
        return;
    }
    let mut order: Vec<String> = rows
        .iter()
        .filter_map(|r| match r {
            DisplayRow::Agent(x) => Some(x.row_id()),
            _ => None,
        })
        .collect();
    // Rows are told apart by id, so a name-collision pair swaps the pair
    // under the cursor.
    let (held_id, neighbor_id) = (held.row_id(), neighbor.row_id());
    let (Some(i), Some(k)) = (
        order.iter().position(|id| *id == held_id),
        order.iter().position(|id| *id == neighbor_id),
    ) else {
        view.set_notice("row is not in the manual order yet".into());
        return;
    };
    order.swap(i, k);
    view.manual_order = order;
    view_store::save_manual_order(&view.manual_order);
    if view.agent_sort.column != AgentSortColumn::Manual {
        view.agent_sort = AgentSort {
            column: AgentSortColumn::Manual,
            direction: SortDirection::Ascending,
        };
        view_store::save_prefs(view.density, view.agent_sort);
        view.set_notice("sorted manually; shift+up/down reorders".into());
    }
}
