//! The fleet map: every machine and its sessions, read from any machine.
//!
//! Each daemon publishes one `fleet_machine` row and its own `fleet_session`
//! rows to the shared primary (`store.remote_url`) on its tick. Each row has
//! one writer, the machine it names, so two machines never race on a fact.
//! The reader is `fno agent fleet top --machines`; the mux Fleet tab reads
//! its JSON off the UI loop.
//!
//! The numbers come from what the daemon already measures: the newest
//! `machine_sample` journal row (CPU, verdict, memory pressure) and the
//! capacity state file (memory used, effective cap). This module samples
//! nothing itself. Watts and GPU stay null until a sampler that reports
//! them runs on the daemon side: the mux meter's `macmon` child is the only
//! reader today, and it is not installed on every machine.
//!
//! With `store.remote_url` unset nothing publishes, and the reader shows
//! this machine alone with a notice naming the key.
//!
//! The seat facts (model, start, directory, project, role, context) ride a
//! side table, `fleet_seat`, so an old daemon's nine-column session insert
//! keeps working and an old reader never selects them. Its seats read null.
//! A seat row carries the beat that wrote it, and a read keeps it only when
//! that beat is still the machine's newest, so a seat left behind by a newer
//! daemon never attaches to an old daemon's session of the same name.
//! Three more side tables follow the same rule. `fleet_turn` carries a
//! session's last message and last prompt text, its user turn count and its
//! progress, so a remote session's drawer shows them. `fleet_machine_facts`
//! carries the machine's display name (`fleet.name`) and its provider lanes,
//! without the holder names. `fleet_mark` carries the facts a sideline sorts,
//! groups and prices a row on: the session's workspace name, whether it needs
//! input, whether the user pinned it, and the cost, token and compaction counts
//! its own machine's mux serves. The text goes only to the user's own primary.
//!
//! The full beat reads every transcript, so under the daemon's CPU budget it
//! can run half an hour apart. Between two of them a small beat ([`touch`])
//! writes the machine row alone and moves the side rows along with it, so a
//! machine that is up reads fresh. `fleet_sessions_read` then says how old the
//! session facts are.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::backlog::api::ApiError;
use crate::paths::AgentsHome;
use crate::store_remote::{Remote, SqlValue};

/// The publish cadence. The reader's default freshness window spans several
/// beats, so one missed beat never reads as offline.
pub const INTERVAL: Duration = Duration::from_secs(60);

/// A machine whose newest beat is older than this reads `fresh: false`.
pub const DEFAULT_FRESH_S: i64 = 300;

/// The cadence of the small beat, inside [`DEFAULT_FRESH_S`]. The daemon's
/// CPU limiter holds the same bound (`arm_pass::ceiling`).
const TOUCH_INTERVAL: Duration = Duration::from_secs(240);

pub const NO_REMOTE_NOTICE: &str = "fleet map needs store.remote_url: this machine shows alone";

