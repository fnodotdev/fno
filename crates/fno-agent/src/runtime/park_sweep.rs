//! Which sessions are parked on a person, and has the thing they wait on
//! happened?
//!
//! The stop gate parks such a session with no timer, so a lost wake would
//! strand it. Each tick this arm compares every current park with the local
//! stores and wakes a session whose wait is over: its question closed, its
//! freeze lifted, or a new head landed on its branch. It costs no model turn
//! and no GitHub read while nothing changed.

use serde::Deserialize;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use crate::event_store::EventQuery;
use crate::owner_ladder::{unanswered, HolderBeat};
use crate::paths::AgentsHome;
use crate::question_ladder::RaiseError;
use crate::watch_expiry::{
    host_facts, HostFacts, MAX_WAKES, RETRY_AFTER_MS, TURN_REPORTS, WAKE_EVENT,
};

const GATE_EVENT: &str = "loop_check_question_gate";
const CLOSED_EVENT: &str = "operator_question_closed";
/// How far back a park is looked for. A session that waits longer than this
/// is its lead's to settle.
const WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// The answer mails its asker at once, so the sweep leaves the asker this
/// long to start the turn that mail bought.
const ASKER_MAIL_MS: i64 = 2 * 60 * 1000;
const RENEW_BELOW_MS: i64 = 60 * 60 * 1000;
/// How long a settled question park keeps holding after its last close:
/// the asker's mail and wakes fire after the close (two minutes, then
/// three five minutes apart), and a sweep inside that window would reap
/// the row the wakes are about to lift.
const SETTLED_HOLD_MS: i64 = 60 * 60 * 1000;

/// The `question_id` of a receipt that opened no question: the park was said
/// to its live lead, or the user already answered for it.
const SETTLED: &str = "none";

/// Why a pass over the parks did not finish.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SweepError {
    #[error("the park records could not be read: {0}")]
    Read(String),
    #[error("wake delivery failed for {session} via {via}")]
    Wake { session: String, via: &'static str },
    #[error(transparent)]
    Raise(#[from] RaiseError),
    #[error("wake receipt not stored: {0}")]
    Receipt(String),
    #[error("a card was not closed: {0}")]
    Close(String),
}

/// One session's newest park, with nothing after it that ended it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Park {
    pub event_id: String,
    /// The harness session id, which the registry and the claims key on. A
    /// session that resumed under a new id carries that one.
    pub session_id: String,
    /// The ids the session had before this one.
    former: Vec<String>,
    run_id: String,
    pub node: String,
    /// A question id, `lead` or `freeze`.
    pub on: String,
    pr: Option<u64>,
    /// The repo of `pr`, as the stop gate resolved it.
    repo: Option<String>,
    branch: String,
    cwd: String,
    /// The lead a `lead` park waits under.
    lead_session: Option<String>,
    ts_ms: i64,
}

impl Park {
    /// Whether `id` names this session, now or before it resumed.
    pub(crate) fn is(&self, id: &str) -> bool {
        self.session_id == id || self.former.iter().any(|old| old == id)
    }
}

#[derive(Deserialize)]
struct Row {
    #[serde(rename = "type")]
    kind: String,
    ts: String,
    #[serde(default)]
    data: RowData,
}

#[derive(Deserialize, Default)]
struct RowData {
    session_id: Option<String>,
    harness_session_id: Option<String>,
    gate: Option<String>,
    held: Option<Vec<String>>,
    node: Option<String>,
    pr: Option<u64>,
    repo: Option<String>,
    state: Option<String>,
    branch: Option<String>,
    sha: Option<String>,
    cwd: Option<String>,
    lead_session: Option<String>,
    reason: Option<String>,
    question_id: Option<String>,
    answer: Option<String>,
    duplicate_of: Option<String>,
    watch_event_id: Option<String>,
    subject: Option<String>,
    class: Option<String>,
    blocks: Option<Vec<String>>,
    options: Option<Vec<serde_json::Value>>,
    rung: Option<serde_json::Value>,
    scope: Option<String>,
    holder_session: Option<String>,
    name: Option<String>,
}

impl RowData {
    /// Whether this question is the user's to answer, and not a lead's.
    fn is_for_the_user(&self) -> bool {
        crate::question_ladder::rung_is_user(self.rung.as_ref())
            && !crate::question_ladder::is_machine_blocker(
                self.subject.as_deref(),
                self.class.as_deref().unwrap_or(""),
                self.options.as_ref().is_some_and(|all| !all.is_empty()),
            )
    }

    /// The nodes a question is about: its own, and the ones it blocks.
    fn nodes(&self) -> Vec<String> {
        let blocks = self.blocks.iter().flatten();
        blocks.chain(&self.node).cloned().collect()
    }

    /// The one Close mapping for a close row, shared by both journal readers.
    fn close(&mut self, at_ms: i64) -> Close {
        Close {
            answer: self.answer.take().unwrap_or_default(),
            reason: self.reason.take().unwrap_or_default(),
            duplicate_of: self.duplicate_of.take(),
            at_ms,
        }
    }
}

fn rows(journal: &Path, query: &EventQuery) -> Result<Vec<(String, i64, Row)>, SweepError> {
    Ok(crate::watch_expiry::journal_rows(journal, query)
        .map_err(SweepError::Read)?
        .into_iter()
        .filter_map(|(line, stored)| {
            let row: Row = serde_json::from_str(&line).ok()?;
            let ts_ms = crate::event_store::parse_rfc3339_ms(&row.ts)?;
            Some((crate::watch_expiry::event_id(&stored), ts_ms, row))
        })
        .collect())
}

/// The user's own questions in a snapshot text, one row a line.
fn users_questions(text: &str) -> impl Iterator<Item = RowData> + '_ {
    text.lines()
        .filter_map(|line| serde_json::from_str::<Row>(line).ok())
        .map(|row| row.data)
        .filter(RowData::is_for_the_user)
}

fn since(types: &[&str], since_ms: i64) -> EventQuery {
    EventQuery {
        since_ms: Some(since_ms),
        ..EventQuery::of_types(types)
    }
}

/// Parks already seen to have ended. An ended park never comes back, so one
/// read settles it for the life of the process.
static ENDED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

fn settle(event_id: &str) {
    ENDED
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(event_id.to_string());
}

