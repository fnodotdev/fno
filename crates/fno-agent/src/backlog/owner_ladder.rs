//! One module answers "who owns this" and "who is this session"
//! (docs/architecture/notice-routing.md).
//!
//! The ladder: a node's lead (rung 0, `territory::node_owners`), that
//! lead's higher-up (rung 1, the level-minus-one rule moved out of
//! `lead_wake`), the least-loaded live lead (rung 2, beat inside two
//! hours, fewest held nodes plus open notices, tie to the newest beat),
//! then the user - the caller files the question page. A rung whose
//! holder session equals the asker is skipped, so a worker never mails
//! itself. An unreadable registry is `Err` from [`world`], never an
//! empty team list.
//!
//! The help router's question ladder calls the same `Ask`/`resolve`
//! shape: whichever node lands first owns this file.

use crate::state::RegistryEntry;
use crate::territory::Team;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// A live lead beat this recently to be eligible at the least-loaded rung.
pub(crate) const LEAST_LOADED_BEAT_WINDOW_SECS: i64 = 7_200;

/// The role a session reads as for notice audience.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Worker,
    Lead,
    User,
}

impl Role {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Role::Worker => "worker",
            Role::Lead => "lead",
            Role::User => "user",
        }
    }

    pub(crate) fn parse(word: &str) -> Role {
        match word.trim().to_lowercase().as_str() {
            "worker" => Role::Worker,
            "lead" => Role::Lead,
            _ => Role::User,
        }
    }
}

/// Where the ladder starts, and the rung a resolved owner sat on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rung {
    NodeLead,
    HigherUp,
    LeastLoaded,
    User,
}

/// The ask: which node, who is asking, where to start. `start` also names
/// the skip-self rung the question ladder enters at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ask<'a> {
    pub(crate) node: Option<&'a str>,
    pub(crate) from_session: Option<&'a str>,
    pub(crate) start: Rung,
}

/// Who answers, at which rung. `User` carries no scope: the caller files
/// the question page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) rung: Rung,
    pub(crate) scope: Option<String>,
    pub(crate) holder: Option<String>,
    pub(crate) session: Option<String>,
}

/// The world the ladder resolves against, read once per pass: live teams,
/// graph entries, the project map, each lead's last beat, and each lead's
/// load (live held claims plus open notices assigned to the scope). Tests
/// build it directly; production reads it with [`world`].
pub(crate) struct World {
    pub(crate) teams: Vec<Team>,
    pub(crate) entries: Vec<Value>,
    pub(crate) projects: Result<HashMap<String, String>, String>,
    pub(crate) beats: BTreeMap<String, Option<i64>>,
    pub(crate) load: BTreeMap<String, u32>,
    pub(crate) now: i64,
}

/// Read the world from disk. A registry or graph read fault is `Err` -
/// the ladder never resolves out of a half-readable world.
pub(crate) fn world(home: &crate::paths::AgentsHome, config_cwd: &Path) -> Result<World, String> {
    let registry = home.registry_json();
    let teams =
        crate::territory::live_teams(&registry).map_err(|e| format!("owner_ladder: {}", e.0))?;
    let entries = crate::territory::graph_entries(config_cwd)
        .map_err(|e| format!("owner_ladder: {}", e.0))?;
    let projects = Ok(crate::territory::workspace_paths(config_cwd));
    let journals = crate::tick_ledger::journals(home);
    let now = now_epoch();
    let claimed = crate::territory::live_node_claims().unwrap_or_default();
    let notice_loads = crate::notice_route::open_notice_counts();
    let mut beats: BTreeMap<String, Option<i64>> = BTreeMap::new();
    let mut load: BTreeMap<String, u32> = BTreeMap::new();
    for team in &teams {
        let ts = crate::lead_history::previous_beat(
            &journals,
            &team.scope,
            team.holder_session.as_deref(),
            false,
        )
        .ok()
        .flatten()
        .and_then(|row| row.get("ts").and_then(Value::as_str).and_then(parse_ts));
        beats.insert(team.scope.clone(), ts);
        let held = crate::territory::compile_territory(&team.scope, &entries, &projects)
            .map(|(_, ids)| ids)
            .unwrap_or_default();
        let claims = crate::territory::live_held_in(&held, &claimed) as u32;
        let notices = notice_loads.get(&team.scope).copied().unwrap_or(0);
        load.insert(team.scope.clone(), claims + notices);
    }
    Ok(World {
        teams,
        entries,
        projects,
        beats,
        load,
        now,
    })
}

/// The ladder. Pure over the world; the authority-router decision write is
/// the caller's choice via [`record_authority_pick`].
pub(crate) fn resolve(ask: &Ask, w: &World) -> Owner {
    match ask.start {
        Rung::User => user(),
        Rung::LeastLoaded => least_loaded(ask, w),
        Rung::NodeLead => node_chain(ask, w),
        Rung::HigherUp => match ask.node.and_then(|n| node_lead(n, w)) {
            Some(lead) => match rung_up(&w.teams, lead)
                .into_iter()
                .find(|t| !is_self(t, ask))
            {
                Some(up) => owner_of(Rung::HigherUp, up),
                None => least_loaded(ask, w),
            },
            None => least_loaded(ask, w),
        },
    }
}

