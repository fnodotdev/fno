//! The macOS background band: which fleet process is in it, what put it
//! there, and the one door every fno priority change goes through.
//!
//! A process in the band gets under 1 percent of a core on a busy machine.
//! `getpriority(PRIO_DARWIN_PROCESS)` answers 0 for a process that is in the
//! band, so the reader uses `pbi_flags`. A lift does not reach children, and
//! `taskpolicy -B` exits 0 when it changed nothing, so each lift is proved by
//! a second read.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::census::ProcRow;
use crate::loop_runtime::Journal;
use crate::pid::Pid;
use crate::process_probe::process_start_time;

/// `PROC_FLAG_DARWINBG` and `PROC_FLAG_EXT_DARWINBG` in `<sys/proc_info.h>`.
const SET_BY_ITSELF: u32 = 0x8000;
const SET_FROM_OUTSIDE: u32 = 0x10000;

const CHANGE_EVENT: &str = "priority_change";
pub(crate) const REASON_USER: &str = "user answer";
pub(crate) const REASON_RESTORE: &str = "restore";
pub(crate) const REASON_SERVER: &str = "server lift";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Band {
    Clean,
    /// Set by another process. `taskpolicy -B -p` clears it.
    Outside,
    /// Set by the process, or inherited from a parent that set its own. No
    /// other process can clear it.
    Itself,
    Unreadable,
}

impl Band {
    fn from_flags(flags: u32) -> Self {
        if flags & SET_FROM_OUTSIDE != 0 {
            Band::Outside
        } else if flags & SET_BY_ITSELF != 0 {
            Band::Itself
        } else {
            Band::Clean
        }
    }

    pub(crate) fn read(pid: u32) -> Self {
        process_flags(pid).map_or(Band::Unreadable, Band::from_flags)
    }
}

#[cfg(target_os = "macos")]
fn process_flags(pid: u32) -> Option<u32> {
    Pid::new(pid)
        .and_then(|pid| pid.bsd())
        .map(|info| info.pbi_flags)
}

/// No other system has the band.
#[cfg(not(target_os = "macos"))]
fn process_flags(_pid: u32) -> Option<u32> {
    Some(0)
}

pub(crate) fn pid_is_gone(pid: u32) -> bool {
    Pid::new(pid).is_none_or(|pid| matches!(pid.signal(0), crate::pid::SignalResult::AlreadyGone))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Lower,
    Lift,
}

/// One `priority_change` journal row. `birth` is the start time token, so a
/// reused pid never answers for the process that had it before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PriorityChange {
    pid: u32,
    birth: u64,
    action: Action,
    reason: String,
    ok: bool,
}

fn run(program: &str, args: &[&str]) -> bool {
    std::process::Command::new(program)
        .args(args)
        .output_bounded(LOCAL_SECS)
        .is_ok_and(|output| output.status.success())
}