/// Every session parked on a person right now.
pub(crate) fn current_parks(home: &AgentsHome, now_ms: i64) -> Result<Vec<Park>, SweepError> {
    let journal = crate::daemon::global_events_path(home);
    let query = since(&[GATE_EVENT], now_ms.saturating_sub(WINDOW_MS));
    let mut parks: Vec<Park> = rows(&journal, &query)?
        .into_iter()
        .filter(|(_, _, row)| {
            row.kind == GATE_EVENT && row.data.gate.as_deref() == Some("person_park")
        })
        .filter_map(|(event_id, ts_ms, row)| park_of(event_id, ts_ms, row.data))
        .collect();
    if parks.is_empty() {
        return Ok(parks);
    }
    let registry = crate::state::load_registry(&home.registry_json())
        .map_err(|error| SweepError::Read(format!("registry: {error}")))?;
    follow_resumes(&mut parks, &registry);
    let mut latest: BTreeMap<String, Park> = BTreeMap::new();
    for park in parks {
        if latest
            .get(&park.session_id)
            .map_or(true, |old| park.ts_ms >= old.ts_ms)
        {
            latest.insert(park.session_id.clone(), park);
        }
    }
    let mut out = Vec::new();
    for park in latest.into_values() {
        let mut ended = ENDED.lock().unwrap_or_else(|error| error.into_inner());
        if ended.contains(&park.event_id) {
            continue;
        }
        if has_ended(home, &journal, &park)? {
            ended.insert(park.event_id);
            continue;
        }
        out.push(park);
    }
    Ok(out)
}

/// The parks that should hold a registry row in the hourly clean-up: the
/// current parks whose wait is still open. A question park leaves when its
/// question settled: it closed (answered or withdrawn), or the wait moved
/// to a standing twin that no longer stands open, and the close that
/// settled it is an hour old. A `lead` or `freeze` park stays while the
/// park itself is current. A failed read keeps the default: a failed first
/// read leaves no parks, a failed questions read keeps the lead and freeze
/// parks, whose hold never consults that journal, and drops the question
/// parks, and either way the error rides back so the summary records it.
pub(crate) fn sweep_keeps(home: &AgentsHome, now_ms: i64) -> (Vec<Park>, Option<SweepError>) {
    let mut parks = match current_parks(home, now_ms) {
        Ok(parks) => parks,
        Err(error) => return (Vec::new(), Some(error)),
    };
    if parks.is_empty() {
        return (parks, None);
    }
    let (closed, open_now) = match settled_questions(home, now_ms) {
        Ok(pair) => pair,
        Err(error) => {
            parks.retain(|park| matches!(park.on.as_str(), "lead" | "freeze"));
            return (parks, Some(error));
        }
    };
    parks.retain(|park| match park.on.as_str() {
        "lead" | "freeze" => true,
        on => !settled(&closed, &open_now, on, now_ms),
    });
    (parks, None)
}

/// The closes in the window (first one wins), and the questions that stand
/// open now, with no age bound: a twin asked before the window still holds
/// the wait on it.
fn settled_questions(
    home: &AgentsHome,
    now_ms: i64,
) -> Result<(HashMap<String, Close>, HashSet<String>), SweepError> {
    let index = crate::provider_cap::questions_path(home);
    let query = since(&[CLOSED_EVENT], now_ms.saturating_sub(WINDOW_MS));
    let mut closed: HashMap<String, Close> = HashMap::new();
    for (_, ts_ms, mut row) in rows(&index, &query)? {
        if row.kind != CLOSED_EVENT {
            continue;
        }
        let Some(id) = row.data.question_id.take() else {
            continue;
        };
        closed.entry(id).or_insert(row.data.close(ts_ms));
    }
    let journals = std::slice::from_ref(&index);
    let open_now: HashSet<String> = crate::needs::open_questions_raw(journals)
        .lines()
        .filter_map(|line| serde_json::from_str::<Row>(line).ok())
        .filter_map(|row| row.data.question_id)
        .collect();
    Ok((closed, open_now))
}

/// Whether a question's wait is over: the question itself must have a
/// close, and the twin that stands after the duplicate chain must no
/// longer be open, whatever its age. A settle inside `SETTLED_HOLD_MS` of
/// its last close is not over yet: the asker's wakes fire after the
/// close, and a sweep in that window must not reap the row they lift.
fn settled(
    closed: &HashMap<String, Close>,
    open_now: &HashSet<String>,
    question: &str,
    now_ms: i64,
) -> bool {
    if !closed.contains_key(question) {
        return false;
    }
    let stands =
        crate::question_clear::standing_twin(question, &|id| closed.get(id)?.duplicate_of.clone());
    if !(closed.contains_key(&stands) || !open_now.contains(&stands)) {
        return false;
    }
    // The last close that settled the wait: the twin's, when it resolved
    // the chain later than the question's own.
    [question, stands.as_str()]
        .iter()
        .filter_map(|id| closed.get(*id))
        .map(|close| close.at_ms)
        .max()
        .is_some_and(|at| now_ms.saturating_sub(at) >= SETTLED_HOLD_MS)
}

/// Give each park the id its session has now. A session that resumed under a
/// new id keeps its row, and the row lists the ids it had before.
fn follow_resumes(parks: &mut [Park], registry: &crate::state::Registry) {
    let id_of = crate::watch_expiry::registry_session_id;
    let current: HashSet<&str> = registry.entries.iter().filter_map(id_of).collect();
    let resumed: HashMap<&str, &crate::state::RegistryEntry> = registry
        .entries
        .iter()
        .flat_map(|row| {
            let former = row.predecessor_session_ids.iter();
            former.map(move |old| (old.as_str(), row))
        })
        .filter(|(old, _)| !current.contains(old))
        .collect();
    for park in parks {
        let Some(row) = resumed.get(park.session_id.as_str()) else {
            continue;
        };
        if let Some(now) = id_of(row) {
            park.former.clone_from(&row.predecessor_session_ids);
            park.session_id = now.to_string();
        }
    }
}