const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS fleet_machine (
    machine_id TEXT PRIMARY KEY,
    host TEXT NOT NULL,
    owner TEXT NOT NULL,
    role TEXT NOT NULL,
    beat_at INTEGER NOT NULL,
    cpu REAL,
    mem_used REAL,
    mem_pressure INTEGER,
    watts REAL,
    gpu REAL,
    verdict TEXT,
    cap INTEGER,
    ceiling INTEGER,
    takes_work INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS fleet_session (
    machine_id TEXT NOT NULL,
    name TEXT NOT NULL,
    session TEXT,
    harness TEXT,
    node TEXT,
    status TEXT,
    age_s INTEGER,
    rss_mb REAL,
    parent TEXT,
    PRIMARY KEY (machine_id, name)
);
CREATE TABLE IF NOT EXISTS fleet_seat (
    machine_id TEXT NOT NULL,
    name TEXT NOT NULL,
    session_id TEXT,
    model TEXT,
    model_basis TEXT,
    started_at TEXT,
    last_message_at TEXT,
    cwd TEXT,
    project TEXT,
    role TEXT,
    context_pct INTEGER,
    beat_at INTEGER NOT NULL,
    PRIMARY KEY (machine_id, name)
);
CREATE TABLE IF NOT EXISTS fleet_turn (
    machine_id TEXT NOT NULL,
    name TEXT NOT NULL,
    last_message TEXT,
    last_prompt TEXT,
    user_turns INTEGER,
    progress TEXT,
    beat_at INTEGER NOT NULL,
    PRIMARY KEY (machine_id, name)
);
CREATE TABLE IF NOT EXISTS fleet_mark (
    machine_id TEXT NOT NULL,
    name TEXT NOT NULL,
    workspace TEXT,
    needs_input INTEGER,
    pinned INTEGER,
    cost_cents INTEGER,
    tokens INTEGER,
    compactions INTEGER,
    beat_at INTEGER NOT NULL,
    PRIMARY KEY (machine_id, name)
);
CREATE TABLE IF NOT EXISTS fleet_card (
    machine_id TEXT NOT NULL,
    name TEXT NOT NULL,
    badge TEXT,
    seen INTEGER,
    pr INTEGER,
    build TEXT,
    activity TEXT,
    bindings TEXT,
    beat_at INTEGER NOT NULL,
    PRIMARY KEY (machine_id, name)
);
CREATE TABLE IF NOT EXISTS fleet_route (
    machine_id TEXT NOT NULL,
    name TEXT NOT NULL,
    route TEXT,
    beat_at INTEGER NOT NULL,
    PRIMARY KEY (machine_id, name)
);
CREATE TABLE IF NOT EXISTS fleet_machine_facts (
    machine_id TEXT PRIMARY KEY,
    display_name TEXT,
    lanes TEXT,
    beat_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS fleet_sessions_read (
    machine_id TEXT PRIMARY KEY,
    read_at INTEGER NOT NULL,
    beat_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS fleet_login (
    machine_id TEXT PRIMARY KEY,
    login TEXT NOT NULL,
    beat_at INTEGER NOT NULL
);";

/// Every table whose rows attach to the machine row by an equal `beat_at`.
const SIDE_TABLES: [&str; 8] = [
    "fleet_seat",
    "fleet_turn",
    "fleet_mark",
    "fleet_card",
    "fleet_route",
    "fleet_machine_facts",
    "fleet_sessions_read",
    "fleet_login",
];

const MACHINE_COLUMNS: &str = "machine_id, host, owner, role, beat_at, cpu, mem_used, \
     mem_pressure, watts, gpu, verdict, cap, ceiling, takes_work";
const SESSION_COLUMNS: &str =
    "machine_id, name, session, harness, node, status, age_s, rss_mb, parent";
const SEAT_COLUMNS: &str = "machine_id, name, session_id, model, model_basis, started_at, \
     last_message_at, cwd, project, role, context_pct, beat_at";
const TURN_COLUMNS: &str =
    "machine_id, name, last_message, last_prompt, user_turns, progress, beat_at";
const MARK_COLUMNS: &str = "machine_id, name, workspace, needs_input, pinned, cost_cents, \
     tokens, compactions, beat_at";
const CARD_COLUMNS: &str = "machine_id, name, badge, seen, pr, build, \
     activity, bindings, beat_at";
const ROUTE_COLUMNS: &str = "machine_id, name, route, beat_at";
const FACTS_COLUMNS: &str = "machine_id, display_name, lanes, beat_at";
const READ_COLUMNS: &str = "machine_id, read_at, beat_at";
const LOGIN_COLUMNS: &str = "machine_id, login, beat_at";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub machine_id: String,
    pub host: String,
    pub owner: String,
    pub role: String,
    pub beat_at: i64,
    pub cpu: Option<f64>,
    pub mem_used: Option<f64>,
    pub mem_pressure: Option<i64>,
    pub watts: Option<f64>,
    pub gpu: Option<f64>,
    pub verdict: Option<String>,
    pub cap: Option<i64>,
    pub ceiling: Option<i64>,
    pub takes_work: bool,
    /// `fleet.name`, from `fleet_machine_facts`. Null means the reader shows
    /// the host.
    pub display_name: Option<String>,
    pub lanes: Vec<Lane>,
    /// When the last full beat read the sessions, from `fleet_sessions_read`.
    /// Null for a daemon older than that table.
    pub sessions_read_at: Option<i64>,
    /// The account the daemon runs as, from `fleet_login`: the name ssh
    /// connects with. `owner` is a person and can differ. Null for a daemon
    /// older than that table.
    pub login: Option<String>,
}

/// One provider lane as the spawn gate counts it. `count` is null when the
/// gate could not read the lane.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Lane {
    pub provider: String,
    pub cap: Option<i64>,
    pub count: Option<i64>,
    pub full: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    #[serde(skip)]
    pub machine_id: String,
    pub name: String,
    pub session: Option<String>,
    pub harness: Option<String>,
    pub node: Option<String>,
    pub status: Option<String>,
    pub age_s: Option<i64>,
    pub rss_mb: Option<f64>,
    /// The spawner's session id prefix, when the row recorded one.
    pub parent: Option<String>,
    /// The seat facts, from `fleet_seat`. Null for a machine whose daemon
    /// predates the table.
    pub session_id: Option<String>,
    pub model: Option<String>,
    /// `registry` or `observed`: where the model was read.
    pub model_basis: Option<String>,
    pub started_at: Option<String>,
    pub last_message_at: Option<String>,
    pub cwd: Option<String>,
    pub project: Option<String>,
    pub role: Option<String>,
    pub context_pct: Option<i64>,
    /// The turn facts, from `fleet_turn`. Null for a machine whose daemon
    /// predates the table, and for a harness with no transcript reader.
    pub last_message: Option<String>,
    pub last_prompt: Option<String>,
    pub user_turns: Option<i64>,
    pub progress: Option<String>,
    /// The sideline marks, from `fleet_mark`. Null for a machine whose daemon
    /// predates the table. `workspace` is the name the machine's own mux files
    /// the session under, null when no mux there names one.
    pub workspace: Option<String>,
    /// The session waits on the user: a blocked badge on its machine.
    pub needs_input: Option<bool>,
    /// The user's keep mark stands on the session.
    pub pinned: Option<bool>,
    /// The running cost in cents and the token and compaction counts behind a
    /// card, as the session's own machine's mux serves them. Null where that
    /// mux has no reading, never a zero.
    pub cost_cents: Option<i64>,
    pub tokens: Option<i64>,
    pub compactions: Option<i64>,
    /// The look of the card, as its own machine's mux serves it: the badge
    /// word (`working` | `blocked` | `done`), the pane seen bit, the PR
    /// number, the build mark, the tool-activity ring and the node bindings.
    /// Values ride verbatim; the remote client owns the typed parse. Null for
    /// a machine whose daemon predates `fleet_card`.
    pub badge: Option<String>,
    pub seen: Option<bool>,
    pub pr: Option<i64>,
    pub build: Option<Value>,
    pub activity: Option<Value>,
    pub bindings: Option<Value>,
    /// The vendor lane the row bills, from `fleet_route`. Null for a machine
    /// whose daemon predates the table; the sideline then colors the row from
    /// the harness axis, never a wrong lane.
    pub route: Option<String>,
    /// The registry row's cumulative `(calls, errors)` pair, the ring's raw
    /// source. Consumed by the beat's own sampler and never published: a
    /// machine whose beat predates it reads null, which is one more null
    /// field on the wire.
    #[serde(skip)]
    pub tool_counts: Option<(u64, u64)>,
}

impl Session {
    fn has_turn(&self) -> bool {
        self.last_message.is_some()
            || self.last_prompt.is_some()
            || self.user_turns.is_some()
            || self.progress.is_some()
    }

    fn has_mark(&self) -> bool {
        self.workspace.is_some()
            || self.needs_input.is_some()
            || self.pinned.is_some()
            || self.cost_cents.is_some()
            || self.tokens.is_some()
            || self.compactions.is_some()
    }

    /// Any card look fact at all: a session with none files no card row.
    fn has_card(&self) -> bool {
        self.badge.is_some()
            || self.seen.is_some()
            || self.pr.is_some()
            || self.build.is_some()
            || self.activity.is_some()
            || self.bindings.is_some()
    }

    fn has_seat(&self) -> bool {
        self.session_id.is_some()
            || self.model.is_some()
            || self.started_at.is_some()
            || self.last_message_at.is_some()
            || self.cwd.is_some()
            || self.project.is_some()
            || self.role.is_some()
            || self.context_pct.is_some()
    }
}

/// The local flag the spawn gate reads: present means this machine takes no
/// new agent work. One file, so a toggle needs no daemon round trip.
pub fn takes_work_path(home: &AgentsHome) -> PathBuf {
    home.root().join("fleet").join("takes-work-off")
}

pub fn takes_work(home: &AgentsHome) -> bool {
    !takes_work_path(home).exists()
}

pub fn set_takes_work(home: &AgentsHome, on: bool) -> std::io::Result<()> {
    let path = takes_work_path(home);
    if on {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, b"")
    }
}