/// NodeLead with the skip-self climb: the node's lead, else its higher-up,
/// else the least-loaded live lead, else the user.
fn node_chain(ask: &Ask, w: &World) -> Owner {
    let lead = ask.node.and_then(|n| node_lead(n, w));
    if let Some(team) = lead {
        if !is_self(team, ask) {
            return owner_of(Rung::NodeLead, team);
        }
    }
    let up = lead.and_then(|t| rung_up(&w.teams, t).into_iter().find(|t| !is_self(t, ask)));
    match up {
        Some(up) => owner_of(Rung::HigherUp, up),
        None => least_loaded(ask, w),
    }
}

/// Rung 2: the live lead with a beat inside the window and the smallest
/// load (held claims plus open notices); a tie goes to the newest beat.
/// No eligible lead reads as the user rung (AC4).
fn least_loaded(ask: &Ask, w: &World) -> Owner {
    let mut best: Option<(&Team, i64, u32)> = None;
    for team in &w.teams {
        if is_self(team, ask) {
            continue;
        }
        let beat = match w.beats.get(&team.scope) {
            Some(Some(ts)) if beat_in_window(w.now, *ts) => *ts,
            _ => continue,
        };
        let load = w.load.get(&team.scope).copied().unwrap_or(0);
        let better = match best {
            None => true,
            Some((_, b_beat, b_load)) => load < b_load || (load == b_load && beat > b_beat),
        };
        if better {
            best = Some((team, beat, load));
        }
    }
    match best {
        Some((team, _, _)) => owner_of(Rung::LeastLoaded, team),
        None => user(),
    }
}

/// Within [`LEAST_LOADED_BEAT_WINDOW_SECS`], and never in the future.
fn beat_in_window(now: i64, beat: i64) -> bool {
    now >= beat && now - beat <= LEAST_LOADED_BEAT_WINDOW_SECS
}

/// The node's lead: the deepest live team whose compiled territory holds it.
fn node_lead<'a>(node: &str, w: &'a World) -> Option<&'a Team> {
    node_team(node, &w.teams, &w.entries, &w.projects)
}

/// [`node_lead`] without the rest of a [`World`]: the deepest live team whose
/// scope holds the node.
pub(crate) fn node_team<'a>(
    node: &str,
    teams: &'a [Team],
    entries: &[Value],
    projects: &Result<HashMap<String, String>, String>,
) -> Option<&'a Team> {
    let (owners, _) = crate::territory::node_owners(teams, entries, projects);
    let scope = owners.get(node)?;
    teams.iter().find(|t| t.scope == *scope)
}

/// The rung-up rule, moved out of `lead_wake::plan_wakes`: the live teams
/// exactly one level above the lead. Empty means the operator lane.
pub(crate) fn rung_up<'a>(teams: &'a [Team], lead: &Team) -> Vec<&'a Team> {
    let level = lead.level as i64;
    teams
        .iter()
        .filter(|t| t.level as i64 + 1 == level)
        .collect()
}

/// The time a rung holder has past its next beat to answer a row before the
/// row climbs: a beat row lands at the start of the beat, and the answer
/// comes during it.
pub(crate) const BEAT_GRACE_SECS: i64 = 600;

/// What the records say about a row's holder: no live team holds its
/// session, or a live lead whose newest beat (if any) is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HolderBeat {
    Gone,
    Live(Option<i64>),
}

/// Whether a row that reached its holder at `arrived` has gone unanswered
/// past the holder's next beat. The clock is the first beat after arrival,
/// capped at one check-in interval, so a holder that never beats still
/// climbs; a holder that is gone has missed its beat already. Each case
/// adds [`BEAT_GRACE_SECS`].
pub(crate) fn unanswered(arrived: i64, holder: HolderBeat, interval: i64, now: i64) -> bool {
    let clock = match holder {
        HolderBeat::Gone => arrived,
        HolderBeat::Live(Some(beat)) if beat > arrived => beat.min(arrived + interval),
        HolderBeat::Live(_) => arrived + interval,
    };
    now >= clock + BEAT_GRACE_SECS
}

/// A row held below the user rung, as the climb reads it.
pub(crate) struct Held<'a> {
    pub(crate) node: Option<&'a str>,
    /// The session holding the row now.
    pub(crate) holder: &'a str,
    /// The scope the holder held it for, so a successor takes it over.
    pub(crate) scope: Option<&'a str>,
    /// Sessions the row never goes to: the asker and the rungs it left.
    pub(crate) skip: &'a [&'a str],
}

/// Where an unanswered row goes next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Climb {
    /// The live holder of the gone holder's scope takes the rung over.
    Successor(Owner),
    /// The nearest live lead above the holder.
    Up(Owner),
    /// The holder is the top lead: the row stays with it.
    Stay,
    /// No live lead is left to hold it.
    User,
}