/// The parks whose session does no work now: a wake on its way takes the
/// seat back before the turn it buys reports in.
pub(crate) fn idle_parks(home: &AgentsHome, now_ms: i64) -> Result<Vec<Park>, SweepError> {
    let mut parks = current_parks(home, now_ms)?;
    let Some(oldest) = parks.iter().map(|park| park.ts_ms).min() else {
        return Ok(parks);
    };
    let global = crate::daemon::global_events_path(home);
    let woken: HashSet<String> = rows(&global, &since(&[WAKE_EVENT], oldest))?
        .into_iter()
        .filter(|(_, _, row)| row.kind == WAKE_EVENT && row.data.question_id.is_none())
        .filter_map(|(_, _, row)| row.data.watch_event_id)
        .collect();
    parks.retain(|park| !woken.contains(&park.event_id));
    Ok(parks)
}

fn park_of(event_id: String, ts_ms: i64, data: RowData) -> Option<Park> {
    let run_id = data.session_id?;
    Some(Park {
        event_id,
        session_id: data
            .harness_session_id
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| run_id.clone()),
        former: Vec::new(),
        run_id,
        node: data.node.unwrap_or_default(),
        on: data.held?.into_iter().next()?,
        pr: data.pr,
        repo: data.repo,
        branch: data.branch.unwrap_or_default(),
        cwd: data.cwd.unwrap_or_default(),
        lead_session: data.lead_session,
        ts_ms,
    })
}

/// A later stop of the same run ends a park, and so does a later turn: a
/// session whose host dies inside that turn writes no stop, and a park that
/// outlived it would hold its node with nobody there. A repeated ruling wait
/// does not end one: the session still waits.
fn has_ended(home: &AgentsHome, journal: &Path, park: &Park) -> Result<bool, SweepError> {
    for id in std::iter::once(&park.session_id).chain(&park.former) {
        let turns = EventQuery {
            session_id: Some(id.clone()),
            ..since(TURN_REPORTS, park.ts_ms)
        };
        let worked = rows(&home.events_jsonl(), &turns)?
            .into_iter()
            .any(|(_, ts_ms, row)| {
                ts_ms > park.ts_ms
                    && TURN_REPORTS.contains(&row.kind.as_str())
                    && row.data.session_id.as_deref() == Some(id.as_str())
                    && row.data.state.as_deref() == Some("working")
            });
        if worked {
            return Ok(true);
        }
    }
    let query = EventQuery {
        session_id: Some(park.run_id.clone()),
        ..since(
            &[
                "loop_check",
                crate::watch_expiry::WATCH_IDLE,
                "termination",
                "mission_complete",
            ],
            park.ts_ms,
        )
    };
    Ok(rows(journal, &query)?.into_iter().any(|(_, ts_ms, row)| {
        ts_ms > park.ts_ms
            && row.data.session_id.as_deref() == Some(park.run_id.as_str())
            && match row.kind.as_str() {
                "termination" => row.data.reason.as_deref() != Some("DoneAwaitingRuling"),
                "loop_check" | "loop_check_watch_idle" | "mission_complete" => true,
                _ => false,
            }
    }))
}

/// What ended the wait, and when. `at_ms` is `None` when the record carries
/// no stamp, as a lifted freeze does not.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Over {
    text: String,
    at_ms: Option<i64>,
}

/// The facts one park is judged on.
struct Facts {
    /// Who holds the scope of a recorded lead that handed its team on.
    successor: Option<Successor>,
    /// A live lead mailed this worker after it parked.
    lead_mailed: bool,
    over: Option<Over>,
    host: HostFacts,
    /// The stamps of the wakes this park already got.
    wakes: Vec<i64>,
    /// A blocker was already raised for this park.
    raised: bool,
    /// Its live lead was told about it.
    told: bool,
    holder: HolderBeat,
    interval: i64,
    asked_by_itself: bool,
    /// What the user was asked about the park's node.
    user: UserAsk,
}

/// Where the user's own questions about one node stand.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum UserAsk {
    #[default]
    Never,
    Open,
    /// When the last of them closed.
    Closed(i64),
}

/// The live lead that took over from a park's recorded lead.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Successor {
    /// Where its mail goes: the session id, else the row name.
    to: String,
    /// When it took the scope. Its beats count from here.
    since_ms: i64,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Hold,
    Wake(String),
    /// The lead let two beats pass and is live, so it gets one mail and no row.
    Tell,
    /// The lead is gone, or the freeze is the user's to lift, so the park
    /// becomes a question.
    Raise,
    /// Every wake landed and no turn followed.
    Unanswered,
    /// The registry lost the session, so no wake can reach it.
    NoRow,
}

fn step(park: &Park, facts: &Facts, now_ms: i64) -> Step {
    let turn = facts.host.turn.map(|(_, at)| at);
    let Some(over) = &facts.over else {
        // A blocker lands on a node's lead, so a park with no node has nobody
        // to climb to.
        let waits_on_a_lead =
            matches!(park.on.as_str(), "lead" | "freeze") && !park.node.is_empty();
        if !waits_on_a_lead
            || facts.raised
            // The wait is the user's, so a lead has no order to give.
            || facts.user == UserAsk::Open
            // A lead that is there wrote to this worker since it parked.
            || (park.on == "lead" && facts.lead_mailed)
            || !two_beats_missed(park, facts, now_ms)
        {
            return Step::Hold;
        }
        // Only the user lifts a freeze, so no lead is told to.
        let lead_is_live =
            park.on == "lead" && park.lead_session.is_some() && facts.holder != HolderBeat::Gone;
        return match (lead_is_live, facts.told) {
            (true, false) => Step::Tell,
            (false, false) => Step::Raise,
            (false, true) if park.on == "lead" => Step::Raise,
            (_, true) => Step::Hold,
        };
    };
    let Some(last) = facts.wakes.iter().copied().max() else {
        let mail_first =
            facts.asked_by_itself && over.at_ms.is_some_and(|at| now_ms - at < ASKER_MAIL_MS);
        return if mail_first {
            Step::Hold
        } else {
            Step::Wake(over.text.clone())
        };
    };
    if turn.map_or(true, |turn| turn > last) || now_ms - last < RETRY_AFTER_MS {
        Step::Hold
    } else if facts.wakes.len() < MAX_WAKES {
        Step::Wake(over.text.clone())
    } else if facts.raised {
        Step::Hold
    } else {
        Step::Unanswered
    }
}