fn config_text(key: &str) -> Option<String> {
    crate::agents_config::config_lookup_global(&["fleet", key])
        .and_then(|v| v.as_str().map(str::to_string))
        .filter(|v| !v.trim().is_empty())
}

/// The short host name: the part before the first dot.
fn short_host() -> String {
    let host = crate::claims::hostname();
    host.split('.').next().unwrap_or_default().to_string()
}

/// This machine's row, folded from the newest sample and the capacity state.
pub fn local_machine(home: &AgentsHome, now: i64) -> Machine {
    let sample = crate::machine_sample::newest(&home.events_jsonl()).map(|(_, data)| data);
    let state = crate::capacity::read_state(home);
    let num = |key: &str| {
        sample
            .as_ref()
            .and_then(|s| s.get(key))
            .and_then(Value::as_f64)
    };
    let machine_id = crate::claims::machine_id();
    let host = short_host();
    Machine {
        machine_id: if machine_id.is_empty() {
            host.clone()
        } else {
            machine_id
        },
        host,
        owner: crate::identity::person(),
        role: config_text("role").unwrap_or_else(|| "worker".into()),
        beat_at: now,
        cpu: num("busy_fraction"),
        mem_used: state
            .as_ref()
            .and_then(|s| s.memory.as_ref())
            .map(|m| m.used_fraction),
        mem_pressure: sample
            .as_ref()
            .and_then(|s| s.get("memory_pressure_level"))
            .and_then(Value::as_i64),
        watts: None,
        gpu: None,
        verdict: sample
            .as_ref()
            .and_then(|s| s.get("verdict"))
            .and_then(Value::as_str)
            .map(str::to_string),
        cap: state.as_ref().map(|s| i64::from(s.effective)),
        ceiling: state.as_ref().map(|s| i64::from(s.ceiling)),
        takes_work: takes_work(home),
        display_name: config_text("name"),
        lanes: Vec::new(),
        sessions_read_at: None,
        login: crate::identity::os_login(),
    }
}

/// This machine with its lanes, and its sessions with their turn facts, from
/// one `top` read and each session's transcript.
fn with_top(mut machine: Machine) -> (Machine, Vec<Session>) {
    let top = crate::agents_top::payload(false, false);
    machine.lanes = lanes_from_top(&top);
    let mut sessions = sessions_from_top(&machine.machine_id, &top);
    let live: Vec<(&str, &str)> = sessions
        .iter()
        .filter_map(|s| Some((s.harness.as_deref()?, s.session_id.as_deref()?)))
        .collect();
    crate::transcript_turns::retain_live(&live);
    for s in &mut sessions {
        let (Some(harness), Some(id)) = (s.harness.as_deref(), s.session_id.as_deref()) else {
            continue;
        };
        if let Some(turns) = crate::transcript_turns::user_turns(harness, id) {
            s.user_turns = Some(turns.count as i64);
            s.last_prompt = turns.last;
            // The top row's message is cut short and flattened; the transcript
            // keeps its paragraphs.
            s.last_message = turns.reply.or(s.last_message.take());
        }
    }
    (machine, sessions)
}

/// Lane rows from the `top` payload. A row the gate could not read at all
/// names no provider and is left out.
pub fn lanes_from_top(top: &Value) -> Vec<Lane> {
    top.get("lanes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some(Lane {
                provider: row.get("provider")?.as_str()?.to_string(),
                cap: row.get("cap").and_then(Value::as_i64),
                count: row.get("count").and_then(Value::as_i64),
                full: row.get("full").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect()
}

/// The card facts one top row carries, read once at the boundary
/// (docs/rust-style.md R1): the mux card's PR refines the claim join's own.
#[derive(Debug, Default, Deserialize)]
struct TopCardFacts {
    badge: Option<String>,
    seen: Option<bool>,
    card_pr: Option<i64>,
    pr: Option<i64>,
    build: Option<Value>,
    activity: Option<Value>,
    bindings: Option<Value>,
    route: Option<String>,
    tool_calls: Option<u64>,
    tool_errors: Option<u64>,
    needs_input: Option<bool>,
    status: Option<String>,
}

/// Session rows from the `top` payload's worker rows.
pub fn sessions_from_top(machine_id: &str, top: &Value) -> Vec<Session> {
    let text = |row: &Value, key: &str| row.get(key).and_then(Value::as_str).map(str::to_string);
    top.get("workers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let card: TopCardFacts = serde_json::from_value(row.clone()).unwrap_or_default();
            Some(Session {
                machine_id: machine_id.to_string(),
                name: text(row, "name")?,
                session: text(row, "handle"),
                harness: text(row, "harness"),
                node: text(row, "node"),
                status: text(row, "status"),
                // The top row carries the age as a float (53.0).
                age_s: row
                    .get("status_age_s")
                    .and_then(Value::as_f64)
                    .map(|a| a.round() as i64),
                rss_mb: row.get("rss_mb").and_then(Value::as_f64),
                parent: text(row, "lead"),
                session_id: text(row, "session_id"),
                model: text(row, "model"),
                model_basis: text(row, "model_basis"),
                started_at: text(row, "started_at"),
                last_message_at: text(row, "last_message_at"),
                cwd: text(row, "cwd"),
                project: text(row, "project"),
                role: text(row, "role"),
                context_pct: row.get("context_pct").and_then(Value::as_i64),
                last_message: text(row, "last_message"),
                progress: text(row, "progress"),
                workspace: text(row, "workspace"),
                needs_input: row.get("needs_input").and_then(Value::as_bool),
                pinned: row.get("pinned").and_then(Value::as_bool),
                cost_cents: row.get("cost_cents").and_then(Value::as_i64),
                tokens: row.get("tokens").and_then(Value::as_i64),
                compactions: row.get("compactions").and_then(Value::as_i64),
                // The card badge wins; a machine whose mux serves none
                // still carries the glyph: the beat synthesizes it from its
                // own readings (needs input, then the transcript status
                // word), so a remote row paints working/blocked/done from
                // the beat alone.
                badge: card
                    .badge
                    .or_else(|| synthesized_badge(card.needs_input, card.status.as_deref())),
                seen: card.seen,
                // The mux card's PR wins; the claim join's own `pr` falls
                // back, so a session no mux serves still carries a chip.
                pr: card.card_pr.or(card.pr),
                build: card.build.filter(|v| !v.is_null()),
                activity: card.activity.filter(|v| !v.is_null()),
                bindings: card.bindings.filter(|v| !v.is_null()),
                route: card.route,
                tool_counts: card.tool_calls.zip(card.tool_errors),
                ..Session::default()
            })
        })
        .collect()
}

