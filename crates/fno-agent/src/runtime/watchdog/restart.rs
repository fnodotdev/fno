//! One restart at a time: a pass starts it, a later pass proves it.
//!
//! A resume can outlast the phase that starts it, and a reroute stops the
//! session before it launches the new one. A phase cut in between would leave
//! the session down. So the resume runs in its own process group, and the
//! journal says what was started before anything is.

use super::apply::{confirm_in_records, fno_command, WAKE_MESSAGE};
use super::stranded;
use super::sweep::{emit_event, graph_index};
use super::tail::{tail_facts, CONFIRM_RECORDS, TAIL_RECORDS};
use crate::accounts::state::{lock, write_atomic, LOCK_TIMEOUT};
use crate::paths::AgentsHome;
use crate::pid::Pid;
use crate::state::RegistryEntry;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// A restart still running, or still unread, after this counts as failed. The
/// passes are about half an hour apart and at times two hours, so a shorter
/// limit would end it on the first look.
const GIVE_UP_AFTER_S: f64 = 2.0 * 3600.0;
/// A session whose restart failed gets no second one for a day.
const FORGET_AFTER_S: f64 = 24.0 * 3600.0;
/// How long a restart that worked is remembered.
const REVIVED_FOR_S: f64 = 30.0 * 24.0 * 3600.0;
/// A person who typed this recently still has the session.
const TYPED_WINDOW_S: i64 = 30 * 60;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    /// Off a provider that refused it.
    Reroute,
    /// Back to the route it left.
    Return,
    /// The model cannot run until the session starts again.
    SignedOut,
}

/// One session that owes a restart, as this pass read it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Want {
    pub(crate) kind: Kind,
    pub(crate) session: String,
    pub(crate) name: String,
    pub(crate) cwd: String,
    /// The route to move to; none keeps the one it has.
    pub(crate) route: Option<String>,
    /// The way home a reroute owes once it is proved.
    pub(crate) home: Option<stranded::Entry>,
    pub(crate) last_turn: Option<f64>,
    /// The process behind a signed-out session, which its restart replaces.
    pub(crate) host: Option<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Open {
    pub(crate) want: Want,
    pub(crate) started_epoch: f64,
    /// None until the process is known: a pass cut before that proves nothing.
    pub(crate) pid: Option<u32>,
    pub(crate) pid_start: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Failed {
    name: String,
    epoch: f64,
}

#[derive(Serialize, Deserialize, Default, Debug)]
#[serde(default)]
struct Journal {
    open: Option<Open>,
    failed: BTreeMap<String, Failed>,
    /// When each signed-out session was proved back. Its transcript still ends
    /// in the signed-out reply until somebody types.
    revived: BTreeMap<String, f64>,
}

/// The world one pass reads and changes, so a test can stand in for it.
pub(crate) struct Seams<'a> {
    /// Is the session back since this start? None when that cannot be read.
    pub(crate) back: &'a dyn Fn(&Open) -> Option<bool>,
    pub(crate) running: &'a dyn Fn(&Open) -> bool,
    /// Why this session must not be restarted now.
    pub(crate) hold: &'a dyn Fn(&Want) -> Option<String>,
    pub(crate) start: &'a dyn Fn(&Want) -> io::Result<(u32, Option<u64>)>,
    /// Told before the journal forgets the start: a cut repeats it, never drops it.
    pub(crate) tell: &'a dyn Fn(&Want, Option<bool>),
}

fn journal_path() -> PathBuf {
    stranded::recovery_file("watchdog-restart.json")
}

/// A journal that exists and does not parse is an error, never an empty one:
/// an empty one would start a second restart.
fn load(path: &Path) -> io::Result<Journal> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(serde_json::from_str(&text)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Journal::default()),
        Err(error) => Err(error),
    }
}

fn save(path: &Path, journal: &Journal) -> io::Result<()> {
    write_atomic(path, &serde_json::to_string_pretty(journal)?)
}