/// A lead that is gone has missed its beats already. No lead ends a freeze, so
/// a park on one waits both beats whoever leads its node. The user's answer
/// gives the lead something to act on, so its beats count from there.
fn two_beats_missed(park: &Park, facts: &Facts, now_ms: i64) -> bool {
    let since = match facts.user {
        UserAsk::Closed(at_ms) => park.ts_ms.max(at_ms),
        UserAsk::Never | UserAsk::Open => park.ts_ms,
    };
    // A successor gets its own two beats from the time it took the scope.
    let since = facts
        .successor
        .as_ref()
        .map_or(since, |next| since.max(next.since_ms));
    let arrived = since / 1000;
    let holder = match park.on.as_str() {
        "freeze" => HolderBeat::Live(None),
        _ => facts.holder,
    };
    let arrived = match holder {
        HolderBeat::Gone => arrived,
        HolderBeat::Live(_) => arrived + facts.interval,
    };
    unanswered(arrived, holder, facts.interval, now_ms / 1000)
}

struct Close {
    /// Empty for a withdrawal.
    answer: String,
    /// Why it closed with no answer, in the closer's words.
    reason: String,
    duplicate_of: Option<String>,
    at_ms: i64,
}

impl Close {
    /// `with no <what>`, then the closer's reason when it gave one.
    fn with_no(&self, what: &str) -> String {
        match self.reason.trim().trim_end_matches('.') {
            "" => format!("with no {what}"),
            reason => format!("with no {what}: {reason}"),
        }
    }
}

/// The stores the parks are compared with, read once per pass.
struct Records {
    closed: HashMap<String, Close>,
    asked: HashSet<String>,
    askers: HashMap<String, String>,
    /// The nodes the user has a question open on.
    user_waits: HashSet<String>,
    /// The user's questions a close can end, each with the nodes it names.
    user_asks: HashMap<String, Vec<String>>,
    /// Landed pushes: branch, sha, pusher, stamp.
    pushes: Vec<(String, String, Option<String>, i64)>,
    /// Receipts by park: wake stamps, and the question a raise opened.
    wakes: HashMap<String, Vec<i64>>,
    raises: HashMap<String, (String, i64)>,
    /// Hand-offs: who gave up which scope, when.
    vacated: Vec<(String, String, i64)>,
    /// When a row name was last promoted.
    promoted: HashMap<String, i64>,
    /// The bus, for the mail a live lead sent a parked worker.
    bus: Vec<serde_json::Value>,
    /// Each session's row name, another address its mail can carry.
    names: HashMap<String, String>,
    hosts: BTreeMap<String, HostFacts>,
    teams: Result<Vec<crate::territory::Team>, crate::territory::TerritoryUnknown>,
    /// Each lead's beat, read once however many parks wait under it.
    beats: RefCell<HashMap<String, HolderBeat>>,
}

impl Records {
    fn read(home: &AgentsHome, parks: &[Park], now_ms: i64) -> Result<Self, SweepError> {
        let oldest = parks.iter().map(|park| park.ts_ms).min().unwrap_or(now_ms);
        let global = crate::daemon::global_events_path(home);
        let mut records = Records {
            closed: HashMap::new(),
            asked: HashSet::new(),
            askers: HashMap::new(),
            user_waits: HashSet::new(),
            user_asks: HashMap::new(),
            pushes: Vec::new(),
            wakes: HashMap::new(),
            raises: HashMap::new(),
            vacated: Vec::new(),
            promoted: HashMap::new(),
            bus: Vec::new(),
            names: HashMap::new(),
            hosts: host_facts(home, now_ms).map_err(|e| SweepError::Read(e.to_string()))?,
            teams: crate::territory::live_teams(&home.registry_json()),
            beats: RefCell::default(),
        };
        let index = crate::provider_cap::questions_path(home);
        // A question can wait on the user for months, so the open ones have no
        // age bound. The snapshot keeps them and reads only the new rows.
        let journals = std::slice::from_ref(&index);
        for ask in users_questions(&crate::needs::open_questions_raw(journals)) {
            records.user_waits.extend(ask.nodes());
        }
        let questions = rows(
            &index,
            &since(&["operator_question", CLOSED_EVENT], now_ms - WINDOW_MS),
        )?;
        for (_, ts_ms, mut row) in questions {
            let Some(id) = row.data.question_id.take() else {
                continue;
            };
            match row.kind.as_str() {
                CLOSED_EVENT => {
                    records.closed.entry(id).or_insert(row.data.close(ts_ms));
                }
                "operator_question" => {
                    records.asked.insert(id.clone());
                    // A row that climbs is written again, so the newest one
                    // says whose the question is.
                    if row.data.is_for_the_user() {
                        records.user_asks.insert(id.clone(), row.data.nodes());
                    } else {
                        records.user_asks.remove(&id);
                    }
                    if let Some(asker) = row.data.session_id {
                        records.askers.insert(id, asker);
                    }
                }
                _ => {}
            }
        }
        // A question older than the window can close after a park began. Its
        // lead gets the same two beats, so the snapshot names its nodes.
        let late: HashSet<String> = records
            .closed
            .iter()
            .filter(|(id, close)| close.at_ms > oldest && !records.asked.contains(*id))
            .map(|(id, _)| id.clone())
            .collect();
        if !late.is_empty() {
            for ask in users_questions(&crate::needs::question_journals_raw(journals)) {
                if let Some(id) = ask.question_id.as_ref().filter(|id| late.contains(*id)) {
                    records.user_asks.insert(id.clone(), ask.nodes());
                }
            }
        }
        let types = [WAKE_EVENT, crate::gate::ci_cadence::PUSH_EVENT];
        for (_, ts_ms, row) in rows(&global, &since(&types, oldest))? {
            if row.kind == WAKE_EVENT {
                let Some(id) = row.data.watch_event_id else {
                    continue;
                };
                match row.data.question_id {
                    Some(question) => {
                        records.raises.insert(id, (question, ts_ms));
                    }
                    None => records.wakes.entry(id).or_default().push(ts_ms),
                }
            } else if let (Some(branch), Some(sha)) = (row.data.branch, row.data.sha) {
                records
                    .pushes
                    .push((branch, sha, row.data.session_id, ts_ms));
            }
        }
        records.read_handoffs(home, parks, oldest)?;
        Ok(records)
    }