/// The badge word a beat synthesizes for a session whose mux serves no card:
/// waiting on the user reads blocked, then the transcript status word maps
/// to the wire's three words. `quiet` and `unknown` stay None - a resting
/// row is the plain state, never a guessed one.
fn synthesized_badge(needs_input: Option<bool>, status: Option<&str>) -> Option<String> {
    if needs_input == Some(true) {
        return Some("blocked".to_string());
    }
    match status {
        Some("writing") => Some("working".to_string()),
        Some("parked") => Some("done".to_string()),
        _ => None,
    }
}

/// One session's beat-sampled activity ring: the same shape as the mux
/// server's 5s sampler, at beat cadence. `pushed` is the cumulative pair
/// the last pushed cell covered, so a beat counts the whole gap as one
/// interval.
#[derive(Default)]
struct BeatRing {
    pushed: (u64, u64),
    cells: std::collections::VecDeque<(u8, u8)>,
}

/// The ring cap, the same 8 cells the client paints.
const BEAT_RING_CELLS: usize = 8;

/// Sample one beat's sessions against `rings`, keyed by session id - the
/// same key the client's fold and the local sampler join on. A session the
/// beat stops naming loses its ring (its cells would age into a lie); a
/// fresh ring starts empty, and an empty ring publishes nothing.
fn sample_beat_rings(
    rings: &mut std::collections::HashMap<String, BeatRing>,
    sessions: &mut [Session],
) {
    let named: std::collections::HashSet<String> = sessions
        .iter()
        .filter_map(|s| s.session_id.clone())
        .collect();
    rings.retain(|key, _| named.contains(key));
    for s in sessions {
        let Some((calls, errors)) = s.tool_counts else {
            continue;
        };
        let Some(key) = s.session_id.clone() else {
            continue;
        };
        let ring = rings.entry(key).or_default();
        let cell = (
            calls.saturating_sub(ring.pushed.0).min(u8::MAX as u64) as u8,
            errors.saturating_sub(ring.pushed.1).min(u8::MAX as u64) as u8,
        );
        ring.pushed = (calls, errors);
        ring.cells.push_back(cell);
        while ring.cells.len() > BEAT_RING_CELLS {
            ring.cells.pop_front();
        }
        if s.activity.is_none() && !ring.cells.is_empty() {
            s.activity = Some(json!(ring.cells.iter().copied().collect::<Vec<_>>()));
        }
    }
}

fn opt_flag(v: Option<bool>) -> SqlValue {
    v.map_or(SqlValue::Null, |f| SqlValue::Integer(i64::from(f)))
}

fn opt_real(v: Option<f64>) -> SqlValue {
    v.map_or(SqlValue::Null, SqlValue::Real)
}

fn opt_int(v: Option<i64>) -> SqlValue {
    v.map_or(SqlValue::Null, SqlValue::Integer)
}

fn opt_text(v: &Option<String>) -> SqlValue {
    v.clone().map_or(SqlValue::Null, SqlValue::Text)
}

fn machine_row(machine: &Machine) -> (String, Vec<SqlValue>) {
    (
        format!(
            "INSERT OR REPLACE INTO fleet_machine ({MACHINE_COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
        ),
        vec![
            SqlValue::Text(machine.machine_id.clone()),
            SqlValue::Text(machine.host.clone()),
            SqlValue::Text(machine.owner.clone()),
            SqlValue::Text(machine.role.clone()),
            SqlValue::Integer(machine.beat_at),
            opt_real(machine.cpu),
            opt_real(machine.mem_used),
            opt_int(machine.mem_pressure),
            opt_real(machine.watts),
            opt_real(machine.gpu),
            opt_text(&machine.verdict),
            opt_int(machine.cap),
            opt_int(machine.ceiling),
            SqlValue::Integer(i64::from(machine.takes_work)),
        ],
    )
}

/// Write this machine's row alone, and move the side rows of its last beat
/// along, so they stay attached. A side row from an older beat stays behind.
pub fn touch(remote: &Remote, machine: &Machine) -> Result<(), ApiError> {
    remote.script(SCHEMA).map_err(ApiError)?;
    // Before the machine row: each step reads the beat this one replaces.
    let mut steps: Vec<_> = SIDE_TABLES
        .iter()
        .map(|table| {
            (
                format!(
                    "UPDATE {table} SET beat_at = ?2 WHERE machine_id = ?1 AND beat_at = \
                     (SELECT beat_at FROM fleet_machine WHERE machine_id = ?1)"
                ),
                vec![
                    SqlValue::Text(machine.machine_id.clone()),
                    SqlValue::Integer(machine.beat_at),
                ],
            )
        })
        .collect();
    steps.push(machine_row(machine));
    remote
        .transaction(&steps)
        .map(drop)
        .map_err(|(_, e)| ApiError(e))
}

