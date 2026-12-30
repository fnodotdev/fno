//! How an exited keeper-lane thread row comes back.
//!
//! After the resume door proves the row's contract carries a same-id revival
//! (`[harness.<h>.keeper]` lists `resume_session_id`), this module composes
//! the pieces that already exist: the keeper socket probe
//! (`daemon::probe_keeper_socket`), the worker lane
//! (`lane::runtime_lane`), the thread socket path and row flip
//! (`convert::keeper_rebind`), and the keeper mail lane. It starts the
//! worker lane's `--keeper` form on the row's own `interactive_resume` argv,
//! proves the child stayed up, and flips the SAME registry row live.
//!
//! Port seam: the Python spawn lane (`_lane_b_thread_spawn`) is the other
//! keeper launcher. When the keeper spawn ports to Rust it should call this
//! module's launch step with an `interactive_create` form and delete the
//! Python leg.

use crate::pid::Pid;
use crate::state::RegistryEntry;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long the revival waits for the fresh keeper's first Identify: the
/// same bound the Python lane-B spawn allows its keeper to answer in.
const IDENTIFY_WINDOW: Duration = Duration::from_secs(10);
/// Poll cadence while waiting for that first Identify.
const IDENTIFY_POLL: Duration = Duration::from_millis(250);

/// Everything the launcher spawns: the full keeper argv (worker binary
/// first), where it runs, where its stderr goes, and the identity it is
/// stamped with. Built before launch so a test's launcher can record it.
pub(crate) struct LaunchSpec {
    pub argv: Vec<String>,
    pub sock: PathBuf,
    pub cwd: PathBuf,
    pub keeper_log: PathBuf,
    pub agent_name: String,
    pub harness: String,
    pub session_id: String,
}

/// The keeper child argv and the effective posture word. `base` is the
/// rendered `interactive_resume` form the door built; the posture tokens and
/// the model axis are the only additions, so the revival relaunches the same
/// conversation the contract names instead of re-deriving the row's extras.
pub(crate) fn revival_argv(
    harness: &str,
    base: &[String],
) -> Result<(Vec<String>, String), String> {
    let mut argv = base.to_vec();
    let posture = crate::agy_launch::keeper_posture(harness, "thread")?;
    argv.extend(posture.tokens);
    Ok((argv, posture.effective))
}

/// The production wrapper: real gate, real probe, real launcher. Loads the
/// row fresh so the posture reads the registry's own answer, and derives the
/// thread socket path the keeper sweep binds by.
pub(crate) fn revive(
    home: &crate::paths::AgentsHome,
    row_name: &str,
    harness: &str,
    session_id: &str,
    cwd: &str,
    base_argv: &[String],
    message: Option<&str>,
) -> i32 {
    let row = match crate::state::load_registry(&home.registry_json())
        .ok()
        .and_then(|registry| registry.entries.into_iter().find(|e| e.name == row_name))
    {
        Some(row) => row,
        None => {
            eprintln!("fno agent session resume: row {row_name} is no longer in the registry");
            return 13;
        }
    };
    let state_root = home.root().parent().unwrap_or(home.root());
    let sock = crate::convert::keeper_rebind::thread_socket_path(state_root, row_name);
    revive_with(
        home,
        &row,
        harness,
        session_id,
        cwd,
        base_argv,
        message,
        &sock,
        |sock| crate::daemon::probe_keeper_socket(sock, Duration::from_secs(2)),
        launch_keeper,
        terminate_keeper,
    )
}