/// The one climb rule both ladders read: from the holder's team to the
/// nearest live team above it (a team whose territory holds the node first),
/// then on up to the lowest level number, then the user. A holder that is
/// gone hands the row to its scope's successor; with none, the node's lead
/// or the nearest lead above it takes it. A gap in the levels is no stop: the next live level
/// above takes it.
pub(crate) fn climb(held: &Held, w: &World) -> Climb {
    let open = |t: &&Team| {
        t.holder_session
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty() && s != held.holder && !held.skip.contains(&s))
    };
    let live = w
        .teams
        .iter()
        .find(|t| t.holder_session.as_deref() == Some(held.holder));
    if live.is_none() {
        if let Some(next) = held
            .scope
            .and_then(|scope| w.teams.iter().filter(open).find(|t| t.scope == scope))
        {
            return Climb::Successor(owner_of(Rung::NodeLead, next));
        }
    }
    // A gone holder's level is unknown: the node's lead itself may take the
    // row, so its level is the ceiling and not a bound.
    let ceiling = match live {
        Some(t) => i64::from(t.level) - 1,
        None => held
            .node
            .and_then(|n| node_lead(n, w))
            .map_or(i64::MAX, |t| i64::from(t.level)),
    };
    let holds = |t: &Team| {
        held.node.is_some_and(|n| {
            crate::territory::compile_territory(&t.scope, &w.entries, &w.projects)
                .is_ok_and(|(_, ids)| ids.contains(n))
        })
    };
    let up = w
        .teams
        .iter()
        .filter(open)
        .filter(|t| i64::from(t.level) <= ceiling)
        .max_by_key(|t| (holds(t), t.level));
    if let Some(team) = up {
        return Climb::Up(owner_of(Rung::HigherUp, team));
    }
    if live.is_some() {
        return Climb::Stay;
    }
    match w.teams.iter().filter(open).min_by_key(|t| t.level) {
        Some(top) => Climb::Up(owner_of(Rung::HigherUp, top)),
        None => Climb::User,
    }
}

fn owner_of(rung: Rung, team: &Team) -> Owner {
    Owner {
        rung,
        scope: Some(team.scope.clone()),
        holder: Some(team.holder.clone()),
        session: team.holder_session.clone(),
    }
}

fn user() -> Owner {
    Owner {
        rung: Rung::User,
        scope: None,
        holder: None,
        session: None,
    }
}

fn is_self(team: &Team, ask: &Ask) -> bool {
    match (ask.from_session, team.holder_session.as_deref()) {
        (Some(from), Some(holder)) => !from.trim().is_empty() && from.trim() == holder.trim(),
        _ => false,
    }
}

/// The session's role, pure over the rows the caller read: Lead when a
/// live team's holder session matches, else Worker when the registry row
/// carries a node, else User (AC5).
pub(crate) fn role(session_id: &str, rows: &[RegistryEntry], teams: &[Team]) -> Role {
    if session_id.trim().is_empty() {
        return Role::User;
    }
    if teams
        .iter()
        .any(|t| t.holder_session.as_deref() == Some(session_id))
    {
        return Role::Lead;
    }
    if crate::lead_state::find_by_session(rows, session_id, None)
        .is_some_and(|r| r.node.as_deref().is_some_and(|n| !n.trim().is_empty()))
    {
        return Role::Worker;
    }
    Role::User
}

/// The role read hooks take (`--role` and `FNO_SESSION_ROLE`): rows and
/// teams read here, and any unreadable source reads as User - today's
/// behavior, never a refusal.
pub(crate) fn role_now(
    session_id: &str,
    home: &crate::paths::AgentsHome,
    _config_cwd: &Path,
) -> Role {
    if session_id.trim().is_empty() {
        return Role::User;
    }
    let registry = home.registry_json();
    let rows = match crate::state::load_registry(&registry) {
        Ok(r) => r.entries,
        Err(_) => return Role::User,
    };
    let teams = crate::territory::live_teams(&registry).unwrap_or_default();
    role(session_id, &rows, &teams)
}

/// The least-loaded pick is a ruling, so it records one `authority-router`
/// decision naming the scope and the load numbers (AC3). Best-effort: a
/// failed record costs only the audit trail, never the routing.
pub(crate) fn record_authority_pick(node: Option<&str>, owner: &Owner, load_line: &str) -> bool {
    if owner.rung != Rung::LeastLoaded {
        return false;
    }
    let Some(scope) = owner.scope.as_deref() else {
        return false;
    };
    let mut decision = format!("least-loaded lead {scope} takes the ask");
    if let Some(n) = node {
        decision.push_str(" for node ");
        decision.push_str(n);
    }
    let mut cmd = crate::loop_dispatch::fno_cmd("fno");
    cmd.args([
        "inbox",
        "decide",
        "authority-router",
        &decision,
        "--rationale",
        load_line,
    ]);
    let out = crate::bounded_cmd::output_with_timeout_result(cmd, 20);
    out.map(|o| o.status.success()).unwrap_or(false)
}

fn parse_ts(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|value| value.timestamp())
}

fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "owner_ladder_tests.rs"]
mod tests;
