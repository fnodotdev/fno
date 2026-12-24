//! The check-in's blueprint reading: which unplanned nodes to blueprint and
//! which to route straight to target. Extracted from lead_checkin.rs under
//! the file budget's shrink rule; the beat's print block reads the JSON this
//! module returns. Each unplanned row routes through the lifecycle command
//! table (`dispatch.blueprint_floor`), so the beat's starts list can never
//! disagree with the routing the dispatch doors answer.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::lead_wake::scope_members;
use crate::state::RegistryEntry;
use crate::territory::Team;

/// The unplanned rows this team must not dispatch: node id -> the canonical
/// scope of the live team that owns it, other than this team's own. The
/// fold's owner read is the one instrument; an unread read is the caller's
/// error, never an empty map that would let another lead's node print.
pub(crate) fn other_owned_scopes(
    folded: &Result<Value, String>,
    scope: &str,
) -> Result<HashMap<String, String>, String> {
    let folded = folded.as_ref().map_err(Clone::clone)?;
    let mine = crate::territory::canonical_scope(scope);
    let scopes = folded
        .get("owned_scopes")
        .and_then(|v| v.as_object())
        .ok_or_else(|| {
            folded
                .get("fold")
                .and_then(|f| f.get("owned_reason"))
                .and_then(Value::as_str)
                .unwrap_or("the fold names no owner map")
                .to_string()
        })?;
    Ok(scopes
        .iter()
        .filter_map(|(id, sc)| {
            sc.as_str()
                .filter(|s| *s != mine)
                .map(|s| (id.clone(), s.to_string()))
        })
        .collect())
}

/// What the offer walk and the drained test read beside the board's rows.
#[derive(Default)]
pub(crate) struct OutsideView {
    /// Nodes this scope, a peer or a deeper lead holds. Never an outside offer.
    pub(crate) held: HashSet<String>,
    /// Start commands a `--pick` answer settled, while the answer still holds.
    pub(crate) answered: HashSet<String>,
}

/// The nodes no outside offer may name. Ownership asks who leads a node
/// closely: one that only a higher lead's wider scope holds is open, or the
/// top scope would hide every node from every lead below it. An unread level
/// opens nothing.
pub(crate) fn held_near(
    folded: Option<&Value>,
    level: Option<i64>,
    teams: &[Team],
) -> HashSet<String> {
    let fold: SeatFold = folded
        .and_then(|f| serde_json::from_value(f.clone()).ok())
        .unwrap_or_default();
    let above: HashSet<&str> = teams
        .iter()
        .filter(|t| level.is_some_and(|mine| i64::from(t.level) < mine))
        .map(|t| t.scope.as_str())
        .collect();
    fold.owned_scopes
        .into_iter()
        .filter(|(_, scope)| !scope.as_str().is_some_and(|s| above.contains(s)))
        .map(|(id, _)| id)
        .collect()
}

/// The default blueprint-subagent ceiling when no provider budget applies
/// (no new config key: a registry row is barred, so the default is a named
/// Rust constant). Two per lead with one always running: law d-c100e5ec.
pub(crate) const DEFAULT_BLUEPRINT_CEILING: usize = 2;

/// One seat: a leadless epic's scope id and the dispatchable rows riding it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct SeatScope {
    pub(crate) scope: String,
    pub(crate) children: Vec<String>,
}