/// Write this machine's row and replace its session rows, all or nothing.
/// Only rows keyed on `machine.machine_id` are touched.
pub fn publish(remote: &Remote, machine: &Machine, sessions: &[Session]) -> Result<(), String> {
    remote.script(SCHEMA)?;
    let id = SqlValue::Text(machine.machine_id.clone());
    let mut steps = vec![
        machine_row(machine),
        (
            format!(
                "INSERT OR REPLACE INTO fleet_sessions_read ({READ_COLUMNS}) \
                 VALUES (?1, ?2, ?2)"
            ),
            vec![id.clone(), SqlValue::Integer(machine.beat_at)],
        ),
    ];
    // Before the `fleet_session` delete: each carry reads the session row it
    // replaces. A live session's vendor lane does not change mid-session, so a
    // census that misses its provider keeps the last stamped route. The id
    // check keeps a reused worker name from inheriting another session's lane.
    for s in sessions {
        if let (None, Some(session)) = (&s.route, &s.session) {
            steps.push((
                "UPDATE fleet_route SET beat_at = ?3 WHERE machine_id = ?1 AND name = ?2 \
                 AND EXISTS (SELECT 1 FROM fleet_session f \
                 WHERE f.machine_id = ?1 AND f.name = ?2 AND f.session = ?4)"
                    .to_string(),
                vec![
                    id.clone(),
                    SqlValue::Text(s.name.clone()),
                    SqlValue::Integer(machine.beat_at),
                    SqlValue::Text(session.clone()),
                ],
            ));
        }
    }
    steps.extend([
        (
            "DELETE FROM fleet_session WHERE machine_id = ?1".to_string(),
            vec![id.clone()],
        ),
        (
            "DELETE FROM fleet_seat WHERE machine_id = ?1".to_string(),
            vec![id.clone()],
        ),
        (
            "DELETE FROM fleet_turn WHERE machine_id = ?1".to_string(),
            vec![id.clone()],
        ),
        (
            "DELETE FROM fleet_mark WHERE machine_id = ?1".to_string(),
            vec![id.clone()],
        ),
        (
            "DELETE FROM fleet_card WHERE machine_id = ?1".to_string(),
            vec![id.clone()],
        ),
        (
            "DELETE FROM fleet_login WHERE machine_id = ?1".to_string(),
            vec![id.clone()],
        ),
        (
            format!(
                "INSERT OR REPLACE INTO fleet_machine_facts ({FACTS_COLUMNS}) \
                 VALUES (?1, ?2, ?3, ?4)"
            ),
            vec![
                id.clone(),
                opt_text(&machine.display_name),
                SqlValue::Text(serde_json::to_string(&machine.lanes).unwrap_or_default()),
                SqlValue::Integer(machine.beat_at),
            ],
        ),
    ]);
    if let Some(login) = &machine.login {
        steps.push((
            format!("INSERT INTO fleet_login ({LOGIN_COLUMNS}) VALUES (?1, ?2, ?3)"),
            vec![
                id.clone(),
                SqlValue::Text(login.clone()),
                SqlValue::Integer(machine.beat_at),
            ],
        ));
    }
    for s in sessions {
        if s.has_mark() {
            steps.push((
                format!(
                    "INSERT OR REPLACE INTO fleet_mark ({MARK_COLUMNS}) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
                ),
                vec![
                    id.clone(),
                    SqlValue::Text(s.name.clone()),
                    opt_text(&s.workspace),
                    opt_flag(s.needs_input),
                    opt_flag(s.pinned),
                    opt_int(s.cost_cents),
                    opt_int(s.tokens),
                    opt_int(s.compactions),
                    SqlValue::Integer(machine.beat_at),
                ],
            ));
        }
        if s.has_turn() {
            steps.push((
                format!(
                    "INSERT OR REPLACE INTO fleet_turn ({TURN_COLUMNS}) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
                ),
                vec![
                    id.clone(),
                    SqlValue::Text(s.name.clone()),
                    opt_text(&s.last_message),
                    opt_text(&s.last_prompt),
                    opt_int(s.user_turns),
                    opt_text(&s.progress),
                    SqlValue::Integer(machine.beat_at),
                ],
            ));
        }
        if s.has_card() {
            let json = |v: &Option<Value>| {
                v.as_ref()
                    .map(|v| SqlValue::Text(v.to_string()))
                    .unwrap_or(SqlValue::Null)
            };
            steps.push((
                format!(
                    "INSERT OR REPLACE INTO fleet_card ({CARD_COLUMNS}) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
                ),
                vec![
                    id.clone(),
                    SqlValue::Text(s.name.clone()),
                    opt_text(&s.badge),
                    opt_flag(s.seen),
                    opt_int(s.pr),
                    json(&s.build),
                    json(&s.activity),
                    json(&s.bindings),
                    SqlValue::Integer(machine.beat_at),
                ],
            ));
        }
        steps.push((
            format!(
                "INSERT OR REPLACE INTO fleet_session ({SESSION_COLUMNS}) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
            ),
            vec![
                id.clone(),
                SqlValue::Text(s.name.clone()),
                opt_text(&s.session),
                opt_text(&s.harness),
                opt_text(&s.node),
                opt_text(&s.status),
                opt_int(s.age_s),
                opt_real(s.rss_mb),
                opt_text(&s.parent),
            ],
        ));
        if let Some(route) = &s.route {
            steps.push((
                format!(
                    "INSERT OR REPLACE INTO fleet_route ({ROUTE_COLUMNS}) \
                     VALUES (?1, ?2, ?3, ?4)"
                ),
                vec![
                    id.clone(),
                    SqlValue::Text(s.name.clone()),
                    SqlValue::Text(route.clone()),
                    SqlValue::Integer(machine.beat_at),
                ],
            ));
        }
        if !s.has_seat() {
            continue;
        }
        steps.push((
            format!(
                "INSERT OR REPLACE INTO fleet_seat ({SEAT_COLUMNS}) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
            ),
            vec![
                id.clone(),
                SqlValue::Text(s.name.clone()),
                opt_text(&s.session_id),
                opt_text(&s.model),
                opt_text(&s.model_basis),
                opt_text(&s.started_at),
                opt_text(&s.last_message_at),
                opt_text(&s.cwd),
                opt_text(&s.project),
                opt_text(&s.role),
                opt_int(s.context_pct),
                SqlValue::Integer(machine.beat_at),
            ],
        ));
    }
    // A session that left this beat loses its route row; carried and stamped
    // rows already hold this beat.
    steps.push((
        "DELETE FROM fleet_route WHERE machine_id = ?1 AND beat_at <> ?2".to_string(),
        vec![id.clone(), SqlValue::Integer(machine.beat_at)],
    ));
    remote.transaction(&steps).map(drop).map_err(|(_, e)| e)
}

