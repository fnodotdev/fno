//! The tick's phase clock and its one subprocess door.
//!
//! Every phase body runs under a slice. All slow work is a child process, so
//! the door bounds each child by the phase deadline and kills its process
//! group on a cut; the cut then travels up as [`DoorError::Cut`], releasing
//! locks on the way. A hang inside this process is the wall backstop's job.

use std::path::Path;
use std::process::Stdio;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

const DRAIN_GRACE: Duration = Duration::from_secs(5);

static PHASE: Mutex<String> = Mutex::new(String::new());
static DEADLINE: Mutex<Option<Instant>> = Mutex::new(None);
/// The running child's group id, 0 when none. A lock, not an atomic: the
/// signal path holds it while it signals, and the capture clears it under
/// the same lock before the reap, so no signal can follow the reap.
static ACTIVE_PGID: Mutex<i32> = Mutex::new(0);
static PROGRESS: OnceLock<Mutex<std::collections::BTreeMap<String, String>>> = OnceLock::new();

#[derive(Debug, PartialEq)]
pub(crate) enum DoorError {
    /// The phase deadline fired; the caller stops and lets the runner report.
    Cut,
    Failed(String),
}

pub(crate) fn set_phase(name: &str) {
    if let Ok(mut phase) = PHASE.lock() {
        *phase = name.to_string();
    }
}

pub(crate) fn phase() -> String {
    PHASE.lock().map(|p| p.clone()).unwrap_or_default()
}

pub(crate) fn set_deadline(deadline: Option<Instant>) {
    if let Ok(mut slot) = DEADLINE.lock() {
        *slot = deadline;
    }
}

/// Seconds left in the armed phase; `None` when no phase is armed.
pub(crate) fn left() -> Option<f64> {
    let deadline = (*DEADLINE.lock().ok()?)?;
    Some(
        deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f64(),
    )
}

pub(crate) fn check() -> Result<(), DoorError> {
    match left() {
        Some(s) if s <= 0.0 => Err(DoorError::Cut),
        _ => Ok(()),
    }
}

fn progress() -> &'static Mutex<std::collections::BTreeMap<String, String>> {
    PROGRESS.get_or_init(Default::default)
}

/// A phase's partial-work note, so a cut hands back what it did.
pub(crate) fn note(phase: &str, text: String) {
    if let Ok(mut map) = progress().lock() {
        map.insert(phase.to_string(), text);
    }
}

pub(crate) fn take_note(phase: &str) -> Option<String> {
    progress().lock().ok()?.remove(phase)
}

/// A cut child's last `progress: ` stderr line becomes its phase's note, so the
/// starved row says what the child finished before the cut.
fn keep_progress(stderr: &str) {
    let last = stderr
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("progress: "));
    if let Some(line) = last {
        let phase = phase();
        let base = phase.split(':').next().unwrap_or_default();
        note(base, line.to_string());
    }
}

/// Kill the running child's group. The SIGTERM path uses it, so a booted-out
/// tick cannot leave a merge running in a group launchd no longer tracks.
pub(crate) fn kill_active_child() {
    let mut pgid = active_pgid();
    if *pgid > 0 {
        crate::bounded_spawn::killpg(*pgid);
    }
    *pgid = 0;
}

fn active_pgid() -> MutexGuard<'static, i32> {
    ACTIVE_PGID.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub(crate) struct Call<'a> {
    pub program: &'a std::ffi::OsStr,
    pub args: &'a [String],
    pub stdin: Option<String>,
    pub cwd: Option<&'a Path>,
    pub env: &'a [(&'a str, String)],
    pub timeout_s: f64,
}

/// Run one child under `min(timeout, phase left)`. An overrun of the phase is
/// a cut. An overrun of the call's own bound is a plain failure, spelled
/// `timed out after`, which the merge phase maps to `grant_queue_timeout`.
/// A pipe a descendant still holds after the exit, or one past the keep
/// limit, is a failure too: a read cut short is never a clear answer.
pub(crate) fn run(call: Call<'_>) -> Result<Output, DoorError> {
    let display = call.program.to_string_lossy().to_string();
    let (output, cut) = capture(call)?;
    match cut {
        None => Ok(output),
        Some(cut) => Err(DoorError::Failed(format!(
            "{display}: output cut: {cut} after exit {}",
            output.code
        ))),
    }
}

/// [`run`] for a spawn or a status-only poll, which is done once the child
/// exits: a pipe held after the exit keeps what was read and the exit code,
/// and the caller decides from them, so a spawn that exited 0 is not run
/// again.
pub(crate) fn run_settled(call: Call<'_>) -> Result<Output, DoorError> {
    capture(call).map(|(output, _)| output)
}