    /// What a `lead` park's verdict needs beyond the live teams: the hand-offs
    /// since the oldest park, the mail bus and the row names.
    fn read_handoffs(
        &mut self,
        home: &AgentsHome,
        parks: &[Park],
        oldest: i64,
    ) -> Result<(), SweepError> {
        if !parks.iter().any(|park| park.on == "lead") {
            return Ok(());
        }
        let types = ["agent_role_vacated", "agent_team_vacated", "agent_promoted"];
        for journal in crate::tick_ledger::journals(home) {
            for (_, ts_ms, row) in rows(&journal, &since(&types, oldest))? {
                if row.kind == "agent_promoted" {
                    if let Some(name) = row.data.name {
                        let at = self.promoted.entry(name).or_insert(ts_ms);
                        *at = (*at).max(ts_ms);
                    }
                } else if let (Some(old), Some(scope)) = (row.data.holder_session, row.data.scope) {
                    self.vacated.push((old, scope, ts_ms));
                }
            }
        }
        let dot_fno = home.root().parent().unwrap_or_else(|| home.root());
        if let Some(bus_dir) = crate::mail_paths::bus_log_path(dot_fno).parent() {
            // Every retained segment: a rotation must not hide a lead's mail.
            self.bus = fno_mail::log::read_bus_segments(&bus_dir.join("messages.jsonl"));
        }
        if let Ok(registry) = crate::state::load_registry(&home.registry_json()) {
            let id_of = crate::watch_expiry::registry_session_id;
            self.names = registry
                .entries
                .iter()
                .filter_map(|row| Some((id_of(row)?.to_string(), row.name.clone())))
                .collect();
        }
        Ok(())
    }

    /// Who took over from `lead`: the live holder of the scope it gave up, else
    /// (the scope was split again) the deepest live team that holds the node.
    fn successor(&self, lead: &str, park: &Park) -> Option<Successor> {
        let teams = self.teams.as_ref().ok()?;
        let canon = |scope: &str| crate::territory::canonical_scope(scope);
        let (_, scope, gave_up) = self
            .vacated
            .iter()
            .filter(|(old, _, _)| old == lead)
            .max_by_key(|(_, _, at)| *at)?;
        let scope = canon(scope);
        let same = teams
            .iter()
            .find(|team| team.scope == scope && team.holder_session.as_deref() != Some(lead));
        let (team, since_ms) = match same {
            Some(team) => {
                let left = self
                    .vacated
                    .iter()
                    .filter(|(_, held, _)| canon(held) == scope)
                    .map(|(_, _, at)| *at)
                    .max();
                let took = self.promoted.get(&team.holder).copied();
                (team, left.into_iter().chain(took).max()?)
            }
            None => {
                let cwd = Path::new(&park.cwd);
                let entries = crate::territory::graph_entries(cwd).ok()?;
                let projects = Ok(crate::territory::workspace_paths(cwd));
                let (owners, _) = crate::territory::node_owners(teams, &entries, &projects);
                let team = crate::owner_ladder::owning_team(&park.node, teams, &owners)?;
                (team, *gave_up)
            }
        };
        Some(Successor {
            to: team
                .holder_session
                .clone()
                .unwrap_or_else(|| team.holder.clone()),
            since_ms,
        })
    }

    /// Whether a lead that is live now mailed this worker after it parked.
    fn lead_mailed(&self, park: &Park) -> bool {
        let Ok(teams) = self.teams.as_ref() else {
            return false;
        };
        let handle = |id: &str| crate::identity::canonical_handle(id);
        let leads: HashSet<String> = teams
            .iter()
            .flat_map(|team| {
                let session = team.holder_session.clone();
                let short = session.as_deref().map(handle);
                [Some(team.holder.clone()), session, short]
            })
            .flatten()
            .collect();
        let worker: HashSet<String> = std::iter::once(&park.session_id)
            .chain(&park.former)
            .flat_map(|id| {
                [
                    Some(id.clone()),
                    Some(handle(id)),
                    self.names.get(id).cloned(),
                ]
            })
            .flatten()
            .collect();
        self.bus.iter().any(|row| {
            let field = |key| crate::bus_read::str_field(row, key);
            // A peer on another host is addressed `name@host`.
            let to = field("to");
            let to = to.split_once('@').map_or(to, |(name, _)| name);
            field("kind") == "send"
                && worker.contains(to)
                && (leads.contains(field("from")) || leads.contains(field("from_session")))
                && crate::event_store::parse_rfc3339_ms(field("ts"))
                    .is_some_and(|at| at > park.ts_ms)
        })
    }

    /// The close that ends a wait on `question`. A duplicate carries no answer
    /// of its own, so its wait moves to the twin that stands.
    fn answered(&self, question: &str, node: &str) -> Option<Over> {
        let first = self.closed.get(question)?;
        let stands = crate::question_clear::standing_twin(question, &|id| {
            self.closed.get(id)?.duplicate_of.clone()
        });
        let mut shown = crate::numbers::display(question);
        let twin = stands != question;
        if twin {
            shown = format!(
                "{shown}, the question you parked on, is a duplicate of {}. That one",
                crate::numbers::display(&stands)
            );
        } else {
            shown.push_str(", the question you parked on,");
        }
        let close = match self.closed.get(&stands) {
            Some(close) => close,
            None if self.asked.contains(&stands) => return None,
            None => {
                return Some(Over {
                    text: format!(
                        "{shown} is not on this machine, so no answer can reach you. Ask again \
                         if you still need one."
                    ),
                    at_ms: Some(first.at_ms),
                })
            }
        };
        let answer = close.answer.trim();
        Some(Over {
            text: match (answer.is_empty(), twin) {
                (false, _) => {
                    format!("{shown} is answered: {answer}\nAct on it and continue {node}.")
                }
                (true, true) => format!(
                    "{shown} closed {}. Ask again if you still need one.",
                    close.with_no("answer")
                ),
                (true, false) => format!(
                    "{shown} closed {}. Continue {node}, or ask again.",
                    close.with_no("answer")
                ),
            },
            at_ms: Some(close.at_ms),
        })
    }

    fn user_ask(&self, node: &str) -> UserAsk {
        if self.user_waits.contains(node) {
            return UserAsk::Open;
        }
        self.user_asks
            .iter()
            .filter(|(_, nodes)| nodes.iter().any(|held| held == node))
            .filter_map(|(id, _)| self.closed.get(id))
            .map(|close| close.at_ms)
            .max()
            .map_or(UserAsk::Never, UserAsk::Closed)
    }