fn real(v: &SqlValue) -> Option<f64> {
    match v {
        SqlValue::Real(r) => Some(*r),
        SqlValue::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

fn text(v: &SqlValue) -> Option<String> {
    v.text().map(str::to_string)
}

/// The machine a side-table row belongs to, when the row's beat is still
/// that machine's newest. A row from an older beat attaches to nothing.
fn current(machines: &[Machine], id: &Option<String>, beat: Option<i64>) -> Option<usize> {
    machines
        .iter()
        .position(|m| Some(&m.machine_id) == id.as_ref() && Some(m.beat_at) == beat)
}

/// What [`read`] answers: every machine, every session with its seat facts
/// joined on, and why the seat read failed when it did.
pub struct Fleet {
    pub machines: Vec<Machine>,
    pub sessions: Vec<Session>,
    pub seat_error: Option<String>,
}

/// The login the map holds for one host. The newest row with that name
/// answers, null or not, so an old row never lends its login to a new daemon.
pub fn login_of(remote: &Remote, host: &str) -> Option<String> {
    use fno_mail::address::normalize_host;
    let host = normalize_host(host);
    let reply = remote
        .execute(
            "SELECT m.host, l.login FROM fleet_machine m LEFT JOIN fleet_login l \
             ON l.machine_id = m.machine_id AND l.beat_at = m.beat_at \
             ORDER BY m.beat_at DESC",
            &[],
        )
        .ok()?;
    let row = reply.rows.iter().find(|r| {
        r.first()
            .and_then(text)
            .is_some_and(|name| normalize_host(&name) == host)
    })?;
    row.get(1).and_then(text)
}

/// Every machine row and every session row on the primary, each session
/// with its `fleet_seat` row when one exists. A seat whose session row is
/// gone, or whose beat is not its machine's newest, is dropped. A seat read
/// that fails leaves the sessions as read and names the failure in
/// `seat_error`.
pub fn read(remote: &Remote) -> Result<Fleet, String> {
    remote.script(SCHEMA)?;
    let machines = remote
        .execute(
            &format!("SELECT {MACHINE_COLUMNS} FROM fleet_machine ORDER BY owner, host"),
            &[],
        )?
        .rows
        .iter()
        .map(|r| Machine {
            machine_id: text(&r[0]).unwrap_or_default(),
            host: text(&r[1]).unwrap_or_default(),
            owner: text(&r[2]).unwrap_or_default(),
            role: text(&r[3]).unwrap_or_default(),
            beat_at: r[4].integer().unwrap_or(0),
            cpu: real(&r[5]),
            mem_used: real(&r[6]),
            mem_pressure: r[7].integer(),
            watts: real(&r[8]),
            gpu: real(&r[9]),
            verdict: text(&r[10]),
            cap: r[11].integer(),
            ceiling: r[12].integer(),
            takes_work: r[13].integer().unwrap_or(1) != 0,
            ..Machine::default()
        })
        .collect();
    let sessions = remote
        .execute(
            &format!("SELECT {SESSION_COLUMNS} FROM fleet_session ORDER BY machine_id, name"),
            &[],
        )?
        .rows
        .iter()
        .map(|r| Session {
            machine_id: text(&r[0]).unwrap_or_default(),
            name: text(&r[1]).unwrap_or_default(),
            session: text(&r[2]),
            harness: text(&r[3]),
            node: text(&r[4]),
            status: text(&r[5]),
            age_s: r[6].integer(),
            rss_mb: real(&r[7]),
            parent: text(&r[8]),
            ..Session::default()
        })
        .collect();
    let mut fleet = Fleet {
        machines,
        sessions,
        seat_error: None,
    };
    match remote.execute(&format!("SELECT {SEAT_COLUMNS} FROM fleet_seat"), &[]) {
        Ok(reply) => {
            for r in &reply.rows {
                let (machine_id, name) = (text(&r[0]), text(&r[1]));
                if current(&fleet.machines, &machine_id, r[11].integer()).is_none() {
                    continue;
                }
                let Some(s) = fleet.sessions.iter_mut().find(|s| {
                    Some(&s.machine_id) == machine_id.as_ref() && Some(&s.name) == name.as_ref()
                }) else {
                    continue;
                };
                s.session_id = text(&r[2]);
                s.model = text(&r[3]);
                s.model_basis = text(&r[4]);
                s.started_at = text(&r[5]);
                s.last_message_at = text(&r[6]);
                s.cwd = text(&r[7]);
                s.project = text(&r[8]);
                s.role = text(&r[9]);
                s.context_pct = r[10].integer();
            }
        }
        Err(error) => fleet.seat_error = Some(error),
    }
    let mut errors = Vec::new();
    match remote.execute(
        &format!("SELECT {FACTS_COLUMNS} FROM fleet_machine_facts"),
        &[],
    ) {
        Ok(reply) => {
            for r in &reply.rows {
                let Some(i) = current(&fleet.machines, &text(&r[0]), r[3].integer()) else {
                    continue;
                };
                let m = &mut fleet.machines[i];
                m.display_name = text(&r[1]);
                m.lanes = text(&r[2])
                    .and_then(|j| serde_json::from_str(&j).ok())
                    .unwrap_or_default();
            }
        }
        Err(error) => errors.push(error),
    }
    match remote.execute(
        &format!("SELECT {READ_COLUMNS} FROM fleet_sessions_read"),
        &[],
    ) {
        Ok(reply) => {
            for r in &reply.rows {
                let beat = r.get(2).and_then(SqlValue::integer);
                let at = current(&fleet.machines, &r.first().and_then(text), beat);
                if let Some(m) = at.and_then(|i| fleet.machines.get_mut(i)) {
                    m.sessions_read_at = r.get(1).and_then(SqlValue::integer);
                }
            }
        }
        Err(error) => errors.push(error),
    }
    match remote.execute(&format!("SELECT {LOGIN_COLUMNS} FROM fleet_login"), &[]) {
        Ok(reply) => {
            for r in &reply.rows {
                let beat = r.get(2).and_then(SqlValue::integer);
                let at = current(&fleet.machines, &r.first().and_then(text), beat);
                if let Some(m) = at.and_then(|i| fleet.machines.get_mut(i)) {
                    m.login = r.get(1).and_then(text);
                }
            }
        }
        Err(error) => errors.push(error),
    }
    match remote.execute(&format!("SELECT {TURN_COLUMNS} FROM fleet_turn"), &[]) {
        Ok(reply) => {
            for r in &reply.rows {
                let (machine_id, name) = (text(&r[0]), text(&r[1]));
                if current(&fleet.machines, &machine_id, r[6].integer()).is_none() {
                    continue;
                }
                let Some(s) = fleet.sessions.iter_mut().find(|s| {
                    Some(&s.machine_id) == machine_id.as_ref() && Some(&s.name) == name.as_ref()
                }) else {
                    continue;
                };
                s.last_message = text(&r[2]);
                s.last_prompt = text(&r[3]);
                s.user_turns = r[4].integer();
                s.progress = text(&r[5]);
            }
        }
        Err(error) => errors.push(error),
    }
    match remote.execute(&format!("SELECT {MARK_COLUMNS} FROM fleet_mark"), &[]) {
        Ok(reply) => {
            for r in &reply.rows {
                let (machine_id, name) = (text(&r[0]), text(&r[1]));
                if current(&fleet.machines, &machine_id, r[8].integer()).is_none() {
                    continue;
                }
                let Some(s) = fleet.sessions.iter_mut().find(|s| {
                    Some(&s.machine_id) == machine_id.as_ref() && Some(&s.name) == name.as_ref()
                }) else {
                    continue;
                };
                s.workspace = text(&r[2]);
                s.needs_input = r[3].integer().map(|n| n != 0);
                s.pinned = r[4].integer().map(|n| n != 0);
                s.cost_cents = r[5].integer();
                s.tokens = r[6].integer();
                s.compactions = r[7].integer();
            }
        }
        Err(error) => errors.push(error),
    }
    match remote.execute(&format!("SELECT {CARD_COLUMNS} FROM fleet_card"), &[]) {
        Ok(reply) => {
            let json = |v: &SqlValue| text(v).and_then(|s| serde_json::from_str::<Value>(&s).ok());
            for r in &reply.rows {
                let (machine_id, name) = (text(&r[0]), text(&r[1]));
                let beat = r.get(8).and_then(SqlValue::integer);
                if current(&fleet.machines, &machine_id, beat).is_none() {
                    continue;
                }
                let Some(s) = fleet.sessions.iter_mut().find(|s| {
                    Some(&s.machine_id) == machine_id.as_ref() && Some(&s.name) == name.as_ref()
                }) else {
                    continue;
                };
                s.badge = r.get(2).and_then(text);
                s.seen = r.get(3).and_then(SqlValue::integer).map(|n| n != 0);
                s.pr = r.get(4).and_then(SqlValue::integer);
                s.build = r.get(5).and_then(json);
                s.activity = r.get(6).and_then(json);
                s.bindings = r.get(7).and_then(json);
            }
        }
        Err(error) => errors.push(error),
    }
    match remote.execute(&format!("SELECT {ROUTE_COLUMNS} FROM fleet_route"), &[]) {
        Ok(reply) => {
            for r in &reply.rows {
                let (machine_id, name) = (text(&r[0]), text(&r[1]));
                let beat = r.get(3).and_then(SqlValue::integer);
                if current(&fleet.machines, &machine_id, beat).is_none() {
                    continue;
                }
                let Some(s) = fleet.sessions.iter_mut().find(|s| {
                    Some(&s.machine_id) == machine_id.as_ref() && Some(&s.name) == name.as_ref()
                }) else {
                    continue;
                };
                s.route = r.get(2).and_then(text);
            }
        }
        Err(error) => errors.push(error),
    }
    if !errors.is_empty() {
        errors.extend(fleet.seat_error.take());
        fleet.seat_error = Some(errors.join("; "));
    }
    Ok(fleet)
}

/// The map as JSON: one entry per machine with `fresh`, `age_s`, `local`
/// and its sessions. A child whose parent prefix matches a session on any
/// machine gets `parent_at` naming that session and host.
pub fn map_json(
    machines: &[Machine],
    sessions: &[Session],
    local_id: &str,
    now: i64,
    fresh_s: i64,
) -> Value {
    map_json_as(machines, sessions, local_id, now, fresh_s, demo_host())
}

fn map_json_as(
    machines: &[Machine],
    sessions: &[Session],
    local_id: &str,
    now: i64,
    fresh_s: i64,
    demo: Option<String>,
) -> Value {
    let parent_at = |prefix: &str| {
        sessions.iter().find_map(|p| {
            let id = p.session.as_deref()?;
            (!prefix.is_empty() && id.starts_with(prefix)).then(|| {
                let host = machines
                    .iter()
                    .find(|m| m.machine_id == p.machine_id)
                    .map_or("?", |m| m.host.as_str());
                format!("{}@{host}", p.name)
            })
        })
    };
    let rows: Vec<Value> = machines
        .iter()
        .map(|m| {
            let age = (now - m.beat_at).max(0);
            let mut row = serde_json::to_value(m).unwrap_or_else(|_| json!({}));
            row["fresh"] = json!(age <= fresh_s);
            row["age_s"] = json!(age);
            if let Some(obj) = row.as_object_mut() {
                let age = m.sessions_read_at.map(|at| (now - at).max(0));
                obj.insert("sessions_age_s".into(), json!(age));
            }
            row["local"] = json!(m.machine_id == local_id);
            if m.machine_id == local_id {
                if let (Some(demo), Some(obj)) = (&demo, row.as_object_mut()) {
                    obj.insert("host".into(), json!(demo));
                }
            }
            row["sessions"] = sessions
                .iter()
                .filter(|s| s.machine_id == m.machine_id)
                .map(|s| {
                    let mut v = serde_json::to_value(s).unwrap_or_else(|_| json!({}));
                    v["parent_at"] = json!(s.parent.as_deref().and_then(|p| parent_at(p)));
                    v
                })
                .collect();
            row
        })
        .collect();
    json!({"machines": rows, "fresh_s": fresh_s})
}

/// The text rendering: one block per machine, sessions indented under it.
pub fn render(map: &Value) -> String {
    let mut out = Vec::new();
    if let Some(notice) = map.get("notice").and_then(Value::as_str) {
        out.push(notice.to_string());
    }
    if let Some(error) = map.get("error").and_then(Value::as_str) {
        out.push(format!("primary unreadable: {error}"));
    }
    for m in map["machines"].as_array().into_iter().flatten() {
        out.push(machine_line(m));
        for s in m["sessions"].as_array().into_iter().flatten() {
            out.push(format!("    {}", session_line(s)));
        }
    }
    out.join("\n")
}

fn pct(v: &Value) -> String {
    v.as_f64()
        .map_or("-".into(), |f| format!("{:.0}%", f * 100.0))
}

/// The paint name of the local machine: `FNO_DEMO_HOST` when set, so a demo
/// shot never carries the live host.
fn demo_host() -> Option<String> {
    std::env::var("FNO_DEMO_HOST")
        .ok()
        .filter(|h| !h.is_empty())
}

pub fn machine_line(m: &Value) -> String {
    let s = |k: &str| m[k].as_str().unwrap_or("-").to_string();
    let online = if m["fresh"].as_bool() == Some(true) {
        "online".to_string()
    } else {
        format!("offline {}s", m["age_s"].as_i64().unwrap_or(0))
    };
    let cap = match (m["cap"].as_i64(), m["ceiling"].as_i64()) {
        (Some(c), Some(ceil)) => format!("cap {c}/{ceil}"),
        _ => "cap -".into(),
    };
    let watts = m["watts"]
        .as_f64()
        .map_or("-".into(), |w| format!("{w:.0}W"));
    // A small beat keeps the machine fresh over older session facts.
    let read = m
        .pointer("/sessions_age_s")
        .and_then(Value::as_i64)
        .filter(|age| *age > DEFAULT_FRESH_S)
        .map_or(String::new(), |age| {
            format!(" · sessions read {}m ago", age / 60)
        });
    format!(
        "{host} ({owner}, {role}) {online} · cpu {cpu} · mem {mem} · {watts} · {verdict} · {cap} · {takes}{read}",
        host = s("host"),
        owner = s("owner"),
        role = s("role"),
        cpu = pct(&m["cpu"]),
        mem = pct(&m["mem_used"]),
        verdict = s("verdict"),
        takes = if m["takes_work"].as_bool() == Some(false) {
            "takes no work"
        } else {
            "takes work"
        },
    )
}

pub fn session_line(s: &Value) -> String {
    let t = |k: &str| s[k].as_str().unwrap_or("-");
    let age = s["age_s"]
        .as_i64()
        .map_or("-".into(), |a| format!("{}m", a / 60));
    let mut line = format!(
        "{} {} {} {} {}",
        t("name"),
        t("harness"),
        t("node"),
        t("status"),
        age
    );
    if let Some(parent) = s["parent_at"].as_str() {
        line.push_str(&format!(" <- {parent}"));
    }
    line
}

/// The resident publisher: one beat every [`INTERVAL`], one in flight, off
/// the daemon's own loop. The beat's rings are in-memory only: a daemon
/// restart starts empty and they refill over beats.
#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    last_touch: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
    rings: Arc<Mutex<std::collections::HashMap<String, BeatRing>>>,
}

fn primary() -> Option<Remote> {
    crate::store_remote::configured().unwrap_or_else(|error| {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| eprintln!("fleet-beacon: {error}"));
        None
    })
}