fn capture(call: Call<'_>) -> Result<(Output, Option<fno_proto::capture::Cut>), DoorError> {
    check()?;
    let own = Duration::from_secs_f64(call.timeout_s.max(0.05));
    let started = Instant::now();
    let deadline = match left() {
        Some(phase_left) => started + own.min(Duration::from_secs_f64(phase_left)),
        None => started + own,
    };
    let cwd = call.cwd.unwrap_or(Path::new("."));
    let mut command = fno_proto::git::tool_in(call.program, call.args, cwd);
    command
        .stdin(if call.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in call.env {
        command.env(key, value);
    }
    crate::github_app::inject(&mut command, std::ffi::OsStr::new(call.program));
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let display = call.program.to_string_lossy().to_string();
    let child = command
        .spawn()
        .map_err(|e| DoorError::Failed(format!("{display}: {e}")))?;
    *active_pgid() = child.id() as i32;
    let limits = fno_proto::capture::Limits {
        after_exit: DRAIN_GRACE,
        ..fno_proto::capture::Limits::until(deadline)
    };
    let captured = fno_proto::capture::capture_with(
        child,
        call.stdin.map(String::into_bytes),
        limits,
        crate::pid::Pid::kill_child_group,
        |child| crate::bounded_spawn::exited_unreaped(child),
        |_| *active_pgid() = 0,
    )
    .map_err(|e| DoorError::Failed(format!("{display}: {e}")))?;
    let output = captured.output;
    if captured.cut == Some(fno_proto::capture::Cut::TimedOut) {
        let cut = matches!(left(), Some(s) if s <= 0.0);
        if cut {
            keep_progress(&String::from_utf8_lossy(&output.stderr));
            return Err(DoorError::Cut);
        }
        return Err(DoorError::Failed(format!(
            "{display} timed out after {:.0}s",
            call.timeout_s
        )));
    }
    use std::os::unix::process::ExitStatusExt;
    let status = output.status;
    Ok((
        Output {
            code: status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        captured.cut,
    ))
}

fn self_exe() -> Result<std::path::PathBuf, DoorError> {
    Ok(crate::agent_binary::resolve())
}

/// One round trip with this binary's own door; JSON out, optional JSON in.
pub(crate) fn door(
    args: &[&str],
    stdin: Option<&Value>,
    timeout_s: f64,
) -> Result<Value, DoorError> {
    door_with(args, stdin, timeout_s, run)
}

/// [`door`] for a write that is done once the door exits 0, such as a merge:
/// a pipe held after the exit still parses what was read, so a write that
/// finished is not reported as failed. A read that does not parse is an
/// error, as in [`door`].
pub(crate) fn door_settled(
    args: &[&str],
    stdin: Option<&Value>,
    timeout_s: f64,
) -> Result<Value, DoorError> {
    door_with(args, stdin, timeout_s, run_settled)
}

fn door_with(
    args: &[&str],
    stdin: Option<&Value>,
    timeout_s: f64,
    run: fn(Call<'_>) -> Result<Output, DoorError>,
) -> Result<Value, DoorError> {
    let exe = self_exe()?;
    let argv: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let output = run(Call {
        program: exe.as_os_str(),
        args: &argv,
        stdin: stdin.map(Value::to_string),
        cwd: None,
        env: &[],
        timeout_s,
    })?;
    let name = args.join(" ");
    if output.code != 0 {
        let tail: String = output.stderr.trim().chars().take(200).collect();
        return Err(DoorError::Failed(format!(
            "fno-agent {name} exited {}: {tail}",
            output.code
        )));
    }
    serde_json::from_str(&output.stdout)
        .map_err(|e| DoorError::Failed(format!("fno-agent {name} bad output: {e}")))
}

/// Run this binary's own door with raw args, for a command that speaks exit
/// codes rather than one JSON answer. The code decides, so a pipe a detached
/// child holds after the exit does not turn a finished run into a failure.
pub(crate) fn door_raw(args: &[String], timeout_s: f64) -> Result<Output, DoorError> {
    let exe = self_exe()?;
    run_settled(Call {
        program: exe.as_os_str(),
        args,
        stdin: None,
        cwd: None,
        env: &[],
        timeout_s,
    })
}

/// Run a read this process cannot kill on a helper thread, abandoning it at
/// the bound. Only for reads: an abandoned one writes nothing the tick needs.
pub(crate) fn bounded_read<T: Send + 'static>(
    timeout_s: f64,
    read: impl FnOnce() -> T + Send + 'static,
) -> Result<T, DoorError> {
    check()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read());
    });
    let phase_left = left().unwrap_or(f64::MAX);
    let bound = timeout_s.min(phase_left).max(0.05);
    rx.recv_timeout(Duration::from_secs_f64(bound))
        .map_err(|_| {
            if phase_left <= timeout_s {
                DoorError::Cut
            } else {
                DoorError::Failed(format!("read timed out after {timeout_s:.0}s"))
            }
        })
}