    /// Whether a question was opened about this park.
    fn raised(&self, park: &Park) -> bool {
        self.raises
            .get(&park.event_id)
            .is_some_and(|(question, _)| question != SETTLED)
    }

    /// The reply to the blocker raised about a park.
    fn lead_reply(&self, blocker: &str) -> Option<Over> {
        let close = self.closed.get(blocker)?;
        let shown = crate::numbers::display(blocker);
        let answer = close.answer.trim();
        Some(Over {
            text: if answer.is_empty() {
                format!(
                    "{shown}, the blocker raised about your wait, closed {}. Ask your lead \
                     for your next order.",
                    close.with_no("reply")
                )
            } else {
                format!(
                    "The reply to {shown}, the blocker raised about your wait: {answer}\n\
                     It answers that blocker only. It approves nothing else."
                )
            },
            at_ms: Some(close.at_ms),
        })
    }

    fn over(&self, home: &AgentsHome, park: &Park) -> Option<Over> {
        let pushed = self.pushes.iter().find(|(branch, _, pusher, at)| {
            !branch.is_empty()
                && *branch == park.branch
                && *at > park.ts_ms
                && !pusher.as_deref().is_some_and(|id| park.is(id))
        });
        if let Some((_, sha, _, at)) = pushed {
            return Some(Over {
                text: format!(
                    "Another session pushed a new head {} to your branch. Read it, then \
                     continue {}.",
                    sha.chars().take(10).collect::<String>(),
                    park.node
                ),
                at_ms: Some(*at),
            });
        }
        // The lift says more than the close of the card about it, so it goes
        // first.
        let lifted = |pr| crate::merge_freeze::lifted(home, pr, park.repo.as_deref());
        if park.on == "freeze" && park.pr.is_some_and(lifted) {
            return Some(Over {
                text: format!(
                    "The merge freeze you parked on is lifted. Continue {}.",
                    park.node
                ),
                at_ms: None,
            });
        }
        // The reply to a blocker the machine raised answers that blocker. It
        // ends a wait on a lead or a freeze, and never an open question: no
        // worker reads a lead's "resumed" as the user's yes.
        let reply = || self.lead_reply(&self.raises.get(&park.event_id)?.0);
        if let Some(over) = matches!(park.on.as_str(), "lead" | "freeze")
            .then(reply)
            .flatten()
        {
            return Some(over);
        }
        match park.on.as_str() {
            "lead" | "freeze" => None,
            question => self.answered(question, &park.node),
        }
    }

    fn facts(&self, home: &AgentsHome, park: &Park) -> Facts {
        let recorded = match (&self.teams, park.lead_session.as_deref()) {
            (Ok(teams), Some(lead)) => *self
                .beats
                .borrow_mut()
                .entry(lead.to_string())
                .or_insert_with(|| {
                    crate::question_ladder::holder_beat(
                        teams,
                        lead,
                        &crate::tick_ledger::journals(home),
                    )
                }),
            // An unreadable registry proves no missed beat, so only the
            // interval cap counts.
            (Err(_), _) => HolderBeat::Live(None),
            (Ok(_), None) => HolderBeat::Gone,
        };
        let successor = match (&recorded, park.lead_session.as_deref()) {
            (HolderBeat::Gone, Some(lead)) => self.successor(lead, park),
            _ => None,
        };
        let holder = match (&successor, &self.teams) {
            (Some(next), Ok(teams)) => crate::question_ladder::holder_beat(
                teams,
                &next.to,
                &crate::tick_ledger::journals(home),
            ),
            _ => recorded,
        };
        // A lead told before the hand-off was the old one.
        let told_after = successor.as_ref().map_or(i64::MIN, |next| next.since_ms);
        let told = self
            .raises
            .get(&park.event_id)
            .is_some_and(|(_, at)| *at >= told_after);
        // A successor with no session id still has its team.
        let holder = match (holder, &successor) {
            (HolderBeat::Gone, Some(_)) => HolderBeat::Live(None),
            (holder, _) => holder,
        };
        Facts {
            successor,
            lead_mailed: self.lead_mailed(park),
            over: self.over(home, park),
            // A session that has not reported since it resumed reported last
            // under an earlier id.
            host: std::iter::once(&park.session_id)
                .chain(park.former.iter().rev())
                .find_map(|id| self.hosts.get(id))
                .cloned()
                .unwrap_or_default(),
            wakes: self.wakes.get(&park.event_id).cloned().unwrap_or_default(),
            raised: self.raised(park),
            told,
            holder,
            interval: crate::lead_verdict_inputs::checkin_interval_secs(Path::new(&park.cwd)),
            asked_by_itself: self.askers.get(&park.on).is_some_and(|id| park.is(id)),
            user: self.user_ask(&park.node),
        }
    }
}

/// Who sits in a parked session's seat.
#[derive(Debug, PartialEq, Eq)]
enum Seat {
    Kept,
    /// Somebody stopped it, or another session holds its node.
    Gone,
    /// The registry has no row for it, so no wake has an address.
    NoRow,
}

/// Keeps the claim of a kept seat alive as a side effect, because a park
/// outlives any lease. The claim of a session with no row lapses on its own,
/// so its node is free again.
fn seat(registry: &crate::state::Registry, park: &Park, now_ms: i64) -> Seat {
    let row = registry
        .entries
        .iter()
        .find(|e| crate::watch_expiry::registry_session_id(e) == Some(park.session_id.as_str()));
    if row.is_some_and(|entry| entry.stop.is_some()) {
        return Seat::Gone;
    }
    let kept = if row.is_some() {
        Seat::Kept
    } else {
        Seat::NoRow
    };
    if park.node.is_empty() {
        return kept;
    }
    // The row alone decides, so no liveness verdict is paid for.
    let key = format!("node:{}", park.node);
    let claim = match crate::claim_store::read(&key, None) {
        Ok(Some(claim)) => claim,
        Ok(None) => return kept,
        Err(error) => {
            eprintln!("park sweep: claim {key} not read: {error}");
            return kept;
        }
    };
    if !claim.session_id.as_deref().is_some_and(|id| park.is(id)) {
        return Seat::Gone;
    }
    if kept == Seat::Kept
        && claim
            .expires_at
            .is_some_and(|at| at - now_ms < RENEW_BELOW_MS)
    {
        let lease = crate::gate::loopcheck::PARK_LEASE_MS;
        if let Err(error) = crate::claims::renew(&claim.key, &claim.holder, lease, None) {
            eprintln!("park sweep: {} not renewed: {error}", claim.key);
        }
    }
    kept
}

