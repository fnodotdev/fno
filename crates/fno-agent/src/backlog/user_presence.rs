//! Whether the user is here, away or unknown, measured from the newest typed
//! turn in any chat and the newest board answer.
//!
//! Invariant: this answer only decides whether to notify the user. It is never
//! an input to a permission, a clear, a merge or an authority check, and never
//! to `UserHours`.
//!
//! `sample` walks transcripts and writes `user-presence.json`; only the
//! attention arm calls it. `read` merges that file, the away override and the
//! peer rows, and every gate calls it. `exchange` shares one row per machine
//! over the shared backlog.

use crate::paths::AgentsHome;
use crate::store_remote::{Remote, SqlValue};
use crate::you_threads::YouInputs;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// A signal younger than this reads as here.
pub(crate) const HERE_SECS: i64 = 60 * 60;
/// A sample or a peers file older than this says nothing.
const STALE_SECS: i64 = 5 * 60;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Presence {
    Here {
        age_s: i64,
        basis: String,
    },
    Away {
        age_s: Option<i64>,
        basis: String,
        until: Option<i64>,
    },
    Unknown {
        why: String,
    },
}

impl Presence {
    pub(crate) fn is_away(&self) -> bool {
        matches!(self, Presence::Away { .. })
    }
}

/// One beat's measurement on this machine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Sample {
    pub sampled_at: i64,
    pub signal_at: Option<i64>,
    pub basis: String,
    /// The chat of the counted typed turn; empty for a board answer.
    pub signal_session: String,
    /// The newest typed turn that did not count: no lead holds its chat and
    /// no witnessed Enter binds it.
    pub uncounted_at: Option<i64>,
    /// The source that could not be read.
    pub failed: Option<String>,
    /// Lead or operator chats whose log is nowhere on disk.
    pub missing_logs: usize,
    /// When the present absence began; kept through `Unknown`.
    pub away_since: Option<i64>,
    /// The newest return: when the absence began and when it ended.
    pub returned: Option<Return>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Return {
    pub away_since: i64,
    pub returned_at: i64,
}