fn change(journal: &Journal, pid: u32, birth: u64, action: Action, reason: &str) -> bool {
    if process_start_time(pid) != Some(birth) {
        return false;
    }
    let target = pid.to_string();
    let ok = if cfg!(target_os = "macos") {
        let flag = match action {
            Action::Lower => "-b",
            Action::Lift => "-B",
        };
        let ran = run("/usr/sbin/taskpolicy", &[flag, "-p", &target]);
        let band = Band::read(pid);
        ran && match action {
            Action::Lower => band == Band::Outside,
            Action::Lift => matches!(band, Band::Clean | Band::Itself),
        }
    } else if cfg!(target_os = "linux") && action == Action::Lower {
        run("/usr/bin/renice", &["10", "-p", &target])
    } else {
        false
    };
    let row = PriorityChange {
        pid,
        birth,
        action,
        reason: reason.to_string(),
        ok,
    };
    let written = serde_json::to_value(&row)
        .map_err(|error| error.to_string())
        .and_then(|data| {
            journal
                .append(CHANGE_EVENT, data)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = written {
        tracing::warn!(%error, pid, "priority change was not recorded");
    }
    ok
}

/// Lower one process the user chose. Nothing else in fno lowers a process.
pub(crate) fn lower(journal: &Journal, pid: u32, birth: u64, reason: &str) -> bool {
    change(journal, pid, birth, Action::Lower, reason)
}

/// What the lift pass needs from the machine.
pub(crate) trait Bands {
    fn birth(&self, pid: u32) -> Option<u64>;
    fn gone(&self, pid: u32) -> bool;
    fn band(&self, pid: u32) -> Band;
    fn lift(&mut self, pid: u32, birth: u64, reason: &str) -> bool;
}

pub(crate) struct LiveBands<'a> {
    pub(crate) journal: &'a Journal,
}

impl Bands for LiveBands<'_> {
    fn birth(&self, pid: u32) -> Option<u64> {
        process_start_time(pid)
    }

    fn gone(&self, pid: u32) -> bool {
        pid_is_gone(pid)
    }

    fn band(&self, pid: u32) -> Band {
        Band::read(pid)
    }

    fn lift(&mut self, pid: u32, birth: u64, reason: &str) -> bool {
        change(self.journal, pid, birth, Action::Lift, reason)
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct BandRow {
    pid: u32,
    command: String,
    kind: String,
    cause: String,
    remedy: String,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
struct BandReport {
    rows: Vec<BandRow>,
    unreadable: usize,
}

/// The newest recorded change per process, with its time in milliseconds.
/// `None` when the record could not be read.
type Changes = Option<HashMap<(u32, u64), (i64, PriorityChange)>>;

fn recorded_changes(home: &crate::paths::AgentsHome) -> Changes {
    #[derive(Deserialize)]
    struct Envelope {
        data: PriorityChange,
    }
    let query = crate::event_store::EventQuery {
        types: vec![CHANGE_EVENT.to_string()],
        ..Default::default()
    };
    let rows = crate::event_store::query_events(&home.events_jsonl(), &query).ok()?;
    let mut newest = HashMap::new();
    for row in rows {
        if let Ok(Envelope { data }) = serde_json::from_str(&row.line) {
            newest.insert((data.pid, data.birth), (row.ts_ms, data));
        }
    }
    Some(newest)
}

/// What put `pid` in the band, from the record alone. An ancestor answers
/// only when it was low at the time this process started.
fn cause(
    pid: u32,
    band: Band,
    parents: &HashMap<u32, u32>,
    changes: &Changes,
    birth: &impl Fn(u32) -> Option<u64>,
) -> String {
    if band == Band::Itself {
        return "set by itself, or inherited from a parent that set its own".to_string();
    }
    let Some(changes) = changes else {
        return "unknown: the fno priority record could not be read".to_string();
    };
    let Some(started) = birth(pid) else {
        return "unknown: its start time could not be read".to_string();
    };
    if let Some((_, own)) = changes.get(&(pid, started)) {
        let reason = &own.reason;
        return match (own.action, own.ok) {
            (Action::Lower, _) => format!("fno lowered it ({reason})"),
            (Action::Lift, true) => {
                format!("set again by another process after fno lifted it ({reason})")
            }
            (Action::Lift, false) => format!("fno tried to lift it and failed ({reason})"),
        };
    }
    let mut current = pid;
    for _ in 0..64 {
        let Some(&parent) = parents.get(&current).filter(|parent| **parent > 1) else {
            break;
        };
        let row = birth(parent).and_then(|born| changes.get(&(parent, born)));
        if let Some((at_ms, row)) = row {
            // Journal times are whole seconds; macOS start times are epoch
            // microseconds.
            let second = started / 1_000_000;
            let changed = (*at_ms / 1000) as u64;
            let was_low = match (row.action, row.ok) {
                (Action::Lower, ok) => ok && second >= changed,
                (Action::Lift, ok) => !ok || second <= changed,
            };
            if was_low {
                let did = match row.action {
                    Action::Lower => "lowered",
                    Action::Lift => "lifted",
                };
                return format!(
                    "inherited from pid {parent}, which fno {did} ({})",
                    row.reason
                );
            }
        }
        current = parent;
    }
    "set by another process, no fno record".to_string()
}

/// Every fleet process and what it is: a shared server, a worker, or a child
/// of either.
fn fleet_kinds(
    table: &[ProcRow],
    servers: &BTreeMap<u32, &'static str>,
    workers: &HashSet<u32>,
) -> BTreeMap<u32, String> {
    let mut kinds = BTreeMap::new();
    for root in servers.keys().chain(workers) {
        for pid in crate::census::descendants(table, *root) {
            kinds.insert(pid, "child".to_string());
        }
    }
    kinds.extend(workers.iter().map(|pid| (*pid, "worker".to_string())));
    kinds.extend(
        servers
            .iter()
            .map(|(pid, kind)| (*pid, format!("shared server: {kind}"))),
    );
    kinds
}

fn report(
    table: &[ProcRow],
    kinds: &BTreeMap<u32, String>,
    changes: &Changes,
    band: impl Fn(u32) -> Band,
    gone: impl Fn(u32) -> bool,
    birth: impl Fn(u32) -> Option<u64>,
) -> BandReport {
    let parents: HashMap<u32, u32> = table.iter().map(|row| (row.pid, row.ppid)).collect();
    let mut report = BandReport::default();
    for row in table {
        let Some(kind) = kinds.get(&row.pid) else {
            continue;
        };
        let pid = row.pid;
        let band = band(pid);
        let remedy = match band {
            Band::Clean => continue,
            Band::Unreadable => {
                if !gone(pid) {
                    report.unreadable += 1;
                }
                continue;
            }
            Band::Outside => format!("taskpolicy -B -p {pid}"),
            Band::Itself => "restart it; no other process can lift it".to_string(),
        };
        report.rows.push(BandRow {
            pid,
            command: crate::footprint_cause::program_label(&row.command),
            kind: kind.clone(),
            cause: cause(pid, band, &parents, changes, &birth),
            remedy,
        });
    }
    report
}

/// The `background_band` object of `fno-agent status --json`.
pub fn status_value(home: &crate::paths::AgentsHome, daemon: Option<u32>) -> Value {
    if !cfg!(target_os = "macos") {
        return serde_json::to_value(BandReport::default()).unwrap_or(Value::Null);
    }
    let (table, _) = crate::census::process_table();
    let servers = crate::machine_load::shared_servers(home, &table, daemon);
    let workers: HashSet<u32> = crate::session_cost::session_roots(home, &table)
        .into_iter()
        .flat_map(|root| root.pids)
        .collect();
    let report = report(
        &table,
        &fleet_kinds(&table, &servers, &workers),
        &recorded_changes(home),
        Band::read,
        pid_is_gone,
        process_start_time,
    );
    serde_json::to_value(report).unwrap_or(Value::Null)
}

#[cfg(test)]
#[path = "priority_band_tests.rs"]
mod tests;