pub(crate) fn run_pass(home: &AgentsHome) -> Result<(), SweepError> {
    run_pass_with(
        home,
        crate::watch_expiry::millis_now(),
        &mut crate::burn_watch::run_command,
    )
}

/// `runner` is injected so a test records the wakes instead of sending them.
fn run_pass_with(
    home: &AgentsHome,
    now_ms: i64,
    runner: crate::burn_watch::Runner<'_>,
) -> Result<(), SweepError> {
    let closed = close_ended_holds(home, now_ms);
    let parks = current_parks(home, now_ms)?;
    if parks.is_empty() {
        return closed;
    }
    let registry = crate::state::load_registry(&home.registry_json())
        .map_err(|error| SweepError::Read(format!("registry: {error}")))?;
    let records = Records::read(home, &parks, now_ms)?;
    let emitter =
        crate::events::EventEmitter::new(crate::daemon::global_events_path(home), "daemon");
    let mut first_error = closed.err();
    for park in &parks {
        let mut successor = None;
        let next = match seat(&registry, park, now_ms) {
            Seat::Gone => continue,
            Seat::Kept => {
                let facts = records.facts(home, park);
                let next = step(park, &facts, now_ms);
                successor = facts.successor;
                next
            }
            Seat::NoRow if park.node.is_empty() => {
                // No node means no lead to raise to, so it is said once.
                eprintln!(
                    "park sweep: {} is parked with no registry row and no node",
                    park.session_id
                );
                settle(&park.event_id);
                continue;
            }
            Seat::NoRow if records.raised(park) => Step::Hold,
            Seat::NoRow => Step::NoRow,
        };
        // A finished node needs nobody, so its session gets no wake and
        // nothing is raised about it.
        if next != Step::Hold
            && crate::gate::loopcheck::node_is_done(Path::new(&park.cwd), &park.node)
        {
            settle(&park.event_id);
            continue;
        }
        if park.on == "lead" && matches!(next, Step::Tell | Step::Raise) && user_holds(home, park) {
            continue;
        }
        let sent = match next {
            Step::Hold => continue,
            Step::NoRow => raise_no_row(park, &mut *runner),
            Step::Wake(text) => wake(park, &text, &mut *runner),
            Step::Tell => tell_lead(park, successor.as_ref(), &mut *runner),
            Step::Raise => raise_missed_beats(home, park, &mut *runner),
            Step::Unanswered => raise_no_turn(
                &park.node,
                &park.session_id,
                Path::new(&park.cwd),
                &mut *runner,
            )
            .map(Receipt::Raised)
            .map_err(SweepError::from),
        };
        match sent {
            Ok(receipt) => {
                if let Err(error) = emitter.emit(WAKE_EVENT, &receipt.row(park)) {
                    first_error.get_or_insert(SweepError::Receipt(error.to_string()));
                }
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Whether a hold that only the user releases stops this park's node or PR. A
/// hold whose setter no record names is not one, so its lead still hears.
fn user_holds(home: &AgentsHome, park: &Park) -> bool {
    use crate::pr_admission::{live_hold, HoldSetter};
    let graph = crate::graph_get::default_graph_path();
    let repo = park.repo.as_deref();
    let on_pr = |pr| {
        crate::merge_freeze::holds_pr(home, pr, repo)
            || repo
                .and_then(|slug| live_hold(Path::new(&park.cwd), slug, pr))
                .is_some_and(|hold| hold.setter == HoldSetter::User)
    };
    crate::question_intake::holds_set_by_user(&park.node, &graph) || park.pr.is_some_and(on_pr)
}

/// Close each card about a hold of the user's that is over. The user can lift
/// a hold in chat, and then nobody answers its card. The close carries no
/// answer, so a new hold asks again.
fn close_ended_holds(home: &AgentsHome, now_ms: i64) -> Result<(), SweepError> {
    let ended: Vec<(String, String)> = crate::question_ladder::open_hold_cards(home)
        .into_iter()
        .filter(|(_, key)| hold_stands(home, key) == Some(false))
        .map(|(qid, _)| (qid, "the hold ended".to_string()))
        .collect();
    if ended.is_empty() {
        return Ok(());
    }
    let index = crate::provider_cap::questions_path(home);
    let (_, errors) =
        crate::question_sweep::close_questions(&index, &ended, now_ms / 1000, "park-sweep");
    match errors.into_iter().next() {
        Some(error) => Err(SweepError::Close(error)),
        None => Ok(()),
    }
}

/// Whether the hold a card's key names still stands. `None` when no record
/// answers, and then the card stays.
fn hold_stands(home: &AgentsHome, key: &str) -> Option<bool> {
    if let Some(lift) = key.strip_prefix("freeze-") {
        return crate::merge_freeze::stands(home, lift);
    }
    match key.strip_prefix("hold-")?.split_once('#') {
        Some((slug, tail)) => {
            let (pr, id) = tail.split_once('-')?;
            crate::pr_admission::hold_stands(slug, pr.parse().ok()?, id)
        }
        None => {
            let graph = crate::graph_get::default_graph_path();
            crate::question_intake::node_hold_stands(key, &graph)
        }
    }
}

/// What one act on a park leaves behind.
enum Receipt {
    Woken(bool, &'static str),
    /// No question was opened, and this park needs none.
    Settled(&'static str),
    Raised(String),
}

impl Receipt {
    fn row(&self, park: &Park) -> serde_json::Value {
        let (delivered, via, reason) = match self {
            Receipt::Woken(delivered, via) => (*delivered, *via, "the wait on a person is over"),
            Receipt::Settled(via) => (false, *via, "its live lead or the user already knows"),
            Receipt::Raised(_) => (false, "durable", "raised to the node's lead"),
        };
        let mut row = serde_json::json!({
            "session_id": park.session_id,
            "node": park.node,
            "watch_event_id": park.event_id,
            "blocker": "person",
            "task_id": null,
            // A park has no bound; the field is required of every receipt.
            "expires_at_ms": 0,
            "delivered": delivered,
            "via": via,
            "reason": reason,
        });
        let question = match self {
            Receipt::Woken(..) => None,
            Receipt::Settled(_) => Some(SETTLED),
            Receipt::Raised(question) => Some(question.as_str()),
        };
        if let Some(question) = question {
            if let Some(fields) = row.as_object_mut() {
                fields.insert("question_id".into(), serde_json::json!(question));
            }
        }
        row
    }
}

fn wake(
    park: &Park,
    text: &str,
    runner: crate::burn_watch::Runner<'_>,
) -> Result<Receipt, SweepError> {
    let (delivered, via) = crate::burn_watch::wake_with_text(
        &park.session_id,
        false,
        text,
        crate::burn_watch::SENDER,
        runner,
    );
    if crate::burn_watch::wake_reached(delivered, via) {
        Ok(Receipt::Woken(delivered, via))
    } else {
        Err(SweepError::Wake {
            session: park.session_id.clone(),
            via,
        })
    }
}

/// How long a park has lasted, in minutes until two hours have passed.
fn parked_for(park: &Park) -> String {
    let minutes = (crate::watch_expiry::millis_now() - park.ts_ms) / 60_000;
    if minutes < 120 {
        format!("{minutes} min")
    } else {
        format!("{} h", minutes / 60)
    }
}

/// Say a park to the live lead it waits on. The lead knows its own order, so
/// this is one mail and never a question row.
fn tell_lead(
    park: &Park,
    successor: Option<&Successor>,
    runner: crate::burn_watch::Runner<'_>,
) -> Result<Receipt, SweepError> {
    let lead = successor
        .map(|next| next.to.as_str())
        .or(park.lead_session.as_deref())
        .unwrap_or("");
    let text = format!(
        "The worker on {} ({}) waits on your order. It is parked for {}, and two of your \
         beats passed with no word to it. Mail it its next order, or stop it.",
        park.node,
        park.session_id,
        parked_for(park)
    );
    let (delivered, via) =
        crate::burn_watch::wake_with_text(lead, false, &text, crate::burn_watch::SENDER, runner);
    if crate::burn_watch::wake_reached(delivered, via) {
        Ok(Receipt::Settled(via))
    } else {
        Err(SweepError::Wake {
            session: lead.to_string(),
            via,
        })
    }
}

fn raise_missed_beats(
    home: &AgentsHome,
    park: &Park,
    runner: crate::burn_watch::Runner<'_>,
) -> Result<Receipt, SweepError> {
    let waited = parked_for(park);
    if park.on != "freeze" {
        return crate::question_ladder::raise_blocker(
            Path::new(&park.cwd),
            &crate::question_ladder::Blocker {
                node: Some(&park.node),
                key: &format!("park-{}", short(&park.event_id)),
                what: &format!(
                    "The worker on {} is parked on an order from its lead.",
                    park.node
                ),
                because: &format!(
                    "It has waited {waited}. The sweep counted its lead's beats and found no \
                     mail to it from a live lead."
                ),
                unblock: &format!("Give the worker on {} its next order", park.node),
                tried: "The daemon read the lead's beats, the mail bus and the worker's turns.",
                why: "A parked worker gets its answer from a lead that is there",
                user_hold: None,
            },
            runner,
        )
        .map(Receipt::Raised)
        .map_err(SweepError::from);
    }
    // One freeze stops many workers and outlives their parks, so its card is
    // keyed on the freeze and its answer settles every park.
    let lift = park
        .pr
        .and_then(|pr| crate::merge_freeze::lift_name(home, pr, park.repo.as_deref()))
        .ok_or_else(|| SweepError::Read("no record names the merge freeze".into()))?;
    let key = format!("freeze-{lift}");
    if crate::question_ladder::blocker_answered(None, &key) {
        return Ok(Receipt::Settled("answered"));
    }
    crate::question_ladder::raise_blocker(
        Path::new(&park.cwd),
        &crate::question_ladder::Blocker {
            node: Some(&park.node),
            key: &key,
            what: &format!("The worker on {} is parked on a merge freeze.", park.node),
            because: &format!("It has waited {waited}, and the freeze still stands."),
            unblock: "Lift the merge freeze, or keep it",
            tried: "The daemon read the freeze record and the worker's turns.",
            why: "A freeze stops this work until the user lifts it",
            user_hold: Some("the merge freeze"),
        },
        runner,
    )
    .map(Receipt::Raised)
    .map_err(SweepError::from)
}

/// Raise a park whose session the registry no longer names.
fn raise_no_row(park: &Park, runner: crate::burn_watch::Runner<'_>) -> Result<Receipt, SweepError> {
    crate::question_ladder::raise_blocker(
        Path::new(&park.cwd),
        &crate::question_ladder::Blocker {
            node: Some(&park.node),
            key: &format!("no-row-{}", short(&park.event_id)),
            what: &format!(
                "Session {} is parked on {} and has no registry row.",
                park.session_id, park.node
            ),
            because: "The daemon wakes a session by its registry row, so no answer can reach it.",
            unblock: &format!(
                "Resume session {}, or give {} to another worker",
                park.session_id, park.node
            ),
            tried: "The daemon read the registry and the node's claim.",
            why: "A session that cannot be woken does not hold its node in silence",
            user_hold: None,
        },
        runner,
    )
    .map(Receipt::Raised)
    .map_err(SweepError::from)
}

/// Raise a session that got every wake and started no turn. The question id
/// comes back so the caller's receipt can name it.
pub(crate) fn raise_no_turn(
    node: &str,
    session_id: &str,
    cwd: &Path,
    runner: crate::burn_watch::Runner<'_>,
) -> Result<String, RaiseError> {
    crate::question_ladder::raise_blocker(
        cwd,
        &crate::question_ladder::Blocker {
            node: Some(node),
            key: &format!("no-turn-{}", short(session_id)),
            what: &format!("Session {session_id} on {node} does not start a turn."),
            because: "Three wakes landed five minutes apart and no turn followed.",
            unblock: &format!("Resume session {session_id}, or give {node} to another worker"),
            tried: "The daemon sent the wake three times and read the session's turn reports.",
            why: "A session that cannot be woken does not hold its node in silence",
            user_hold: None,
        },
        runner,
    )
}

fn short(id: &str) -> String {
    id.trim_start_matches("sha256:").chars().take(12).collect()
}

#[cfg(test)]
#[path = "park_sweep_tests.rs"]
mod tests;