/// Prove the open restart, then start at most one. Returns the session started.
pub(crate) fn pass(
    path: &Path,
    wants: &[Want],
    now_s: f64,
    seams: &Seams,
) -> io::Result<Option<String>> {
    let Some(_guard) = lock(path, LOCK_TIMEOUT)? else {
        return Ok(None);
    };
    let mut journal = load(path)?;
    journal
        .failed
        .retain(|_, failed| now_s - failed.epoch < FORGET_AFTER_S);
    journal
        .revived
        .retain(|_, epoch| now_s - *epoch < REVIVED_FOR_S);
    if let Some(open) = journal.open.take() {
        let back = (seams.back)(&open);
        let young = now_s - open.started_epoch < GIVE_UP_AFTER_S;
        let waits = match back {
            Some(true) => false,
            Some(false) => young && (seams.running)(&open),
            None => young,
        };
        if waits {
            return Ok(None);
        }
        (seams.tell)(&open.want, back);
        let Want {
            kind,
            session,
            name,
            ..
        } = open.want;
        if back != Some(true) {
            let epoch = now_s;
            journal.failed.insert(session, Failed { name, epoch });
        } else if kind == Kind::SignedOut {
            journal.revived.insert(session, now_s);
        }
        save(path, &journal)?;
    }
    for want in wants {
        if journal.failed.contains_key(&want.session) {
            continue;
        }
        if let Some(why) = (seams.hold)(want) {
            eprintln!("pr-watch: watchdog leaves {} alone: {why}", want.name);
            continue;
        }
        let mut open = Open {
            want: want.clone(),
            started_epoch: now_s,
            pid: None,
            pid_start: None,
        };
        journal.open = Some(open.clone());
        save(path, &journal)?;
        match (seams.start)(want) {
            Ok((pid, start)) => {
                open.pid = Some(pid);
                open.pid_start = start;
                journal.open = Some(open);
                save(path, &journal)?;
                return Ok(Some(want.session.clone()));
            }
            Err(error) => {
                eprintln!(
                    "pr-watch: watchdog restart of {} failed: {error}",
                    want.name
                );
                journal.open = None;
                save(path, &journal)?;
            }
        }
    }
    Ok(None)
}

/// The live processes behind a session, and whether the listing is whole: a
/// process missing from a partial one can still be running.
pub(crate) type PidsOf<'a> = &'a dyn Fn(&str) -> (Vec<u32>, bool);

/// The live pass.
pub(crate) fn run(wants: &[Want], pids_of: PidsOf, now_s: f64) -> Option<String> {
    let path = journal_path();
    let home = AgentsHome::from_env();
    let started = pass(
        &path,
        wants,
        now_s,
        &Seams {
            back: &|open| is_back(open, pids_of),
            running: &is_running,
            hold: &|want| hold(&home, want, now_s),
            start: &|want| start(&path, want),
            tell: &|want, back| tell(&path, want, back),
        },
    );
    started.unwrap_or_else(|error| {
        eprintln!("pr-watch: watchdog restart journal: {error}");
        None
    })
}

/// Did a restart already bring this signed-out session back, with no turn since?
/// An unreadable journal says no: the operator is still told, and [`pass`]
/// starts nothing on it.
pub(crate) fn revived(session: &str, last_turn: Option<f64>) -> bool {
    revived_in(&journal_path(), session, last_turn)
}

fn revived_in(path: &Path, session: &str, last_turn: Option<f64>) -> bool {
    let revived = load(path).unwrap_or_default().revived;
    revived
        .get(session)
        .is_some_and(|epoch| last_turn.is_some_and(|turn| turn <= *epoch))
}

/// A message is proved by its own record in the transcript. A signed-out
/// restart sends none, so its proof is a new process behind the session.
fn is_back(open: &Open, pids_of: PidsOf) -> Option<bool> {
    let want = &open.want;
    if want.kind == Kind::SignedOut {
        let (pids, whole) = pids_of(&want.session);
        let new = pids.iter().any(|pid| Some(*pid) != want.host);
        return (new || whole).then_some(new);
    }
    tail_facts(&want.session, &want.cwd, "claude", CONFIRM_RECORDS)
        .map(|facts| confirm_in_records(&facts.records, WAKE_MESSAGE, want.last_turn))
}