/// The seam the unit tests drive: every machine touch arrives as a closure,
/// so the ordering and the guards here are provable without a gate daemon or
/// a real keeper.
#[allow(clippy::too_many_arguments)]
pub(crate) fn revive_with<P, L, K>(
    home: &crate::paths::AgentsHome,
    row: &RegistryEntry,
    harness: &str,
    session_id: &str,
    cwd: &str,
    base_argv: &[String],
    message: Option<&str>,
    sock: &Path,
    probe: P,
    launch: L,
    kill: K,
) -> i32
where
    P: Fn(&Path) -> crate::daemon::KeeperProbe,
    L: FnMut(&LaunchSpec) -> Result<u32, String>,
    K: Fn(u32),
{
    let row_name = &row.name;
    let (completed_argv, posture_word) = match revival_argv(harness, base_argv) {
        Ok(completed) => completed,
        Err(reason) => {
            eprintln!("fno agent session resume: {row_name}: {reason}");
            crate::resume_gate::release_revival_claims(session_id);
            return 13;
        }
    };
    let keeper_log = home.root().join(row_name).join("keeper.log");
    // A live keeper at this path is the session itself; silence is never
    // death; a file with nobody behind it is a kill -9 remainder.
    match probe(sock) {
        crate::daemon::KeeperProbe::Answered(reply) => {
            let (answered, _, _) = reply_parts(&reply);
            let answered = answered.as_deref().unwrap_or("");
            if answered == session_id {
                println!(
                    "fno agent session resume: {row_name} is already live on its keeper at {}; \
                     nothing was launched",
                    sock.display()
                );
                return 0;
            }
            eprintln!(
                "fno agent session resume: {row_name}: the keeper at {} answers session \
                 {answered:?}, not the resumed {session_id:?}; nothing was launched",
                sock.display()
            );
            crate::resume_gate::release_revival_claims(session_id);
            return 13;
        }
        crate::daemon::KeeperProbe::Silent => {
            eprintln!(
                "fno agent session resume: {row_name}: the keeper at {} accepted the probe and \
                 stayed silent; silence never proves death, so nothing was launched",
                sock.display()
            );
            crate::resume_gate::release_revival_claims(session_id);
            return 13;
        }
        crate::daemon::KeeperProbe::NoListener => {
            let _ = std::fs::remove_file(sock);
        }
    }
    let worker_launch = match crate::lane::runtime_lane(crate::lane::Lane::Worker) {
        Some(lane) => lane,
        None => {
            eprintln!(
                "fno agent session resume: {row_name}: no fno image found; \
                 install the runtime first"
            );
            crate::resume_gate::release_revival_claims(session_id);
            return 13;
        }
    };
    let mut argv = vec![worker_launch.image.to_string_lossy().into_owned()];
    argv.extend(worker_launch.lane_argv.iter().map(|s| s.to_string()));
    argv.extend([
        "--keeper".to_string(),
        "--sock".to_string(),
        sock.to_string_lossy().into_owned(),
        "--session".to_string(),
        row_name.clone(),
        "--pane-key".to_string(),
        session_id.to_string(),
        "--cwd".to_string(),
        cwd.to_string(),
        "--".to_string(),
    ]);
    argv.extend(completed_argv);
    let spec = LaunchSpec {
        argv,
        sock: sock.to_path_buf(),
        cwd: PathBuf::from(cwd),
        keeper_log: keeper_log.clone(),
        agent_name: row_name.clone(),
        harness: harness.to_string(),
        session_id: session_id.to_string(),
    };
    let (launched, outcome) = match launch_and_identify(&spec, &probe, launch) {
        Err(reason) => {
            eprintln!(
                "fno agent session resume: {row_name}: failed to launch the keeper on {}: {reason}; \
                 see {}",
                sock.display(),
                keeper_log.display()
            );
            crate::resume_gate::release_revival_claims(session_id);
            return 1;
        }
        Ok(pair) => pair,
    };
    // The keeper binds the socket only after hosting the child, so the first
    // Identify that names the id the child argv carries (or, for a create
    // form that carries none, no id at all) AND this keeper pid proves the
    // launch is ours. Another pid answering means a concurrent revival won
    // the socket; ours exited refusing to bind a served socket, and the
    // winner owns the row flip.
    let (keeper_pid, child_pid) = match outcome {
        IdentifyOutcome::Ours {
            keeper_pid,
            child_pid,
        } => (keeper_pid, child_pid),
        IdentifyOutcome::Wrong {
            answered_sid: Some(s),
            ..
        } if s == session_id => {
            println!(
                "fno agent session resume: {row_name} is live on its keeper at {} \
                 (a concurrent resume revived it); nothing more was launched",
                sock.display()
            );
            return 0;
        }
        IdentifyOutcome::Wrong {
            answered_sid,
            answered_pid,
        } => {
            kill(launched);
            eprintln!(
                "fno agent session resume: {row_name}: the keeper at {} answered session \
                 {answered_sid:?} pid {answered_pid:?}, not this revival (pid {launched}); \
                 see {}",
                sock.display(),
                keeper_log.display()
            );
            crate::resume_gate::release_revival_claims(session_id);
            return 1;
        }
        IdentifyOutcome::TimedOut => {
            kill(launched);
            eprintln!(
                "fno agent session resume: {row_name}: the keeper at {} never answered Identify \
                 within {}s; see {}",
                sock.display(),
                IDENTIFY_WINDOW.as_secs(),
                keeper_log.display()
            );
            crate::resume_gate::release_revival_claims(session_id);
            return 1;
        }
    };
    // Proof of life, then the flip: a keeper that exits right after launch
    // unlinks its socket, and a row flipped onto that corpse would read live
    // while hosting nothing.
    std::thread::sleep(crate::pane_relaunch::PANE_PROOF_WINDOW);
    if let crate::daemon::KeeperProbe::NoListener = probe(sock) {
        let tail = last_line(&keeper_log);
        append_resume_event(
            home,
            "agent_resume_failed",
            row_name,
            harness,
            session_id,
            cwd,
            sock,
            Some("keeper-child-exited"),
        );
        eprintln!(
            "fno agent session resume: {row_name}: the {harness} child exited within {}s; the row \
             is unchanged. Last keeper.log line: {tail}",
            crate::pane_relaunch::PANE_PROOF_WINDOW.as_secs()
        );
        crate::resume_gate::release_revival_claims(session_id);
        return 1;
    }
    let outcome = crate::convert::keeper_rebind::RebindOutcome {
        socket: sock.to_string_lossy().into_owned(),
        keeper_pid,
        child_pid: child_pid.unwrap_or(0),
        session_id: session_id.to_string(),
        keeper_start_time: crate::daemon::process_start_time(keeper_pid),
    };
    // Compare-and-set: the row must still exist, must not be live, and must
    // still carry the resumed session id. Guards read before any mutation
    // (the write path persists whatever the closure left behind), so a failed
    // guard leaves the registry exactly as the other writer left it - and no
    // keeper runs that no row tracks.
    let flip = crate::state::update_registry(&home.registry_json(), |reg| -> Result<(), String> {
        let entry = reg
            .entries
            .iter_mut()
            .find(|e| &e.name == row_name)
            .ok_or_else(|| format!("row {row_name} is no longer in the registry"))?;
        if entry.status == crate::AgentStatus::Live {
            return Err("the row is already live; the reconcile sweep owns liveness".to_string());
        }
        if entry.harness_session_id.as_deref() != Some(session_id) {
            return Err(format!(
                "the row now carries session {:?}, not the resumed {session_id:?}",
                entry.harness_session_id.as_deref().unwrap_or("")
            ));
        }
        entry.status = crate::AgentStatus::Live;
        crate::convert::keeper_rebind::flipped_row(entry, &outcome);
        Ok(())
    });
    // The closure's own guard refusal rides back nested: `Ok(Err(reason))`.
    let flip_failure = match flip {
        Err(error) => Err(error.to_string()),
        Ok(Err(reason)) => Err(reason),
        Ok(Ok(())) => Ok(()),
    };
    if let Err(reason) = flip_failure {
        kill(keeper_pid);
        eprintln!(
            "fno agent session resume: {row_name}: the keeper was stopped and the row left as the \
             other writer left it: {reason}"
        );
        crate::resume_gate::release_revival_claims(session_id);
        return 13;
    }
    append_resume_event(
        home,
        "agent_resumed",
        row_name,
        harness,
        session_id,
        cwd,
        sock,
        None,
    );
    println!(
        "fno agent session resume: {row_name} is live on its keeper {} (keeper pid {keeper_pid}, \
         child pid {}, posture {posture_word}); fno mux thread {row_name} opens a view",
        sock.display(),
        outcome.child_pid
    );
    if let Some(text) = message.map(str::trim).filter(|t| !t.is_empty()) {
        // The revived TUI paints its composer a moment after it starts.
        let painted_by = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let sent = loop {
            let sent = crate::mail_inject::deliver_via_keeper_socket(
                session_id,
                text,
                crate::mail_inject::DEFAULT_ATTEMPTS,
                crate::mail_inject::DEFAULT_INTERVAL_MS,
                crate::mail_inject::enter_delay_for_harness(harness),
            );
            if sent != Err("prompt-unread") || std::time::Instant::now() >= painted_by {
                break sent;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        };
        if let Err(reason) = sent {
            eprintln!(
                "fno agent session resume: revived {row_name}, but the message was not delivered: \
                 {reason}; resend with fno mail send {row_name}"
            );
            return 1;
        }
    }
    0
}

/// The identify reply's three facts, each read back and never assumed:
/// session id re-derived from the argv (the same read the keeper sweep and
/// the rebind verify apply), the keeper pid, and the child pid.
fn reply_parts(reply: &Value) -> (Option<String>, Option<u32>, Option<u32>) {
    let argv: Vec<String> = reply
        .get("argv")
        .and_then(Value::as_array)
        .map(|argv| {
            argv.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let pid = |key: &str| {
        reply
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|p| u32::try_from(p).ok())
    };
    (
        crate::pane_keeper::session_id_from_argv(&argv),
        pid("keeper_pid"),
        pid("child_pid"),
    )
}

fn last_line(path: &Path) -> String {
    let Ok(content) = std::fs::read_to_string(path) else {
        return "(unreadable)".to_string();
    };
    content
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("(empty)")
        .to_string()
}

fn append_resume_event(
    home: &crate::paths::AgentsHome,
    kind: &str,
    row_name: &str,
    harness: &str,
    session_id: &str,
    cwd: &str,
    sock: &Path,
    reason: Option<&str>,
) {
    let mut fields: Vec<(&str, Value)> = vec![
        ("name", Value::String(row_name.to_string())),
        ("provider", Value::String(harness.to_string())),
        ("session_id", Value::String(session_id.to_string())),
        ("cwd", Value::String(cwd.to_string())),
        ("substrate", Value::String("thread".to_string())),
        ("socket", Value::String(sock.to_string_lossy().into_owned())),
    ];
    if let Some(reason) = reason {
        fields.push(("reason", Value::String(reason.to_string())));
    }
    crate::client_commands::append_agents_event(
        &crate::client_commands::trace_events_path(home),
        kind,
        &fields,
    );
}

/// What the launch-and-Identify step concluded for the keeper it launched.
/// Killing is the caller's move: the revival and the create arm map these
/// outcomes onto different refusals (concurrent-won vs collision-vs-identity).
pub(crate) enum IdentifyOutcome {
    /// The keeper answered Identify naming BOTH the session id its child
    /// argv carries (a create form that carries none may answer null) AND
    /// this keeper pid: the launch is ours.
    Ours {
        keeper_pid: u32,
        child_pid: Option<u32>,
    },
    /// A keeper answered but not provably ours. `answered_sid` matching the
    /// launched session id with a different pid is the revival's
    /// concurrent-won case; anything else is a collision or an identity bug,
    /// split by the caller's own pid liveness read.
    Wrong {
        answered_sid: Option<String>,
        answered_pid: Option<u32>,
    },
    /// No keeper answered within [`IDENTIFY_WINDOW`].
    TimedOut,
}

/// Launch the keeper in `spec` and wait out its first Identify, the step both
/// keeper launchers share. Extracted from `revive_with` so the create arm
/// (`keeper_spawn`) launches through the same loop instead of a copy: same
/// window, same poll cadence, same session-and-pid proof, and no kill here -
/// every failure leaves the launched pid with the caller, which owns the
/// refusal text and the autopsy pointer.
pub(crate) fn launch_and_identify<P, L>(
    spec: &LaunchSpec,
    probe: P,
    mut launch: L,
) -> Result<(u32, IdentifyOutcome), String>
where
    P: Fn(&Path) -> crate::daemon::KeeperProbe,
    L: FnMut(&LaunchSpec) -> Result<u32, String>,
{
    let launched = launch(spec)?;
    let deadline = std::time::Instant::now() + IDENTIFY_WINDOW;
    // The session id the CHILD argv carries, parsed exactly as the keeper
    // parses its own Identify reply. A create form that carries no id (agy's
    // bare launch since 6805ab42ac) yields None, and identity rests on the
    // keeper pid alone; an answered id names the argv's id or the claimed
    // session (a revival's argv can lag the row it races).
    let expected_sid = crate::pane_keeper::session_id_from_argv(&spec.argv);
    loop {
        if let crate::daemon::KeeperProbe::Answered(reply) = probe(&spec.sock) {
            let (answered_sid, keeper_pid, child_pid) = reply_parts(&reply);
            match (answered_sid, keeper_pid) {
                (Some(s), Some(p))
                    if (Some(s.as_str()) == expected_sid.as_deref() || s == spec.session_id)
                        && p == launched =>
                {
                    return Ok((
                        launched,
                        IdentifyOutcome::Ours {
                            keeper_pid: p,
                            child_pid,
                        },
                    ));
                }
                (None, Some(p)) if expected_sid.is_none() && p == launched => {
                    return Ok((
                        launched,
                        IdentifyOutcome::Ours {
                            keeper_pid: p,
                            child_pid,
                        },
                    ));
                }
                (answered_sid, answered_pid) => {
                    return Ok((
                        launched,
                        IdentifyOutcome::Wrong {
                            answered_sid,
                            answered_pid,
                        },
                    ));
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            return Ok((launched, IdentifyOutcome::TimedOut));
        }
        std::thread::sleep(IDENTIFY_POLL);
    }
}

/// The production launcher: a fresh session for the keeper (the same
/// detachment `start_new_session=True` gives the Python spawn), stdio dark
/// except stderr appended to the keeper log the Python lane writes, and the
/// identity stamp a spawn child carries.
pub(crate) fn launch_keeper(spec: &LaunchSpec) -> Result<u32, String> {
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new(&spec.argv[0]);
    command.args(&spec.argv[1..]);
    command.current_dir(&spec.cwd);
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::null());
    if let Some(parent) = spec.keeper_log.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&spec.keeper_log)
        .map_err(|e| format!("open {}: {e}", spec.keeper_log.display()))?;
    command.stderr(std::process::Stdio::from(log));
    // The keeper binds the socket itself but never makes its directory; the
    // Python spawn lane mkdirs the same parent before its Popen.
    if let Some(parent) = spec.sock.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    command.process_group(0);
    crate::claims::stamp_command_env(
        &mut command,
        Some(&spec.agent_name),
        &spec.harness,
        Some(&spec.session_id),
    );
    crate::spawn::git_identity::stamp(&mut command);
    command.env("FNO_AGENT_SESSION_ID", &spec.session_id);
    command
        .spawn()
        .map(|child| {
            crate::runtime::arm_pass::note_launch();
            let pid = child.id();
            crate::orphan_reap::release_child(pid);
            pid
        })
        .map_err(|e| format!("spawn {}: {e}", spec.argv[0]))
}

/// Stop a keeper this revival started or named: SIGTERM, then SIGKILL once
/// the grace passes, so a wedged keeper never outlives its refusal.
pub(crate) fn terminate_keeper(pid: u32) {
    let Some(pid) = Pid::new(pid) else {
        return;
    };
    pid.signal(libc::SIGTERM);
    for _ in 0..20 {
        // This process launched the keeper, so waitpid reaps the corpse a
        // probe would still see (a zombie answers the existence probe).
        // ECHILD means it was never ours: fall back to the probe.
        // SAFETY: WNOHANG wait delivers nothing.
        let reaped = unsafe { libc::waitpid(pid.as_raw(), std::ptr::null_mut(), libc::WNOHANG) };
        let gone = reaped == pid.as_raw() || (reaped < 0 && !pid.probe());
        if gone {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    pid.signal(libc::SIGKILL);
}

#[cfg(test)]
#[path = "keeper_revival_tests.rs"]
mod tests;