/// The check-in row shapes the seat walk reads, typed once at the read.
#[derive(Deserialize, Default)]
#[serde(default)]
struct SeatEntry {
    id: Option<String>,
    parent: Option<String>,
    #[serde(rename = "type")]
    node_type: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SeatFold {
    owned_scopes: HashMap<String, Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SeatBoard {
    queues: Vec<SeatQueue>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SeatQueue {
    name: Option<String>,
    rows: Vec<SeatRow>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SeatRow {
    id: Option<String>,
}

/// The leadless epic sub-scopes an L0/L1 beat seats: epics that hold
/// dispatchable children on this beat and no live team of their own. One
/// entry per epic: its scope id and the dispatchable rows that ride it. An
/// unresolved level seats nothing (an unpromoted session has no grant the
/// spawn gate would accept), and an L2+ lead builds its own org's work
/// rather than seating over a sibling.
pub(crate) fn seat_leads(
    scope: &str,
    level: Option<i64>,
    entries: &[Value],
    folded: Option<&Value>,
    board: Option<&Value>,
) -> Vec<SeatScope> {
    // An unread level, fold or board answers no seats: seating is an offer
    // whose failure mode is "no seat lines print". An unread fold's empty
    // owner map never prints either: the same unread fold fails
    // other_owned_scopes, which fails this reading.
    let Some(level) = level else {
        return Vec::new();
    };
    if level > 1 {
        return Vec::new();
    }
    let fold: SeatFold = folded
        .and_then(|f| serde_json::from_value(f.clone()).ok())
        .unwrap_or_default();
    let owned = &fold.owned_scopes;
    let typed: Vec<SeatEntry> = entries
        .iter()
        .filter_map(|e| serde_json::from_value(e.clone()).ok())
        .collect();
    let by_id: HashMap<&str, &SeatEntry> = typed
        .iter()
        .filter_map(|e| e.id.as_deref().map(|id| (id, e)))
        .collect();
    let b: SeatBoard = board
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let row_ids: Vec<&str> = b
        .queues
        .iter()
        .filter(|q| matches!(q.name.as_deref(), Some("unplanned") | Some("undispatched")))
        .flat_map(|q| q.rows.iter())
        .filter_map(|r| r.id.as_deref())
        .collect();
    // One walk per dispatchable row: the first open epic on its parent chain
    // that no live team owns is the seat scope. The walk stops at this
    // session's own scope and at any live team's node, so a level-1 lead
    // only ever seats a strict descendant of its own scope (the
    // strict-subset grant rule, territory.rs), while a level-0 lead can
    // seat over any leadless epic in the project.
    let mut grouped: std::collections::BTreeMap<&str, Vec<&str>> = Default::default();
    for row in &row_ids {
        let mut cur = Some(*row);
        let mut seat: Option<&str> = None;
        while let Some(id) = cur {
            if scope_members(scope).any(|m| m == id) || owned.contains_key(id) {
                break;
            }
            let Some(e) = by_id.get(id) else {
                break;
            };
            let open = !matches!(e.status.as_deref(), Some("done") | Some("superseded"));
            if e.node_type.as_deref() == Some("epic") && open {
                seat = Some(id);
                break;
            }
            cur = e.parent.as_deref();
        }
        if let Some(epic) = seat {
            grouped.entry(epic).or_default().push(row);
        }
    }
    grouped
        .into_iter()
        .map(|(epic, children)| SeatScope {
            scope: epic.to_string(),
            children: children.into_iter().map(str::to_string).collect(),
        })
        .collect()
}

/// The most adjacent offers a drained beat names.
const OFFER_LINES: usize = 2;

/// The statuses a node may hold and still be offered for a blueprint: open
/// work that no state parks. `idea` counts: the lifecycle table routes a
/// planless high idea to /blueprint, whose discovery gate grounds it, so a
/// drained scope offers it instead of naming a triage step first.
const OFFERABLE_STATUSES: [&str; 5] = ["idea", "intake", "triage", "ready", "next"];

/// The graph-row fields the offer walk reads, typed once at the read.
#[derive(Deserialize, Default)]
#[serde(default)]
struct OfferMeta {
    tags: Vec<String>,
    archived_at: Option<Value>,
    pr_number: Option<Value>,
}

/// One printed offer: the node, the lifecycle command that starts it
/// (`/blueprint` or `/target`), how it sits near the scope, its title. `cwd`
/// is set only when the node's project is not the lead's own.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Offer {
    id: String,
    command: String,
    near: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    premise_warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
}

impl Offer {
    /// The command to copy. The spawn door refuses a node-named payload from
    /// another repo unless `--cwd` names the checkout, and a subagent of this
    /// session would plan in the wrong repo, so a foreign node always spawns.
    fn start(&self, labelled: bool) -> String {
        match &self.cwd {
            Some(cwd) => format!(
                "fno agent spawn --cwd \"{cwd}\" \"/fno:{} {}\"",
                self.command.trim_start_matches('/'),
                self.id
            ),
            None => start_command(&self.command, &self.id, labelled),
        }
    }
}

/// The outside offers of a reading as `(node, start command)`, for the pick.
pub(crate) fn offer_starts(bp: &Value) -> Vec<(String, String)> {
    bp["offers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| Offer::deserialize(o).ok())
        .map(|o| (o.id.clone(), o.start(true)))
        .collect()
}

/// The command that seats a sub-lead over one leadless epic.
pub(crate) fn seat_command(scope: &str) -> String {
    format!("fno agent spawn --as thread --promote {scope} \"/fno:lead\"")
}

/// The command that starts one node through the lifecycle command the table
/// answered. The pick and the offer line build theirs here, so they cannot
/// drift. `labelled` puts the `start` word before a blueprint command, the
/// form the pick line prints.
pub(crate) fn start_command(command: &str, id: &str, labelled: bool) -> String {
    match (command == "/target", labelled) {
        (true, _) => format!("fno agent spawn \"/fno:target {id}\""),
        (false, true) => format!("start /fno:blueprint subagent {id}"),
        (false, false) => format!("/fno:blueprint subagent {id}"),
    }
}

/// A row with no project string: the key is null, blank or absent. The spawn
/// the pick prints resolves its cwd from the project, so such a node refuses
/// or prints nothing until the project is set. A feed that omits a null key
/// reads the same as one that prints it.
fn projectless(row: &Value) -> bool {
    crate::lead_checkin::s_str(row, "project").is_none_or(|s| s.trim().is_empty())
}

fn no_project_reason(id: &str) -> String {
    format!("no project: run `fno backlog update {id} project=<name>` first")
}

/// True when the row is open work no state parks: an offerable status, no
/// lock and no archive stamp. The offer walk and the scope-root routing read
/// the same three fields.
fn open_unparked(row: &Value) -> bool {
    let status = crate::lead_checkin::s_str(row, "status").unwrap_or("");
    let locked = crate::lead_checkin::s_str(row, "locked_by").is_some_and(|l| !l.is_empty());
    let archived = OfferMeta::deserialize(row)
        .unwrap_or_default()
        .archived_at
        .is_some_and(|v| !v.is_null() && v != Value::Bool(false));
    OFFERABLE_STATUSES.contains(&status) && !locked && !archived
}

/// True when somebody took the node: it is locked, parked or past its start.
/// An epic never reads as taken, because its status follows its children.
pub(crate) fn taken(entries: &[Value], id: &str) -> bool {
    use crate::lead_checkin::s_str;
    entries
        .iter()
        .find(|e| s_str(e, "id") == Some(id))
        .is_some_and(|row| s_str(row, "type") != Some("epic") && !open_unparked(row))
}

/// A `ready` or `next` leaf a worker can start now: no PR and no dispatch
/// hold. The caller already dropped locked, archived and contained rows.
fn startable_now(row: &Value) -> bool {
    use crate::lead_checkin::s_str;
    let worked = OfferMeta::deserialize(row)
        .unwrap_or_default()
        .pr_number
        .is_some_and(|v| !v.is_null());
    s_str(row, "type") != Some("epic")
        && !worked
        && matches!(
            crate::backlog_ready::dispatch_hold(row),
            crate::backlog_ready::HoldState::Absent
        )
        // Asked last: it can open the plan file.
        && matches!(crate::graph_store::live_status(row), Some("ready" | "next"))
}

/// The node and then its ancestors, nearest first. A parent cycle ends the walk.
fn chain(by_id: &HashMap<&str, &Value>, start: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = Some(start.to_string());
    while let Some(id) = cur {
        if out.contains(&id) {
            break;
        }
        cur = by_id
            .get(id.as_str())
            .and_then(|e| crate::lead_checkin::s_str(e, "parent"))
            .map(str::to_string);
        out.push(id);
    }
    out
}

/// The fewest hops between a node and a scope: up from the node to an
/// ancestor, then down to the member that shares it. A node that shares no
/// ancestor with any member is farthest.
fn nearest(path: &[String], members: &[Vec<String>]) -> (usize, String) {
    members
        .iter()
        .flat_map(|member| {
            path.iter().enumerate().filter_map(|(i, a)| {
                member
                    .iter()
                    .position(|m| m == a)
                    .map(|j| (i + j, a.clone()))
            })
        })
        .min()
        .unwrap_or((usize::MAX, String::new()))
}

/// One offer candidate's sort key: not ready to build, hops to a shared
/// ancestor, project miss, audience miss, domain miss, priority, the shared
/// ancestor, the node id, then the lifecycle command that starts it.
type OfferKey<'a> = (
    bool,
    usize,
    bool,
    bool,
    bool,
    String,
    String,
    &'a str,
    String,
);

/// Open nodes outside this scope that the lifecycle table starts. A ready
/// node (planned, or owing no plan) ranks first, because it can build now;
/// then an unplanned one, with a blueprint or the target that plans inline.
/// A drained scope offers these instead of a bare "no unplanned node" beat.
/// Inside each group nearness ranks: the hop count to an ancestor shared with
/// any member of the scope; the scope's project, audience or domain wins a
/// tie, then priority and id. The scope's own nodes (its members, their ancestors and
/// their children), nodes the view holds, starts it reads as answered, rows
/// this scope already queues, contained, claimed and user-only rows never
/// print. `blueprint_room` caps the blueprint offers alone: a build worker
/// uses no blueprint slot.
pub(crate) fn adjacent_offers(
    scope: &str,
    entries: &[Value],
    view: &OutsideView,
    queued: &HashSet<&str>,
    floor: &str,
    limit: usize,
    blueprint_room: usize,
) -> Vec<Value> {
    use crate::lead_checkin::s_str;
    if limit == 0 {
        return Vec::new();
    }
    let by_id: HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|e| s_str(e, "id").map(|id| (id, e)))
        .collect();
    let audience = |row: &Value| -> Option<String> {
        OfferMeta::deserialize(row)
            .unwrap_or_default()
            .tags
            .into_iter()
            .find(|t| t.starts_with("audience:"))
    };
    // A scope is several node ids, and each member keeps its own chain, so a
    // hop count runs from that member up to the shared ancestor.
    let members: Vec<Vec<String>> = scope_members(scope).map(|m| chain(&by_id, m)).collect();
    let own: HashSet<&str> = members.iter().flatten().map(String::as_str).collect();
    let is_member = |id: &str| scope_members(scope).any(|m| m == id);
    let me = scope_members(scope).find_map(|m| by_id.get(m)).copied();
    let my_audience = me.and_then(audience);
    let my_domain = me.and_then(|m| s_str(m, "domain"));
    let homes = home_projects(scope, &by_id);
    let mut ranked: Vec<OfferKey> = Vec::new();
    for row in entries {
        let Some(id) = s_str(row, "id") else { continue };
        if !open_unparked(row) || queued.contains(id) || view.held.contains(id) || own.contains(id)
        {
            continue;
        }
        let contained = s_str(row, "contained_in").is_some_and(|o| !o.is_empty());
        if contained || projectless(row) {
            continue;
        }
        let Some((command, ready)) = outside_start(row, floor) else {
            continue;
        };
        let path = chain(&by_id, id);
        // A row whose chain names a scope member is the scope's own child. It
        // rides its epic, so an outside offer never names it.
        if path.iter().any(|a| is_member(a)) {
            continue;
        }
        let (distance, via) = nearest(&path, &members);
        ranked.push((
            !ready,
            distance,
            s_str(row, "project").is_some_and(|p| !homes.contains(&p)),
            my_audience.is_none() || audience(row) != my_audience,
            my_domain.is_none() || s_str(row, "domain") != my_domain,
            s_str(row, "priority").unwrap_or("p9").to_string(),
            via,
            id,
            command,
        ));
    }
    ranked.sort();
    let mut room = blueprint_room;
    ranked
        .into_iter()
        .filter_map(|(_, distance, _, _, _, _, via, id, command)| {
            let row = by_id.get(id)?;
            let near = if distance == usize::MAX {
                "no shared ancestor".to_string()
            } else {
                format!("shares {via}")
            };
            let offer = Offer {
                id: id.to_string(),
                command,
                near,
                title: s_str(row, "title").unwrap_or("").to_string(),
                premise_warning: crate::lead_checkin_pick::premise_warning(
                    row,
                    chrono::Utc::now().timestamp(),
                ),
                cwd: foreign_checkout(row, &homes),
            };
            if view.answered.contains(&offer.start(true)) {
                return None;
            }
            if offer.command == "/blueprint" {
                room = room.checked_sub(1)?;
            }
            serde_json::to_value(offer).ok()
        })
        .take(limit)
        .collect()
}

/// The command that starts an outside row and whether it can build now. The
/// table decides the command. `None` when the table refuses the row, or when a
/// target would land on a row no worker can start yet.
fn outside_start(row: &Value, floor: &str) -> Option<(String, bool)> {
    let (command, _) = crate::backlog_ready::effective_command_with_floor(row, floor).ok()?;
    let command = command?;
    let idea = crate::lead_checkin::s_str(row, "status") == Some("idea");
    match command.as_str() {
        "/blueprint" => Some((command, false)),
        "/target" if idea => Some((command, false)),
        "/target" if startable_now(row) => Some((command, true)),
        _ => None,
    }
}

/// The projects this scope's members sit in. A member that is no graph node is
/// a project scope and names itself.
fn home_projects<'a>(scope: &'a str, by_id: &HashMap<&str, &'a Value>) -> Vec<&'a str> {
    scope_members(scope)
        .map(|m| {
            by_id
                .get(m)
                .copied()
                .and_then(|row| crate::lead_checkin::s_str(row, "project"))
                .unwrap_or(m)
        })
        .collect()
}

/// The checkout of a row whose project is not the scope's only one.
fn foreign_checkout(row: &Value, homes: &[&str]) -> Option<String> {
    let project = crate::lead_checkin::s_str(row, "project")?;
    if homes.iter().all(|home| *home == project) {
        return None;
    }
    crate::backlog::settings::node_row_checkout(row)
}

/// The most idea children a beat routes or names as idle.
const IDEA_LINES: usize = 3;

/// The starts a beat still names when plans ready gate the rest, so a lead
/// with none running always has a blueprint going.
pub(crate) const BLUEPRINT_FLOOR_STARTS: usize = 1;

/// The check-in's blueprint reading: this session's live blueprint
/// subagents against the ceiling, then which unplanned nodes to start and
/// which to skip. Each unplanned row is routed through the lifecycle command
/// table first: a row whose command resolves to /blueprint is a candidate, one
/// that resolves to /target prints as target-ready (no blueprint ceiling
/// applies), and an undecidable row skips with the refusal. `floor` is the
/// operator's `dispatch.blueprint_floor`; the claim list and the session id
/// arrive through the seam (arguments, not ambient reads) so the unit tests
/// need no claims directory. A failed source is this reading's error, never
/// a zero: an unreadable claim list read as `running 0` would name starts
/// past the ceiling. Past the first start, starts wait until plans ready fall
/// below the lead's worker slots - a blueprint nobody can build is the exact
/// spend the wake meter exists to name; a gated beat with none running still
/// names one. `other_owned` is the fold's owner read, the
/// nodes a deeper live team holds: the scope line counts owned active with
/// it, so the starts and target-ready lines answer with the same one and a
/// child of another lead's team never prints. An unread map is this
/// reading's error - an empty read would name starts in foreign territory.
/// `idea_children` counts the scope's idea-status children riding their
/// contained epics: work the selection refuses (a contained child never
/// dispatches alone) that an empty unplanned queue must not read as clean.
/// `idea_rows` are those children as rows. A parent-only child routes through
/// the same command table as an unplanned row (its priority never gates a
/// lead's own epic children), and a contained child prints as `idle`.
/// `outside` holds the nodes an outside offer may not name and the starts the
/// lead already answered: a scope whose every start is answered is drained.
pub(crate) fn r_blueprint(
    board: &Result<Value, String>,
    cwd: &Path,
    session_id: Option<String>,
    claims: Result<Vec<String>, String>,
    spawned: usize,
    slots: Result<usize, String>,
    floor: &str,
    other_owned: &Result<HashMap<String, String>, String>,
    idea_children: &Result<usize, String>,
    idea_rows: &[Value],
    seat_leads: &[SeatScope],
    scope: &str,
    entries: &[Value],
    outside: &OutsideView,
) -> Result<Value, String> {
    let session_id = session_id
        .ok_or_else(|| "no session id; cannot count this lead's blueprint subagents".to_string())?;
    let holders = claims?;
    let other_owned = other_owned.as_ref().map_err(Clone::clone)?;
    let holder = format!("blueprint-session:{session_id}");
    let running = holders.iter().filter(|h| **h == holder).count() + spawned;
    let board = board.as_ref()?;
    let rows = crate::lead_checkin::board_queue(board, "unplanned")?
        .get("rows")
        .and_then(|r| r.as_array())
        .cloned()
        .unwrap_or_default();
    let mut candidates: Vec<String> = Vec::new();
    let mut target_ready: Vec<String> = Vec::new();
    let mut skips: Vec<Value> = Vec::new();
    for row in &rows {
        // A row with no string id answers no command: skip it, never dispatch
        // an "unknown" node the way a silent default would invite.
        let id = match row.get("id").and_then(|v| v.as_str()) {
            Some(id) => id.to_string(),
            None => {
                skips.push(json!({"id": null, "reason": "row carries no id"}));
                continue;
            }
        };
        if let Some(owner) = other_owned.get(&id) {
            skips.push(json!({"id": id, "reason": format!("owned by team {owner}")}));
            continue;
        }
        if projectless(row) {
            skips.push(json!({"id": id, "reason": no_project_reason(&id)}));
            continue;
        }
        if let Some(full) = entries
            .iter()
            .find(|entry| crate::lead_checkin::s_str(entry, "id") == Some(id.as_str()))
        {
            if let Some(reason) = crate::backlog::audience::scoping_refusal(full, "target start") {
                skips.push(json!({"id": id, "reason": reason}));
                continue;
            }
        }
        match crate::backlog_ready::effective_command_with_floor(row, floor) {
            Ok((command, _)) if command.as_deref() == Some("/blueprint") => candidates.push(id),
            Ok((command, _)) if command.as_deref() == Some("/target") => target_ready.push(id),
            Ok((_, note)) => skips.push(json!({"id": id, "reason": note})),
            Err(refusal) => skips.push(json!({"id": id, "reason": refusal})),
        }
    }
    let queued: std::collections::HashSet<&str> = rows
        .iter()
        .filter_map(|r| crate::lead_checkin::s_str(r, "id"))
        .collect();
    let mut idle: Vec<Value> = Vec::new();
    let mut idea_routed = 0;
    let skips_before_roots = skips.len();
    let mut idle_beyond_cap = 0usize;
    // The scope's own roots sit above every queue, so an open planless root
    // with no child reaches no list of its own. It routes after the idea
    // children, the board's children-before-epics order. A root the idea rows
    // already carry is no second start.
    let idea_ids: std::collections::HashSet<&str> = idea_rows
        .iter()
        .filter_map(|r| crate::lead_checkin::s_str(r, "id"))
        .collect();
    let roots: Vec<Value> = scope_members(scope)
        .filter_map(|root| {
            entries
                .iter()
                .find(|e| crate::lead_checkin::s_str(e, "id") == Some(root))
        })
        .filter(|row| {
            !idea_ids.contains(crate::lead_checkin::s_str(row, "id").unwrap_or(""))
                && open_unparked(row)
                && crate::lead_checkin::s_str(row, "plan_path").is_none_or(str::is_empty)
        })
        .cloned()
        .collect();
    let answered =
        |command: &str, id: &str| outside.answered.contains(&start_command(command, id, true));
    // The line cap cuts answered rows first. A cut row that waits for its first
    // answer is scope work, and the drained read below does not see it.
    let mut ideas: Vec<&Value> = idea_rows.iter().chain(roots.iter()).collect();
    ideas.sort_by_key(|row| {
        crate::lead_checkin::s_str(row, "id")
            .is_some_and(|id| answered("/blueprint", id) || answered("/target", id))
    });
    for row in ideas {
        let Some(id) = crate::lead_checkin::s_str(row, "id") else {
            continue;
        };
        if queued.contains(id) || other_owned.contains_key(id) {
            continue;
        }
        if let Some(owner) =
            crate::lead_checkin::s_str(row, "contained_in").filter(|o| !o.is_empty())
        {
            if idle.len() < IDEA_LINES {
                idle.push(json!({"id": id, "owner": owner}));
            } else {
                idle_beyond_cap += 1;
            }
            continue;
        }
        if projectless(row) {
            skips.push(json!({"id": id, "reason": no_project_reason(id)}));
            continue;
        }
        if idea_routed >= IDEA_LINES {
            skips.push(json!({
                "id": id,
                "reason": format!("beyond the {IDEA_LINES} idea lines a beat routes")
            }));
            continue;
        }
        match crate::backlog_ready::effective_command_with_floor(row, floor) {
            Ok((command, _)) if command.as_deref() == Some("/blueprint") => {
                idea_routed += 1;
                candidates.push(id.to_string())
            }
            Ok((command, _)) if command.as_deref() == Some("/target") => {
                idea_routed += 1;
                target_ready.push(id.to_string())
            }
            Ok((_, note)) => skips.push(json!({"id": id, "reason": note})),
            Err(refusal) => skips.push(json!({"id": id, "reason": refusal})),
        }
    }
    if idle_beyond_cap > 0 {
        skips.push(json!({
            "id": null,
            "reason": format!(
                "{idle_beyond_cap} more contained idea children beyond the {IDEA_LINES} idle lines"
            )
        }));
    }
    // Leadless epics with dispatchable children seat a sub-lead instead of
    // printing their rows as this lead's work: one seat-lead line replaces
    // every start, target-ready and plan-ready line those children would
    // have printed, and seat rows never count toward the start ceiling.
    let seat = seat_leads;
    let seat_pairs: Vec<(String, String)> = seat
        .iter()
        .flat_map(|s| s.children.iter().map(move |c| (c.clone(), s.scope.clone())))
        .collect();
    let is_seat_row = |id: &str| seat_pairs.iter().any(|(r, _)| r == id);
    candidates.retain(|id| !is_seat_row(id));
    target_ready.retain(|id| !is_seat_row(id));
    // An answered row keeps its line but never takes a start slot from a row
    // the lead has not answered yet.
    candidates.sort_by_key(|id| answered("/blueprint", id));
    for (row, epic) in &seat_pairs {
        skips.push(json!(
            {"id": row, "reason": format!("rides leadless epic {epic}: its seat-lead line carries the work")}
        ));
    }
    let seat_scopes: Vec<Value> = seat
        .iter()
        .filter(|s| seat_pairs.iter().any(|(_, e)| e == &s.scope))
        .map(|s| {
            let mut out = s.clone();
            // The journal entry keeps IDEA_LINES children as evidence; the
            // full list already rides the skips, so the seat row stays well
            // under the event cap on a large board.
            out.children.truncate(IDEA_LINES);
            serde_json::to_value(&out).unwrap_or_default()
        })
        .collect();
    let provider = std::env::var("FNO_ROUTE_PROVIDER").unwrap_or_default();
    let provider_cap = crate::spawn_gate_lanes::provider_subagents_cap(cwd, &provider);
    let ceiling = blueprint_ceiling(provider_cap);
    let ceiling_source = if ceiling < DEFAULT_BLUEPRINT_CEILING {
        format!("agents.provider_limits.{provider}.subagents")
    } else {
        "two per lead".to_string()
    };
    let undispatched_read = crate::lead_checkin::board_queue(board, "undispatched");
    let undispatched = undispatched_read.as_ref().ok().copied();
    let plans_ready =
        undispatched.and_then(|q| q.get("count").and_then(Value::as_u64).map(|c| c as usize));
    // Planned, unclaimed rows: the plan is done, so the next move is a build
    // worker, not a blueprint. A row a deeper live team owns skips like an
    // unplanned one does; an unreadable queue names none.
    let mut plan_ready: Vec<String> = Vec::new();
    for row in undispatched
        .and_then(|q| q.get("rows").and_then(Value::as_array))
        .into_iter()
        .flatten()
    {
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            skips.push(json!({"id": null, "reason": "row carries no id"}));
            continue;
        };
        if projectless(row) {
            skips.push(json!({"id": id, "reason": no_project_reason(id)}));
            continue;
        }
        if let Some(full) = entries
            .iter()
            .find(|entry| crate::lead_checkin::s_str(entry, "id") == Some(id))
        {
            if let Some(reason) = crate::backlog::audience::scoping_refusal(full, "target start") {
                skips.push(json!({"id": id, "reason": reason}));
                continue;
            }
        }
        match other_owned.get(id) {
            Some(owner) => {
                skips.push(json!({"id": id, "reason": format!("owned by team {owner}")}))
            }
            None => plan_ready.push(id.to_string()),
        }
    }
    plan_ready.retain(|id| !is_seat_row(id));
    let (pr_v, slots_v, gate_reason): (Value, Value, Option<String>) = match (plans_ready, &slots) {
        (Some(pr), Ok(s)) => {
            if pr < *s {
                (json!(pr), json!(s), None)
            } else {
                (
                    json!(pr),
                    json!(s),
                    Some(format!(
                        "plans ready {pr} / slots {s}: build slots are the bottleneck"
                    )),
                )
            }
        }
        (None, Ok(_)) => (
            Value::Null,
            slots.clone().map(|s| json!(s)).unwrap_or(Value::Null),
            Some("plans ready unmeasured: the board names no undispatched count".to_string()),
        ),
        (_, Err(e)) => (
            Value::Null,
            Value::Null,
            Some(format!("plans ready unmeasured: {e}")),
        ),
    };
    let open = if gate_reason.is_some() {
        BLUEPRINT_FLOOR_STARTS.min(ceiling).saturating_sub(running)
    } else {
        ceiling.saturating_sub(running)
    };
    let starts: Vec<String> = candidates.iter().take(open).cloned().collect();
    match &gate_reason {
        Some(reason) => candidates
            .iter()
            .skip(open)
            .for_each(|id| skips.push(json!({"id": id, "reason": reason}))),
        None => candidates.iter().skip(open).for_each(|id| {
            skips.push(json!({"id": id, "reason": format!("at ceiling {running} of {ceiling}")}))
        }),
    };
    // A root or idea child that skipped already names why it did not start, as
    // an unplanned-queue row does; the empty-scope line would say it twice.
    let root_skipped = skips.len() > skips_before_roots;
    if rows.is_empty()
        && running == 0
        && candidates.is_empty()
        && target_ready.is_empty()
        && !root_skipped
    {
        let reason = match idea_children {
            Ok(n) if *n > 0 => {
                let ids: Vec<&str> = idle
                    .iter()
                    .filter_map(|v| crate::lead_checkin::s_str(v, "id"))
                    .collect();
                let named = if ids.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", ids.join(", "))
                };
                format!(
                    "no dispatchable unplanned node in scope: {n} idea children ride their contained epics{named}"
                )
            }
            _ => "no unplanned node in scope".to_string(),
        };
        skips.push(json!({ "id": null, "reason": reason }));
    }
    // A drained scope names adjacent work instead of a bare no-change beat:
    // nothing to start, route or build here that the lead has not answered.
    let all_answered = candidates.iter().all(|id| answered("/blueprint", id))
        && target_ready
            .iter()
            .chain(&plan_ready)
            .all(|id| answered("/target", id))
        && seat_leads
            .iter()
            .all(|s| outside.answered.contains(&seat_command(&s.scope)));
    // An unread queue can hold planned work, so it is never a drained scope.
    if let (true, Err(error)) = (all_answered, &undispatched_read) {
        skips.push(json!({"id": null, "reason": format!("no outside offer: {error}")}));
    }
    let drained = all_answered && undispatched_read.is_ok();
    let offers = if drained {
        let room = ceiling.saturating_sub(running);
        adjacent_offers(scope, entries, outside, &queued, floor, OFFER_LINES, room)
    } else {
        Vec::new()
    };
    if drained && offers.is_empty() {
        skips.push(json!({
            "id": null,
            "reason": "no offer: no open node outside this scope routes to a blueprint or a \
                       target start, past the ones a peer or a deeper lead holds"
        }));
    }
    // Open, planless rows: the unplanned queue and the idea children, read
    // once; the batch lines group the ones that read as one subject.
    let batch = crate::lead_checkin_batch::groups(
        &rows
            .iter()
            .chain(idea_rows.iter().filter(|r| {
                crate::lead_checkin::s_str(r, "id")
                    .is_some_and(|id| !queued.contains(id) && !other_owned.contains_key(id))
            }))
            .filter(|r| !crate::backlog_ready::is_user_only(r))
            .cloned()
            .collect::<Vec<_>>(),
    );
    let idea_children_json = match idea_children {
        Ok(n) => json!(n),
        Err(e) => json!({ "error": e }),
    };
    Ok(json!({
        "running": running,
        "ceiling": ceiling,
        "ceiling_source": ceiling_source,
        "plans_ready": pr_v,
        "slots": slots_v,
        "seat_leads": seat_scopes,
        "starts": starts,
        "offers": offers,
        "target_ready": target_ready,
        "plan_ready": plan_ready,
        "idea_children": idea_children_json,
        "idle": idle,
        "batch": batch,
        "skips": skips,
    }))
}

