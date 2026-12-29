//! Does anything on this machine still run this session? Asked before a pane
//! row whose recorded process is gone is resumed, and before its claim reads
//! dead. Every "cannot tell" is a yes: a second writer is never the fallback.

use crate::harness::{AsHarness, Harness};
use crate::pane_stop::SessionHolder;
use crate::proc_table::ProcRow;

/// The facts one answer reads, each behind a seam a test can stage.
pub(crate) struct Probe<'a> {
    pub in_container: bool,
    pub table: &'a [ProcRow],
    pub me: u32,
    /// Claude's own per-process session records, every kind of session.
    pub claude_holder: &'a dyn Fn(&str) -> SessionHolder,
    /// The pid of the codex app-server whose control socket we can ask.
    pub codex_host_pid: &'a dyn Fn() -> Option<u32>,
    /// Every thread that host has loaded; `Err` for no answer or a cut list.
    pub codex_loaded: &'a dyn Fn() -> Result<Vec<String>, &'static str>,
}

/// Why `session_id` may still be running, or `None` when nothing holds it.
pub(crate) fn refusal(harness: &str, session_id: &str, probe: &Probe<'_>) -> Option<String> {
    if probe.in_container {
        return Some("this process runs in a container and cannot see the host".into());
    }
    if !probe.table.iter().any(|row| row.pid == probe.me) {
        return Some("the process table cannot be read".into());
    }
    let others = probe.table.iter().filter(|row| row.pid != probe.me);
    if let Some(row) = others
        .clone()
        .find(|row| names_session(&row.command, session_id))
    {
        return Some(format!("pid {} still names session {session_id}", row.pid));
    }
    match harness.as_harness() {
        Harness::Claude => match (probe.claude_holder)(session_id) {
            SessionHolder::Held { why, .. } | SessionHolder::Unmeasured(why) => Some(why),
            SessionHolder::NotHeld(_) => None,
        },
        Harness::Codex => codex_refusal(session_id, others, probe),
        Harness::Opencode => others
            .clone()
            .find(|row| row.command.contains("opencode") && row.command.contains(" serve"))
            .map(|row| format!("an opencode server (pid {}) is running", row.pid)),
        _ => None,
    }
}

fn codex_refusal<'t>(
    session_id: &str,
    others: impl Iterator<Item = &'t ProcRow>,
    probe: &Probe<'_>,
) -> Option<String> {
    let hosts: Vec<u32> = others
        .filter(|row| row.command.contains("codex") && row.command.contains(" app-server"))
        .filter(|row| !row.command.contains("pid-update-loop"))
        .map(|row| row.pid)
        .collect();
    if hosts.is_empty() {
        return None;
    }
    let known = (probe.codex_host_pid)();
    if let Some(pid) = hosts.iter().find(|pid| Some(**pid) != known) {
        return Some(format!("codex app-server pid {pid} cannot be asked"));
    }
    match (probe.codex_loaded)() {
        Err(reason) => Some(format!("the codex app-server did not answer ({reason})")),
        Ok(ids) => ids
            .iter()
            .any(|id| id == session_id)
            .then(|| format!("the codex app-server has thread {session_id} loaded")),
    }
}

/// True when a command line resumes or names `session_id` as its own. An
/// `fno` command that takes the id as an argument is not a writer.
fn names_session(command: &str, session_id: &str) -> bool {
    if session_id.is_empty() {
        return false;
    }
    let mut tokens = command.split_whitespace();
    let program = tokens.next().unwrap_or_default();
    let base = program.rsplit('/').next().unwrap_or(program);
    if base.starts_with("fno") {
        return false;
    }
    let mut flagged = false;
    for token in tokens {
        if flagged && token == session_id {
            return true;
        }
        if token
            .split_once('=')
            .is_some_and(|(flag, value)| flag.starts_with("--") && value == session_id)
        {
            return true;
        }
        flagged = matches!(
            token,
            "--resume" | "-r" | "--session-id" | "--session" | "resume"
        );
    }
    false
}

/// [`refusal`] against this machine.
pub(crate) fn live_refusal(harness: &str, session_id: &str) -> Option<String> {
    let (table, _) = crate::proc_table::process_table();
    refusal(
        harness,
        session_id,
        &Probe {
            in_container: std::path::Path::new("/.dockerenv").exists()
                || std::path::Path::new("/run/.containerenv").exists(),
            table: &table,
            me: std::process::id(),
            claude_holder: &|sid| {
                let dirs = crate::claude_ask::ClaudeHome::from_env().sessions_dirs();
                crate::claude_sessions::session_record_holder(&dirs, sid, &|pid| {
                    crate::claims::process_create_time_ms(pid as i32)
                })
            },
            codex_host_pid: &|| {
                crate::codex_inject::CodexDaemonAdapter::from_environment()
                    .provider_pid_start()
                    .map(|(pid, _)| pid)
            },
            codex_loaded: &crate::codex_inject::loaded_thread_ids_blocking,
        },
    )
}

/// True when the row is a pane row that still reads running while its
/// recorded process is gone or replaced: what a crash leaves behind.
pub(crate) fn pane_process_gone(entry: &crate::state::RegistryEntry) -> bool {
    let running_word = !matches!(
        entry.status,
        crate::AgentStatus::Exited | crate::AgentStatus::PermanentDead
    );
    let Some(pid) = entry.pid.filter(|_| running_word && entry.mux.is_some()) else {
        return false;
    };
    crate::daemon::pid_is_gone(pid)
        || matches!(
            (entry.pid_start_time, crate::daemon::process_start_time(pid)),
            (Some(recorded), Some(now)) if recorded != now
        )
}

/// The resume refusal for a session whose pane row a crash left behind.
/// `None` for every other row, which keeps the answers it had.
pub(crate) fn crashed_row_refusal(
    home: &crate::paths::AgentsHome,
    session_id: &str,
) -> Option<String> {
    let registry = crate::state::load_registry(&home.registry_json()).ok()?;
    let entry = registry
        .entries
        .iter()
        .find(|e| e.harness_session_id.as_deref() == Some(session_id))?;
    if !pane_process_gone(entry) {
        return None;
    }
    live_refusal(entry.harness_name(), session_id)
        .map(|why| format!("{} may still be running: {why}", entry.name))
}

#[cfg(test)]
#[path = "session_holder_tests.rs"]
mod tests;