fn is_running(open: &Open) -> bool {
    let Some(pid) = open.pid.and_then(Pid::new) else {
        return false;
    };
    pid.exists() && pid.start_time() == open.pid_start
}

fn registry_row(home: &AgentsHome, session: &str) -> Option<RegistryEntry> {
    let registry = crate::state::load_registry(&home.registry_json()).ok()?;
    registry
        .entries
        .into_iter()
        .find(|entry| entry.harness_session_id.as_deref() == Some(session))
}

/// The session that answers for this one.
pub(crate) fn lead_of(session: &str) -> Option<String> {
    let row = registry_row(&AgentsHome::from_env(), session)?;
    row.current_owner_session().map(str::to_string)
}

/// Read again at the moment of the start: the list this session came from is
/// seconds old. A source that cannot be read holds.
fn hold(home: &AgentsHome, want: &Want, now_s: f64) -> Option<String> {
    hold_with(
        want,
        &HoldReads {
            last_turn: &|want| {
                tail_facts(&want.session, &want.cwd, "claude", TAIL_RECORDS)
                    .map(|facts| facts.last_event_epoch)
            },
            row: &|session| registry_row(home, session),
            typed: &|row| crate::attended::typed_within(home, row, TYPED_WINDOW_S),
            park: &|session| {
                crate::park_sweep::current_parks(home, (now_s * 1000.0) as i64)
                    .map(|parks| {
                        parks
                            .into_iter()
                            .find(|park| park.session_id == session)
                            .map(|park| park.on)
                    })
                    .map_err(|error| error.to_string())
            },
            halt: &|row, want| {
                let subject = crate::fleet_incident::Subject {
                    session_ids: vec![want.session.clone()],
                    node: row.node.clone(),
                    territory: None,
                    cwd: Path::new(&want.cwd),
                };
                ["loops", "spawns"].into_iter().find(|scope| {
                    crate::fleet_incident::verdict_for_subject_at(home, scope, &subject)
                        .holds(scope)
                })
            },
            node: &node_hold,
        },
    )
}

/// The reads [`hold`] makes, in its order. `last_turn` is `None` when the
/// transcript is unreadable.
pub(crate) struct HoldReads<'a> {
    pub(crate) last_turn: &'a dyn Fn(&Want) -> Option<Option<f64>>,
    pub(crate) row: &'a dyn Fn(&str) -> Option<RegistryEntry>,
    pub(crate) typed: &'a dyn Fn(&RegistryEntry) -> Option<i64>,
    pub(crate) park: &'a dyn Fn(&str) -> Result<Option<String>, String>,
    pub(crate) halt: &'a dyn Fn(&RegistryEntry, &Want) -> Option<&'static str>,
    pub(crate) node: &'a dyn Fn(&str) -> Option<String>,
}

pub(crate) fn hold_with(want: &Want, reads: &HoldReads) -> Option<String> {
    let Some(last_turn) = (reads.last_turn)(want) else {
        return Some("its transcript is unreadable".into());
    };
    if last_turn != want.last_turn {
        return Some("a new turn landed".into());
    }
    let Some(row) = (reads.row)(&want.session) else {
        return Some("no registry row".into());
    };
    if let Some(age) = (reads.typed)(&row) {
        return Some(format!("a person typed {age}s ago"));
    }
    match (reads.park)(&want.session) {
        Err(error) => return Some(format!("parks unreadable: {error}")),
        Ok(Some(on)) => return Some(format!("parked on {on}")),
        Ok(None) => {}
    }
    if let Some(scope) = (reads.halt)(&row, want) {
        return Some(format!("a halt holds {scope}"));
    }
    row.node
        .as_deref()
        .filter(|node| !node.is_empty())
        .and_then(|node| (reads.node)(node))
}

