//! The headless exit watch: the daemon's word for a node-bound `--as
//! headless` worker whose spawner died with it. The parent lane mails its
//! own exit notice ([`super::headless_exit_notice`]), but only while it
//! lives; a 137 on the lead's Bash takes the lane, and nothing else knew the
//! worker ran. So the lane leaves a record at spawn and removes it once it
//! observes the exit. A record still standing after both pids are gone is a
//! run nobody spoke for, and one pass mails the node's lead.

use super::headless_exit_notice::{self as exit_notice, HeadlessExit};
use crate::paths::AgentsHome;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const SENDER: &str = "fno/headless-exit";
/// A record whose notice never landed stops retrying after a day.
const KEEP_MS: i64 = 24 * 60 * 60_000;

/// One spawn the lane has not yet seen end.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Record {
    pub(crate) name: String,
    pub(crate) spawner: String,
    pub(crate) node: String,
    pub(crate) child_pid: u32,
    pub(crate) child_start: Option<u64>,
    pub(crate) lane_pid: u32,
    pub(crate) lane_start: Option<u64>,
    pub(crate) created_ms: i64,
}

/// What one pass does with a record.
#[derive(Debug, PartialEq)]
pub(crate) enum Verdict {
    /// The lane still lives and speaks for itself, or the worker still runs.
    Wait,
    /// Both are gone and nobody spoke: the notice text.
    Owe(String),
    /// Past the keep bound: drop it without a word.
    Expire,
}

fn dir(home: &AgentsHome) -> PathBuf {
    home.root().join("headless-exit")
}

/// Keyed by child too, so a respawn under one name never overwrites a
/// record whose notice is still owed.
fn path(home: &AgentsHome, name: &str, child_pid: u32) -> PathBuf {
    dir(home).join(format!("{name}-{child_pid}.json"))
}

/// The pid runs under the start token we recorded. A pid whose start reads
/// differently is a recycled pid, so the process we watched is gone.
fn alive(pid: u32, start: Option<u64>) -> bool {
    if !crate::orphans::pid_alive(pid) {
        return false;
    }
    match (start, crate::process_probe::process_start_time(pid)) {
        (Some(recorded), Some(now)) => recorded == now,
        _ => true,
    }
}

/// Record a node-bound spawn before the lane waits on it. An unbound
/// one-shot owes nobody a word once its caller is gone, so it records
/// nothing. Best-effort: a failed write is printed, never the spawn's exit.
pub(crate) fn arm(home: &AgentsHome, name: &str, spawner: &str, child_pid: u32) {
    let Some(node) = exit_notice::bound_node(name) else {
        return;
    };
    let lane_pid = std::process::id();
    let record = Record {
        name: name.to_string(),
        spawner: spawner.to_string(),
        node,
        child_pid,
        child_start: crate::process_probe::process_start_time(child_pid),
        lane_pid,
        lane_start: crate::process_probe::process_start_time(lane_pid),
        created_ms: crate::claims::now_ms(),
    };
    if let Err(error) = crate::state::write_json_atomic(&path(home, name, child_pid), &record) {
        eprintln!("fno: headless exit watch not armed for {name}: {error}");
    }
}

/// The lane saw its child end: its own notice covers the run.
pub(crate) fn disarm(home: &AgentsHome, name: &str, child_pid: u32) {
    remove(&path(home, name, child_pid));
}

/// An unbound worker never had a record, so a missing file is the normal
/// case. Any other failure leaves a record the next pass reads again.
fn remove(file: &Path) {
    if let Err(error) = std::fs::remove_file(file) {
        if error.kind() != std::io::ErrorKind::NotFound {
            eprintln!("{SENDER}: could not remove {}: {error}", file.display());
        }
    }
}

pub(crate) fn verdict(
    record: &Record,
    now_ms: i64,
    alive: &dyn Fn(u32, Option<u64>) -> bool,
) -> Verdict {
    if now_ms - record.created_ms > KEEP_MS {
        return Verdict::Expire;
    }
    if alive(record.lane_pid, record.lane_start) || alive(record.child_pid, record.child_start) {
        return Verdict::Wait;
    }
    let text = exit_notice::notice(
        &record.name,
        Some(record.node.as_str()),
        HeadlessExit::Unobserved,
        "",
        "",
    )
    .unwrap_or_default();
    Verdict::Owe(text)
}

/// Mail the node's live lead, then the spawner when the lead is someone
/// else. A node with no live team still reaches the spawner by name. True
/// once anyone has it: a retry after the lead heard would mail it twice.
/// The sends read the ambient agents home, as every daemon lead mail does.
fn deliver(record: &Record, text: &str) -> bool {
    let mailed = crate::lead_mail::send(SENDER, &record.node, text).unwrap_or_else(|error| {
        eprintln!("{SENDER}: {}: {error}", record.name);
        Vec::new()
    });
    if record.spawner.is_empty() || mailed.contains(&record.spawner) {
        return !mailed.is_empty();
    }
    match crate::lead_mail::send_to_name(SENDER, &record.spawner, text) {
        Ok(()) => true,
        Err(error) => {
            eprintln!(
                "{SENDER}: {}: spawner {}: {error}",
                record.name, record.spawner
            );
            !mailed.is_empty()
        }
    }
}

/// One 60 s beat over every standing record.
pub(crate) fn run_pass(
    home: &AgentsHome,
    now_ms: i64,
    _runner: crate::burn_watch::Runner<'_>,
) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir(home)) else {
        return Ok(());
    };
    let mut undelivered = Vec::new();
    for entry in entries.flatten() {
        let file = entry.path();
        if file.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let Some(record) = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
        else {
            continue;
        };
        match verdict(&record, now_ms, &alive) {
            Verdict::Wait => {}
            Verdict::Expire => {
                eprintln!("{SENDER}: {} expired with no notice delivered", record.name);
                remove(&file);
            }
            Verdict::Owe(text) if deliver(&record, &text) => remove(&file),
            Verdict::Owe(_) => undelivered.push(record.name),
        }
    }
    if undelivered.is_empty() {
        return Ok(());
    }
    Err(format!(
        "no notice delivered for {}",
        undelivered.join(", ")
    ))
}

#[cfg(test)]
#[path = "headless_exit_watch_tests.rs"]
mod tests;