fn report(error: &str) {
    // An unreachable primary repeats every beat; say it once.
    static UNREACHABLE: std::sync::Once = std::sync::Once::new();
    if crate::store_remote::is_unreachable(error) {
        UNREACHABLE.call_once(|| eprintln!("fleet-beacon: {error}"));
    } else {
        eprintln!("fleet-beacon: {error}");
    }
}

/// Take the turn of a beat: its interval has passed and no other beat runs.
/// The two beats share `in_flight`, because both write the machine row.
fn take_turn(last: &Mutex<Option<Instant>>, interval: Duration, in_flight: &AtomicBool) -> bool {
    let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|tick| tick.elapsed() < interval) || in_flight.swap(true, Ordering::SeqCst)
    {
        return false;
    }
    *last = Some(Instant::now());
    true
}

/// The small beat, for the time between two full ones.
pub fn maybe_touch(arm: &Arm, home: AgentsHome) {
    let Some(remote) = primary() else { return };
    if !take_turn(&arm.last_touch, TOUCH_INTERVAL, &arm.in_flight) {
        return;
    }
    let flag = Arc::clone(&arm.in_flight);
    std::thread::spawn(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "fleet_touch", TOUCH_INTERVAL);
        let machine = local_machine(&home, chrono::Utc::now().timestamp());
        if let Err(error) = touch(&remote, &machine) {
            report(&error.0);
        }
    });
}

pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    let Some(remote) = primary() else { return };
    if !take_turn(&arm.last_tick, INTERVAL, &arm.in_flight) {
        return;
    }
    let flag = Arc::clone(&arm.in_flight);
    let rings = Arc::clone(&arm.rings);
    std::thread::spawn(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag.clone(), "fleet_beacon", INTERVAL);
        let (machine, mut sessions) =
            with_top(local_machine(&home, chrono::Utc::now().timestamp()));
        {
            let mut rings = rings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sample_beat_rings(&mut rings, &mut sessions);
        }
        if let Err(error) = publish(&remote, &machine, &sessions) {
            report(&error);
        }
    });
}

const USAGE: &str =
    "fno agent fleet top --machines [--json] [--since <dur>] [--takes-work on|off]\n\n\
Every machine on the shared primary (store.remote_url) and its sessions. A machine \
whose newest beat is older than --since (default 5m) shows offline. --takes-work \
off makes the spawn gate on THIS machine refuse new agent work; the next beat \
publishes the flag. With no store.remote_url this machine shows alone.";

/// `fno-agent census --workers --machines ...`, which the public
/// `fno agent fleet top --machines` execs.
pub fn run(args: &[String]) -> i32 {
    let mut as_json = false;
    let mut fresh_s = DEFAULT_FRESH_S;
    let mut toggle: Option<bool> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--machines" => {}
            "--json" | "-J" => as_json = true,
            "--since" => match it
                .next()
                .and_then(|v| crate::duration::parse_duration_secs(v))
            {
                Some(secs) => fresh_s = secs as i64,
                None => {
                    eprintln!("fno agent fleet top --machines: --since needs a duration like 5m");
                    return 2;
                }
            },
            "--takes-work" => match it.next().map(String::as_str) {
                Some("on") => toggle = Some(true),
                Some("off") => toggle = Some(false),
                _ => {
                    eprintln!("fno agent fleet top --machines: --takes-work needs on or off");
                    return 2;
                }
            },
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            other => {
                eprintln!("fno agent fleet top --machines: unknown flag {other}");
                return 2;
            }
        }
    }
    let home = AgentsHome::from_env();
    if let Some(on) = toggle {
        if let Err(e) = set_takes_work(&home, on) {
            eprintln!(
                "fno agent fleet top --machines: cannot write {}: {e}",
                takes_work_path(&home).display()
            );
            return 1;
        }
    }
    let now = chrono::Utc::now().timestamp();
    let local = local_machine(&home, now);
    let map = match crate::store_remote::configured() {
        Ok(Some(remote)) => match read(&remote) {
            Ok(mut fleet) => {
                // A toggle shows at once on this machine, before the next beat.
                if let Some(row) = fleet
                    .machines
                    .iter_mut()
                    .find(|m| m.machine_id == local.machine_id)
                {
                    row.takes_work = local.takes_work;
                }
                let mut map = map_json(
                    &fleet.machines,
                    &fleet.sessions,
                    &local.machine_id,
                    now,
                    fresh_s,
                );
                map["remote"] = json!(remote.url());
                if let Some(error) = fleet.seat_error {
                    map["seat_error"] = json!(error);
                }
                map
            }
            Err(error) => {
                let mut map = alone(&local, now, fresh_s);
                map["error"] = json!(error);
                map
            }
        },
        Ok(None) => {
            let mut map = alone(&local, now, fresh_s);
            map["notice"] = json!(NO_REMOTE_NOTICE);
            map
        }
        Err(error) => {
            let mut map = alone(&local, now, fresh_s);
            map["error"] = json!(error);
            map
        }
    };
    if as_json {
        println!("{}", serde_json::to_string_pretty(&map).unwrap_or_default());
    } else {
        println!("{}", render(&map));
    }
    0
}

/// This machine alone, with its local sessions.
fn alone(local: &Machine, now: i64, fresh_s: i64) -> Value {
    let (local, sessions) = with_top(local.clone());
    map_json(
        std::slice::from_ref(&local),
        &sessions,
        &local.machine_id,
        now,
        fresh_s,
    )
}

#[cfg(test)]
#[path = "fleet_beacon_tests.rs"]
mod tests;