fn node_hold(node: &str) -> Option<String> {
    let Ok(by_id) = graph_index() else {
        return Some("the graph is unreadable".into());
    };
    let Ok(rulings) = crate::decision_index::default_store_live() else {
        return Some("the rulings are unreadable".into());
    };
    let entry = by_id.get(node)?;
    if crate::backlog_ready::hold_verdict_receipt(entry, &by_id).is_some() {
        return Some(format!("node {node} is held"));
    }
    crate::gc::paused_reason(
        node,
        crate::graph_get::entry_status(entry),
        crate::backlog::workflows::text_at(entry, "project"),
        &rulings.rows,
    )
}

fn log_path(journal: &Path) -> PathBuf {
    journal.with_extension("log")
}

fn start(journal: &Path, want: &Want) -> io::Result<(u32, Option<u64>)> {
    use std::os::unix::process::CommandExt as _;
    let mut args = vec!["agent", "session", "resume", want.session.as_str()];
    if want.kind != Kind::SignedOut {
        args.extend(["--message", WAKE_MESSAGE, "--from-name", "fno/watchdog"]);
    }
    if let Some(route) = want.route.as_deref() {
        args.extend(["--route", route]);
    }
    let log = std::fs::File::create(log_path(journal))?;
    let child = fno_command(&args, &want.cwd)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    crate::runtime::arm_pass::note_launch();
    let pid = Pid::from_child(&child);
    Ok((pid.as_u32(), pid.start_time()))
}

/// The event, and the lead's mail. A failed restart can leave the session
/// down, so its mail names the command that brings the session back.
fn tell(journal: &Path, want: &Want, back: Option<bool>) {
    if back == Some(true) {
        match (want.kind, want.home.clone()) {
            (Kind::Reroute, Some(entry)) => {
                stranded::moved(&want.session, &want.name, &want.cwd, entry);
            }
            (Kind::Return, _) => stranded::forget(&want.session),
            _ => {}
        }
    }
    let said = std::fs::read_to_string(log_path(journal)).unwrap_or_default();
    let said = said.trim().lines().last().unwrap_or("nothing").to_string();
    let (event, outcome) = if back == Some(true) {
        ("watchdog_applied", "applied")
    } else {
        ("watchdog_refused", "refused")
    };
    emit_event(
        event,
        json!({"row_id": want.session, "verdict": want.kind, "detail": said, "outcome": outcome}),
    );
    let seen = match back {
        Some(true) => return,
        Some(false) => "saw it do nothing since",
        None => "could not read whether it came back",
    };
    let body = format!(
        "{} may be stopped: the watchdog restarted it and {seen}. The restart said: {said}. Bring it back with: fno agent session resume {}. The watchdog does not try again today.",
        want.name, want.session
    );
    match lead_of(&want.session) {
        Some(lead) => stranded::mail_lead(&lead, &want.cwd, &body),
        None => {
            crate::operator_notice::notify_operator_confirmed(
                "fno: a session needs a restart",
                &body,
                None,
            );
        }
    }
}

/// The line `fno do pr watch status` prints while a restart is open or failed.
pub(crate) fn status_line(now_s: f64) -> Option<String> {
    let journal = match load(&journal_path()) {
        Ok(journal) => journal,
        Err(error) => return Some(format!("Restarts:     journal unreadable: {error}\n")),
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(open) = &journal.open {
        let minutes = ((now_s - open.started_epoch) / 60.0).floor();
        parts.push(format!(
            "{} started {minutes:.0}m ago, not proved yet",
            open.want.name
        ));
    }
    for failed in journal.failed.values() {
        parts.push(format!("{} failed, no second try", failed.name));
    }
    (!parts.is_empty()).then(|| format!("Restarts:     {}\n", parts.join(", ")))
}

#[cfg(test)]
#[path = "restart_tests.rs"]
mod tests;
