//! The keeper-rebind strategy: the child never stops.
//!
//! A keeper-lane pane's PTY already lives in a
//! `fno agent internal runtime worker --pane` process, the same image the
//! thread keeper runs on. The two lanes
//! differ in exactly two ways: which directory the socket sits in, and
//! whether the mux server holds the subscriber seat. So the conversion is a
//! rename plus a seat release plus a row flip, with no relaunch anywhere.
//!
//! The premise is measured rather than assumed: a renamed unix socket path
//! still reaches the same listener (macOS 25.3 - the new path answers, the
//! old path refuses with ENOENT), which is what lets the daemon's keeper
//! sweep rebind the row by socket path afterward.

use crate::convert::{ConvertHost, ConvertPlan};

/// What the rebind did, for the receipt. Every field is a fact read back
/// AFTER the move, never one assumed from the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebindOutcome {
    pub socket: String,
    pub keeper_pid: u32,
    pub child_pid: u32,
    pub session_id: String,
    /// The keeper's own process start time, read after it answered. Paired
    /// with `keeper_pid` in the row, because the two are one fact.
    pub keeper_start_time: Option<u64>,
}

/// The thread-lane socket this row's keeper moves to. Named for the ROW, not
/// the pane: the pane id dies with the hand-off, and the row name is what
/// every later reader (the sweep, `fno mux thread <name>`) addresses.
pub fn thread_socket_path(state_root: &std::path::Path, name: &str) -> std::path::PathBuf {
    state_root
        .join("mux")
        .join("threads")
        .join(format!("{name}.sock"))
}

/// Ask the mux server to hand the pane off. Returns the target path on
/// success. Separated from the probe and the flip so a test drives each
/// step, and so the caller can tell a refusal (nothing moved) from a
/// half-move (the socket moved, the row did not).
pub fn hand_off(
    plan: &ConvertPlan,
    target: &std::path::Path,
    run: &dyn Fn(&str, u64, &str) -> Result<(), String>,
) -> Result<(), String> {
    let ConvertHost::KeeperPane { .. } = plan.host else {
        return Err(format!(
            "{} is not keeper-hosted; the rebind strategy has no socket to move",
            plan.name
        ));
    };
    // A hand-off that already landed has no pane left to release. Asking
    // the server to release one again is a refusal on a pane it no longer
    // seats, so the resumed conversion skips straight to the verify.
    let Some((session, pane_id)) = plan.host.pane() else {
        return Ok(());
    };
    run(session, pane_id, &target.to_string_lossy())
}

/// The production hand-off: `fno mux pane kill --hand-off-to`. It rides the
/// kill command because from the server's side it IS the same question - this
/// pane stops being ours - and a second command would duplicate the pane
/// resolution and refusal ladder.
pub fn run_mux_hand_off(session: &str, pane_id: u64, target: &str) -> Result<(), String> {
    let pane_id = pane_id.to_string();
    let run = crate::pane_stop::run_fno(&[
        "mux",
        "pane",
        "kill",
        "--server",
        session,
        &pane_id,
        "--hand-off-to",
        target,
    ])?;
    if run.ok {
        return Ok(());
    }
    Err(format!(
        "mux pane kill --hand-off-to refused: {}",
        run.stderr
    ))
}

/// Read the moved socket back and assert it is the SAME keeper holding the
/// SAME child on the SAME session. A hand-off that answered success but
/// moved something else is exactly what this re-read exists to catch: the
/// row is about to be pointed at whatever is behind this path.
/// `socket` is the path the reply was read FROM, taken as an argument
/// rather than left blank for the caller to patch in. An outcome that
/// leaves it empty reaches `flipped_row` as `Some("")`, and the keeper
/// sweep can bind that row by neither socket nor session id.
pub fn verify_moved(
    plan: &ConvertPlan,
    identify: &serde_json::Value,
    socket: &str,
) -> Result<RebindOutcome, String> {
    let expected_child = plan.host.child_pid();
    let child_pid = identify
        .get("child_pid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or_else(|| "the moved keeper answered no child pid".to_string())?;
    if child_pid != expected_child {
        return Err(format!(
            "the moved keeper holds child {child_pid}, but {} was converted at child \
             {expected_child}; refusing to bind the row to another process",
            plan.name
        ));
    }
    let argv: Vec<String> = identify
        .get("argv")
        .and_then(serde_json::Value::as_array)
        .map(|argv| {
            argv.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let session_id = crate::pane_keeper::session_id_from_argv(&argv)
        .ok_or_else(|| "the moved keeper answers no session id".to_string())?;
    if session_id != plan.session_id {
        return Err(format!(
            "the moved keeper holds session {session_id}, but {} was converted at \
             {}; refusing to bind the row to another session",
            plan.name, plan.session_id
        ));
    }
    let keeper_pid = identify
        .get("keeper_pid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or_else(|| "the moved keeper answered no keeper pid".to_string())?;
    if socket.is_empty() {
        return Err("the moved keeper was read from no socket path".to_string());
    }
    Ok(RebindOutcome {
        socket: socket.to_string(),
        keeper_pid,
        child_pid,
        session_id,
        // Read for the pid this row is about to name, never for the child.
        keeper_start_time: crate::daemon::process_start_time(keeper_pid),
    })
}

/// The row as the thread lane reads it. Applied through the registry write
/// path by the caller; kept as a pure function so the shape is testable
/// without a registry.
pub fn flipped_row(entry: &mut crate::state::RegistryEntry, outcome: &RebindOutcome) {
    entry.substrate = Some("thread".to_string());
    entry.mux = None;
    entry.messaging_socket_path = Some(outcome.socket.clone());
    // `pid` is the KEEPER for a thread row, and `keeper_child_pid` the
    // process the operator sees. A row that left them swapped would have
    // the liveness ladder probing the wrong process.
    entry.pid = Some(outcome.keeper_pid);
    // The stamp moves WITH the pid. `pid_is_ours` compares the recorded
    // stamp against the live one for whatever pid the row names, so a
    // keeper pid left beside the child's stamp reads as a reused pid: the
    // reconcile then marks a live converted row Exited and orphans both
    // processes from the registry. None is the honest answer when the
    // keeper's stamp could not be read, and only costs reuse detection.
    entry.pid_start_time = outcome.keeper_start_time;
    entry.keeper_child_pid = Some(outcome.child_pid);
    entry.host_mode = Some(crate::state::HOST_MODE_INTERACTIVE.to_string());
}

#[cfg(test)]
#[path = "keeper_rebind_tests.rs"]
mod tests;