/// The beat's `blueprint:` lines from an `r_blueprint` reading: the scope
/// line, then start, target-ready, plan-ready, idle, batch and skip lines. The spawn
/// commands are the ones to copy: with no --name, spawn names the worker
/// t-<short slug> and the lane picks its model.
pub(crate) fn render_lines(bp: &Value) -> Vec<String> {
    use crate::lead_checkin::dash;
    let ids = |key: &str| -> Vec<Value> {
        bp.get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let mut lines = vec![format!(
        "blueprint: running {} of {} ({}); plans ready {} / slots {}",
        dash(bp.get("running")),
        dash(bp.get("ceiling")),
        dash(bp.get("ceiling_source")),
        dash(bp.get("plans_ready")),
        dash(bp.get("slots")),
    )];
    for s in ids("seat_leads") {
        let scope = crate::lead_checkin::s_str(&s, "scope").unwrap_or("-");
        lines.push(format!("  seat-lead: {}", seat_command(scope)));
    }
    for id in ids("starts") {
        lines.push(format!(
            "  start /fno:blueprint subagent {}",
            dash(Some(&id))
        ));
    }
    for offer in ids("offers") {
        let o = Offer::deserialize(&offer).unwrap_or_default();
        lines.push(format!(
            "  offer: {} ({}, outside this scope): {}{}",
            o.start(false),
            o.near,
            o.title,
            o.premise_warning
                .map(|warning| format!(" ({warning})"))
                .unwrap_or_default(),
        ));
    }
    for id in ids("target_ready") {
        lines.push(format!(
            "  target-ready: fno agent spawn \"/fno:target {}\"",
            dash(Some(&id))
        ));
    }
    for id in ids("plan_ready") {
        lines.push(format!(
            "  plan-ready: fno agent spawn \"/fno:target {}\"",
            dash(Some(&id))
        ));
    }
    for idle in ids("idle") {
        let id = crate::lead_checkin::s_str(&idle, "id").unwrap_or("-");
        let owner = crate::lead_checkin::s_str(&idle, "owner").unwrap_or("-");
        lines.push(format!(
            "  idle: {id} rides {owner}: it ships in {owner}'s PR"
        ));
    }
    lines.extend(crate::lead_checkin_batch::render_lines(&ids("batch")));
    let skips = ids("skips");
    if !skips.is_empty() {
        lines.push(format!("  {} skips", skips.len()));
    }
    for skip in skips {
        lines.push(format!(
            "  skip {} : {}",
            dash(skip.get("id")),
            dash(skip.get("reason"))
        ));
    }
    lines
}

/// The stop check's blueprint-ceiling reading: the same ceiling the
/// check-in's `r_blueprint` reads, against the same claims source, so a row
/// the beat skips at ceiling cannot hold the lead's stop open. `running`
/// names the running blueprints by node id; `open` is the count of
/// board-order unplanned rows that may still start. `None` on an unmeasured
/// read: the check-in fails closed so no start is named past the ceiling;
/// the stop check fails inert so no startable row reads as waiting, which
/// would end a lead with work it could have started.
pub(crate) struct BlueprintWait {
    pub(crate) running: Vec<String>,
    pub(crate) running_count: usize,
    pub(crate) ceiling: usize,
    pub(crate) open: usize,
}

/// The ceiling fold the check-in runs: a provider budget can only lower the
/// two-per-lead ceiling, never raise it. One function so the stop check and
/// the check-in cannot drift.
pub(crate) fn blueprint_ceiling(provider_cap: Option<usize>) -> usize {
    match provider_cap {
        Some(cap) if cap < DEFAULT_BLUEPRINT_CEILING => cap,
        _ => DEFAULT_BLUEPRINT_CEILING,
    }
}

/// The node ids behind this session's live `blueprint-session:` claims, read
/// from the same listing the check-in counts holders in.
pub(crate) fn running_blueprint_ids(
    rows: &[crate::claims::ClaimRecord],
    session: &str,
) -> Vec<String> {
    let holder = format!("blueprint-session:{session}");
    rows.iter()
        .filter(|r| r.holder == holder)
        .filter_map(|r| r.key.strip_prefix("node:").map(str::to_string))
        .collect()
}

/// Keys of the live workers `session` spawned whose payload opens with
/// `/fno:blueprint`. A spawned planner joins the spawn's `spawn-handover:`
/// claim, so no `blueprint-session:` holder names its lead; the registry row's
/// owner is the only edge back. The key is the node id the payload names, else
/// the worker's session id, so a plan-path payload still counts once.
pub(crate) fn spawned_blueprint_keys(
    entries: &[RegistryEntry],
    session: &str,
    terminal: &std::collections::HashSet<String>,
) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for e in entries {
        // A finished planner can sit idle and unreaped: the same capacity
        // read the slot share uses keeps it from filling a blueprint slot.
        if e.role_level.is_some()
            || !crate::spawn_gate::status_is_liveish(&e.status)
            || !crate::cap_liveness::holds_capacity(e, terminal)
            || e.current_owner_session() != Some(session)
        {
            continue;
        }
        let mut tokens = e.spawn_payload.as_deref().unwrap_or("").split_whitespace();
        let is_blueprint = tokens
            .next()
            .and_then(crate::provider::parse_command_token)
            .is_some_and(|(command, _)| command == "blueprint");
        if !is_blueprint {
            continue;
        }
        let node = tokens.find(|t| !t.starts_with('-') && !t.contains('/') && t.contains('-'));
        let key = node
            .map(str::to_string)
            .or_else(|| e.harness_session_id.clone())
            .unwrap_or_else(|| e.name.clone());
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// `spawned_blueprint_keys` over a loaded registry, with the terminal-run
/// keys the slot share reads. The caller loads the registry, so an unreadable
/// one is its own named error, never a silent 0.
pub(crate) fn spawned_in_registry(
    registry: &crate::state::Registry,
    home: &crate::paths::AgentsHome,
    session: &str,
) -> Vec<String> {
    let terminal = crate::terminal_run::read_keys(&home.terminal_runs_dir());
    spawned_blueprint_keys(&registry.entries, session, &terminal)
}

/// Read the ceiling state live. `None` when the session id, the claims
/// listing or the registry is unreadable: an unmeasured ceiling never
/// converts an actionable row into a waiting one.
pub(crate) fn stop_check_reading(cwd: &Path) -> Option<BlueprintWait> {
    let (session, _) = crate::claims::resolve_identity();
    let session = session?;
    let rows = crate::claims::list(Some("node:"), None, false).ok()?;
    let mut running = running_blueprint_ids(&rows, &session);
    let home = crate::paths::AgentsHome::from_env();
    let registry = crate::state::load_registry(&home.registry_json()).ok()?;
    running.extend(spawned_in_registry(&registry, &home, &session));
    let provider = std::env::var("FNO_ROUTE_PROVIDER").unwrap_or_default();
    let provider_cap = crate::spawn_gate_lanes::provider_subagents_cap(cwd, &provider);
    let ceiling = blueprint_ceiling(provider_cap);
    let running_count = running.len();
    Some(BlueprintWait {
        running,
        running_count,
        ceiling,
        open: ceiling.saturating_sub(running_count),
    })
}

#[cfg(test)]
#[path = "lead_checkin_blueprint_tests.rs"]
mod tests;