/// The user's newest explicit word: away until a time, or back (`until` none).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Word {
    pub set_at: i64,
    pub until: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PeerRow {
    pub machine_id: String,
    pub host: String,
    pub seen_at: Option<i64>,
    pub basis: String,
    pub away_until: Option<i64>,
    pub set_at: Option<i64>,
    pub back: bool,
    pub beat_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Peers {
    pub exchanged_at: i64,
    pub rows: Vec<PeerRow>,
}

/// A source this machine could not read, and why.
#[derive(Debug)]
pub(crate) struct Unread(pub(crate) String);

impl Unread {
    fn new(source: &str, why: impl std::fmt::Display) -> Self {
        Unread(format!("{source} ({why})"))
    }
}

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn sample_path(home: &AgentsHome) -> PathBuf {
    home.root().join("user-presence.json")
}

fn peers_path(home: &AgentsHome) -> PathBuf {
    home.root().join("user-presence-peers.json")
}

fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, Unread> {
    let text = std::fs::read_to_string(path).map_err(|e| Unread(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| Unread(e.to_string()))
}

fn store(path: &Path, value: &impl Serialize) {
    if let Err(e) = crate::state::write_json_atomic(path, value) {
        eprintln!("user-presence: {}: {e}", path.display());
    }
}

pub(crate) fn span(secs: i64) -> String {
    match secs.max(0) {
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 172_800 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// The decision, from what the three files say. `shared` is true when a shared
/// backlog is configured.
pub(crate) fn decide(
    now: i64,
    sample: &Result<Sample, Unread>,
    word: Option<Word>,
    peers: Option<&Peers>,
    shared: bool,
) -> Presence {
    let rows = peers.map(|p| p.rows.as_slice()).unwrap_or_default();
    let word = rows
        .iter()
        .filter_map(|r| {
            let set_at = r.set_at?;
            let until = if r.back { None } else { r.away_until };
            Some(Word { set_at, until })
        })
        .chain(word)
        .max_by_key(|w| w.set_at);
    let local: Result<&Sample, Unread> = match sample {
        Err(e) => Err(Unread::new("no presence sample", e)),
        Ok(s) if now - s.sampled_at > STALE_SECS => Err(Unread(format!(
            "the presence sample is {} old",
            span(now - s.sampled_at)
        ))),
        Ok(s) => match &s.failed {
            Some(source) => Err(Unread(format!("{source} could not be read"))),
            None => Ok(s),
        },
    };
    let mut signals: Vec<(i64, String)> = rows
        .iter()
        .filter_map(|r| Some((r.seen_at?, format!("{} on {}", r.basis, r.host))))
        .collect();
    if let Ok(s) = &local {
        if let Some(at) = s.signal_at {
            signals.push((at, s.basis.clone()));
        }
    }
    if let Some(Word {
        set_at,
        until: None,
    }) = word
    {
        signals.push((set_at, "set by command".to_string()));
    }
    let newest = signals.into_iter().max_by_key(|(at, _)| *at);
    let age = newest.as_ref().map(|(at, _)| (now - at).max(0));
    if let Some(Word {
        until: Some(until), ..
    }) = word
    {
        if until > now {
            return Presence::Away {
                age_s: age,
                basis: "set by command".to_string(),
                until: Some(until),
            };
        }
    }
    let basis = newest.map(|(_, basis)| basis).unwrap_or_default();
    if let Some(age_s) = age.filter(|a| *a < HERE_SECS) {
        return Presence::Here { age_s, basis };
    }
    let missing = match local {
        Err(Unread(why)) => return Presence::Unknown { why },
        Ok(s) => s.missing_logs,
    };
    if missing > 0 {
        return Presence::Unknown {
            why: format!("{missing} lead or operator chat(s) have no log"),
        };
    }
    if shared && peers.map_or(true, |p| now - p.exchanged_at > STALE_SECS) {
        return Presence::Unknown {
            why: "the shared backlog store has not reported the other machines".to_string(),
        };
    }
    Presence::Away {
        age_s: age,
        basis,
        until: None,
    }
}

fn shared_store() -> bool {
    !matches!(crate::store_remote::configured(), Ok(None))
}

fn read_at(home: &AgentsHome, now: i64) -> Presence {
    let word = crate::agents_config::away_word_at(&home.root().join("user-away.json"));
    let peers = load::<Peers>(&peers_path(home)).ok();
    decide(
        now,
        &load(&sample_path(home)),
        word,
        peers.as_ref(),
        shared_store(),
    )
}

/// Whether the user is here now. Reads files only.
pub(crate) fn read(home: &AgentsHome) -> Presence {
    read_at(home, crate::provider_cap::now_epoch_secs())
}

/// [`read`] for the machine's own agents home.
pub(crate) fn away() -> bool {
    AgentsHome::from_env_opt().is_some_and(|home| read(&home).is_away())
}

/// The one line the check-in, the command and a held notice print.
pub(crate) fn line(presence: &Presence, now: i64) -> String {
    match presence {
        Presence::Here { age_s, basis } => {
            format!("user: here, last seen {} ago ({basis})", span(*age_s))
        }
        Presence::Away {
            until: Some(until), ..
        } => format!(
            "user: away until {} (set by command)",
            local_clock(*until, now)
        ),
        Presence::Away { age_s, basis, .. } => {
            let seen = match age_s {
                Some(age) => format!("last seen {} ago ({basis})", span(*age)),
                None => "no turn or answer in the last two days".to_string(),
            };
            format!(
                "user: away, {seen}. Rule what you may (D3744), file only what the user alone can do, start nothing that needs the user."
            )
        }
        Presence::Unknown { why } => {
            format!("user: unknown: {why}. Notices go out as usual.")
        }
    }
}

/// An epoch in local clock form, with the date when it is not today.
pub(crate) fn local_clock(epoch: i64, now: i64) -> String {
    use chrono::{Local, TimeZone};
    let (Some(at), Some(today)) = (
        Local.timestamp_opt(epoch, 0).single(),
        Local.timestamp_opt(now, 0).single(),
    ) else {
        return epoch.to_string();
    };
    if at.date_naive() == today.date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%Y-%m-%d %H:%M").to_string()
    }
}

/// [`line`] for `home` now, naming a newer typed turn that did not count.
pub(crate) fn state_line(home: &AgentsHome) -> String {
    let now = crate::provider_cap::now_epoch_secs();
    let mut out = line(&read_at(home, now), now);
    if let Ok(s) = load::<Sample>(&sample_path(home)) {
        if let Some(at) = s.uncounted_at.filter(|at| Some(*at) > s.signal_at) {
            out.push_str(&format!(
                " A turn {} ago in a chat no lead holds was not counted.",
                span(now - at)
            ));
        }
    }
    out
}

/// [`state_line`] as one JSON object.
pub(crate) fn state_json(home: &AgentsHome) -> Value {
    let now = crate::provider_cap::now_epoch_secs();
    let presence = read_at(home, now);
    let (state, age_s, basis, until) = match &presence {
        Presence::Here { age_s, basis } => ("here", Some(*age_s), basis.as_str(), None),
        Presence::Away {
            age_s,
            basis,
            until,
        } => ("away", *age_s, basis.as_str(), *until),
        Presence::Unknown { why } => ("unknown", None, why.as_str(), None),
    };
    serde_json::json!({
        "state": state,
        "age_s": age_s,
        "basis": basis,
        "until": until,
        "line": state_line(home),
    })
}

/// When the user is away, the line a filing session reads in place of a
/// notice to the user.
pub(crate) fn held(home: &AgentsHome) -> Option<String> {
    match read(home) {
        Presence::Away { age_s, until, .. } => Some(held_line(age_s, until)),
        _ => None,
    }
}

/// [`held`] for the machine's own agents home.
pub(crate) fn held_here() -> Option<String> {
    AgentsHome::from_env_opt().and_then(|home| held(&home))
}

fn held_line(age_s: Option<i64>, until: Option<i64>) -> String {
    let since = match (until, age_s) {
        (Some(until), _) => format!(
            "until {}",
            local_clock(until, crate::provider_cap::now_epoch_secs())
        ),
        (None, Some(age)) => format!("(last seen {} ago)", span(age)),
        (None, None) => "(no turn in two days)".to_string(),
    };
    format!(
        "The user is away {since}. The question is recorded and waits for the return list: do not ask again, start other work."
    )
}

/// How many of the questions filed while the user was away are still open.
pub(crate) fn waited(items: &[crate::attention::AttentionItem], back: Return) -> usize {
    items
        .iter()
        .filter(|i| i.kind == "question" && !i.id.starts_with("note-"))
        .filter(|i| {
            epoch(&i.created_at)
                .is_some_and(|at| (back.away_since..=back.returned_at).contains(&at))
        })
        .count()
}

/// Send the one return notice, once for each return even across restarts.
pub(crate) fn notify_return(items: &[crate::attention::AttentionItem], back: Return) -> bool {
    let n = waited(items, back);
    if n == 0
        || !crate::operator_notice::mark_once(
            &crate::operator_notice::notify_signals_path(),
            "user_presence:return",
            &back.away_since.to_string(),
        )
    {
        return false;
    }
    crate::notify_dispatch::send_notification(
        "Questions waited",
        &format!("{n} questions waited while you were away. Read them with fno inbox day away."),
        "user-return",
    )
    .0 == 0
}

/// The absence a chat's current prompt ends: when it began and how long it
/// lasted. A prompt is not proof of the user, since a timer submits one too.
/// The proof is a mux-witnessed Enter in this chat, or a return the sample
/// recorded from a turn typed here. None without proof, for a short absence,
/// or while an away set by command still runs.
pub(crate) fn absence_ended(home: &AgentsHome, session: &str, now: i64) -> Option<(i64, i64)> {
    if matches!(read_at(home, now), Presence::Away { until: Some(_), .. }) {
        return None;
    }
    let sample = last_sample(home)?;
    let recent = sample.returned.filter(|r| now - r.returned_at < 86_400);
    let typed_here =
        sample.away_since.is_none() && recent.is_some() && sample.signal_session == session;
    if !typed_here && !crate::attended::witnessed_submit(&home.events_jsonl(), session, now as f64)
    {
        return None;
    }
    let (began, ended) = match (sample.away_since, recent) {
        (Some(began), _) => (began, now),
        (None, Some(back)) => (back.away_since, back.returned_at),
        (None, None) => return None,
    };
    (ended - began >= HERE_SECS).then_some((began, ended - began))
}

/// The check-in's `user` reading: [`state_line`] for this machine.
pub(crate) fn reading() -> Value {
    Value::String(state_line(&AgentsHome::from_env()))
}

/// The check-in line for [`reading`].
pub(crate) fn beat_line(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// The newest measurement, when one was written.
pub(crate) fn last_sample(home: &AgentsHome) -> Option<Sample> {
    load(&sample_path(home)).ok()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ChatRow {
    harness: String,
    harness_session_id: String,
    cwd: String,
    role_level: Option<u32>,
    role_scope: Option<String>,
    origin: Option<String>,
}

impl ChatRow {
    /// A turn typed here counts with no witnessed Enter.
    fn counts(&self) -> bool {
        self.role_level.is_some()
            || self.role_scope.is_some()
            || self.origin.as_deref() == Some("operator")
    }
}

#[derive(Deserialize)]
struct AskRow {
    session_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    ts: String,
}

#[derive(Deserialize)]
struct AnswerRow {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    ts: String,
    #[serde(default)]
    data: AnswerData,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AnswerData {
    superseded: bool,
    delegate: bool,
    answered_at: Option<String>,
}

fn epoch(stamp: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(stamp)
        .ok()
        .map(|t| t.timestamp())
}

/// The newest answer the user gave on a board: the same test as
/// `attention::user_answered`, keeping the time.
fn newest_answer(journals_raw: &str) -> Option<i64> {
    journals_raw
        .lines()
        .filter(|l| l.contains("attention_answer"))
        .filter_map(|l| serde_json::from_str::<AnswerRow>(l).ok())
        .filter(|r| r.kind == "attention_answer" && !r.data.superseded && !r.data.delegate)
        .filter_map(|r| epoch(r.data.answered_at.as_deref().unwrap_or(&r.ts)))
        .max()
}

/// Measure this machine: the newest counted typed turn or board answer.
pub(crate) fn measure(inputs: &YouInputs, answers_raw: &str, witness: &Path, now: i64) -> Sample {
    let chats: Vec<ChatRow> = inputs
        .registry
        .iter()
        .filter_map(|row| ChatRow::deserialize(row).ok())
        .collect();
    let counting: std::collections::HashSet<&str> = chats
        .iter()
        .filter(|c| c.counts())
        .map(|c| c.harness_session_id.as_str())
        .collect();
    let mut turns: Vec<(i64, AskRow)> = crate::you_threads::asks_rows(inputs)
        .into_iter()
        .filter_map(|row| serde_json::from_value::<AskRow>(row).ok())
        .filter_map(|row| Some((epoch(&row.ts)?.min(now), row)))
        .collect();
    turns.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    let mut out = Sample {
        sampled_at: now,
        ..Sample::default()
    };
    for (at, row) in turns {
        if counting.contains(row.session_id.as_str())
            || crate::attended::witnessed_submit(witness, &row.session_id, at as f64)
        {
            out.signal_at = Some(at);
            out.basis = format!("typed in {}", row.name);
            out.signal_session = row.session_id;
            break;
        }
        out.uncounted_at.get_or_insert(at);
    }
    if let Some(at) = newest_answer(answers_raw).map(|at| at.min(now)) {
        if Some(at) > out.signal_at {
            out.signal_at = Some(at);
            out.basis = "board answer".to_string();
            out.signal_session.clear();
        }
    }
    out.missing_logs = chats
        .iter()
        .filter(|c| c.harness == "claude" && !c.harness_session_id.is_empty() && c.counts())
        .filter(|c| {
            crate::you_threads::claude_log(&inputs.projects_dir, &c.cwd, &c.harness_session_id)
                .is_none()
        })
        .count();
    out
}

#[derive(Deserialize)]
struct RegistryDoc {
    #[serde(default)]
    agents: Vec<Value>,
}

/// Read every source, naming the first one that cannot be read: a failed
/// read must not look like an empty one.
fn measure_live(home: &AgentsHome, cwd: &Path, now: i64) -> Result<Sample, Unread> {
    let doc = crate::registry_store::read(&home.registry_json())
        .map_err(|e| Unread::new("the agent registry", e))?;
    let registry = RegistryDoc::deserialize(doc)
        .map_err(|e| Unread::new("the agent registry", e))?
        .agents;
    let capture_dir = crate::operator_turns::capture_dir(cwd)
        .ok_or_else(|| Unread("the operator capture directory".to_string()))?;
    if let Err(e) = std::fs::read_dir(&capture_dir) {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(Unread::new("the operator capture directory", e));
        }
    }
    let fno_dir = home.root().parent().unwrap_or(home.root());
    let query = crate::event_store::EventQuery::of_types(&["attention_answer"]);
    let mut answers = String::new();
    for journal in crate::needs::question_journals(fno_dir, cwd) {
        answers.push_str(
            &crate::event_store::journal_text_checked(&journal, &query)
                .map_err(|e| Unread::new("the question store", e))?,
        );
    }
    let inputs = YouInputs {
        registry: &registry,
        projects_dir: crate::claude_drive::claude_projects_dir(),
        home_root: home.root().to_path_buf(),
        cache_path: home.root().join("intel").join("you-threads.json"),
        capture_dir,
    };
    Ok(measure(&inputs, &answers, &home.events_jsonl(), now))
}

/// Carry the absence across beats: when it began, and the newest return.
pub(crate) fn carry(
    previous: Option<&Sample>,
    mut next: Sample,
    word: Option<Word>,
    presence: &Presence,
) -> Sample {
    next.away_since = previous.and_then(|p| p.away_since);
    next.returned = previous.and_then(|p| p.returned);
    match presence {
        Presence::Away { until, .. } => {
            let began = match (until, word) {
                (Some(_), Some(word)) => word.set_at,
                _ => next.signal_at.unwrap_or(next.sampled_at),
            };
            next.away_since.get_or_insert(began);
        }
        Presence::Here { .. } => {
            if let Some(away_since) = next.away_since.take() {
                next.returned = Some(Return {
                    away_since,
                    returned_at: next.sampled_at,
                });
            }
        }
        Presence::Unknown { .. } => {}
    }
    next
}

/// Measure, write the sample, and answer what it now reads.
pub(crate) fn sample(home: &AgentsHome, cwd: &Path) -> (Presence, Sample) {
    let now = crate::provider_cap::now_epoch_secs();
    let next = measure_live(home, cwd, now).unwrap_or_else(|failed| Sample {
        sampled_at: now,
        failed: Some(failed.0),
        ..Sample::default()
    });
    let previous = last_sample(home);
    let word = crate::agents_config::away_word_at(&home.root().join("user-away.json"));
    let peers = load::<Peers>(&peers_path(home)).ok();
    let presence = decide(now, &Ok(next.clone()), word, peers.as_ref(), shared_store());
    let next = carry(previous.as_ref(), next, word, &presence);
    store(&sample_path(home), &next);
    (presence, next)
}

const DDL: &str = "CREATE TABLE IF NOT EXISTS fleet_presence (\
machine_id TEXT PRIMARY KEY, host TEXT NOT NULL, seen_at INTEGER, basis TEXT NOT NULL, \
away_until INTEGER, set_at INTEGER, back INTEGER NOT NULL, beat_at INTEGER NOT NULL)";

fn integer(value: Option<i64>) -> SqlValue {
    value.map_or(SqlValue::Null, SqlValue::Integer)
}

fn swap(remote: &Remote, home: &AgentsHome) -> Result<(), Unread> {
    static SCHEMA: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    crate::mail_bus::once_ok(&SCHEMA, || remote.script(DDL)).map_err(Unread)?;
    let now = crate::provider_cap::now_epoch_secs();
    let machine = crate::claims::machine_id();
    let local = last_sample(home).unwrap_or_default();
    let word = crate::agents_config::away_word_at(&home.root().join("user-away.json"));
    remote.execute(
        "INSERT INTO fleet_presence (machine_id, host, seen_at, basis, away_until, set_at, back, beat_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT(machine_id) DO UPDATE SET \
         host=?2, seen_at=?3, basis=?4, away_until=?5, set_at=?6, back=?7, beat_at=?8",
        &[
            SqlValue::Text(machine.clone()),
            SqlValue::Text(crate::name_ledger::local_bus_host()),
            integer(local.signal_at),
            SqlValue::Text(local.basis),
            integer(word.and_then(|w| w.until)),
            integer(word.map(|w| w.set_at)),
            SqlValue::Integer(i64::from(word.is_some_and(|w| w.until.is_none()))),
            SqlValue::Integer(now),
        ],
    ).map_err(Unread)?;
    let reply = remote
        .execute(
            "SELECT machine_id, host, seen_at, basis, away_until, set_at, back, beat_at \
         FROM fleet_presence WHERE machine_id != ?1",
            &[SqlValue::Text(machine)],
        )
        .map_err(Unread)?;
    let rows = reply
        .rows
        .iter()
        .map(|r| {
            let text = |i: usize| r.get(i).and_then(SqlValue::text).unwrap_or_default();
            let int = |i: usize| r.get(i).and_then(SqlValue::integer);
            PeerRow {
                machine_id: text(0).to_string(),
                host: text(1).to_string(),
                seen_at: int(2),
                basis: text(3).to_string(),
                away_until: int(4),
                set_at: int(5),
                back: int(6) == Some(1),
                beat_at: int(7).unwrap_or_default(),
            }
        })
        .collect();
    store(
        &peers_path(home),
        &Peers {
            exchanged_at: now,
            rows,
        },
    );
    Ok(())
}

/// Write this machine's row on the primary and save the other machines' rows.
pub(crate) fn exchange(remote: &Remote) {
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let outcome = swap(remote, &AgentsHome::from_env());
    crate::mail_bus::say_on_change(
        &LAST,
        "user-presence",
        outcome.as_ref().err().map(|e| e.0.as_str()),
    );
}

#[cfg(test)]
#[path = "user_presence_tests.rs"]
mod tests;
