//! The bound around an installer child (`cargo install`) that `fno doctor
//! update` waits on. The child leads its own process group, so one kill
//! reaches the rustc and build-script processes under it. Three things end
//! the wait: the child exits, the bound passes, or this process is told to
//! stop (SIGINT, SIGTERM, SIGHUP). Without the last, a dead parent shell
//! left the cargo child running as an orphan that held its build locks.
//! SIGKILL of this process cannot be caught; that case still leaks the child.

use fno_agent::cargo_build_dirs::CARGO_LOCKS;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

/// A cold build of the workspace on a busy fleet host stays well inside this.
pub(crate) const CARGO_INSTALL_BOUND: Duration = Duration::from_secs(90 * 60);

/// A build that outlasts this names any other cargo holding a build lock.
const HOLDER_NOTICE_AFTER: Duration = Duration::from_secs(120);

/// Exit code reported when the bound passed or a signal stopped the wait.
const KILLED_CODE: i32 = 1;

/// The stop signal that reached this process, 0 for none.
static STOP_SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn request_stop(sig: libc::c_int) {
    STOP_SIGNAL.store(sig, Ordering::SeqCst);
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    Exited(i32),
    TimedOut,
    /// This process was told to stop; carries the signal number.
    Interrupted(i32),
}

impl Ended {
    pub(crate) fn code(&self) -> i32 {
        match self {
            Ended::Exited(code) => *code,
            Ended::TimedOut | Ended::Interrupted(_) => KILLED_CODE,
        }
    }
}

/// Run `command` as a group leader, stdio inherited, until it exits, `bound`
/// passes, or a stop signal arrives. The group is killed in the last two.
pub(crate) fn run_group_bounded(command: &mut Command, bound: Duration) -> std::io::Result<Ended> {
    command.process_group(0);
    let mut child = crate::process_admission::std_spawn(command)?;
    STOP_SIGNAL.store(0, Ordering::SeqCst);
    let handler = request_stop as extern "C" fn(libc::c_int) as libc::sighandler_t;
    let signals = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    let previous: Vec<libc::sighandler_t> = signals
        .iter()
        .map(|sig| unsafe { libc::signal(*sig, handler) })
        .collect();
    let started = Instant::now();
    let deadline = started + bound;
    let mut named_holders = false;
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(Ended::Exited(status.code().unwrap_or(KILLED_CODE))),
            Ok(None) if STOP_SIGNAL.load(Ordering::SeqCst) != 0 => {
                break Ok(Ended::Interrupted(STOP_SIGNAL.load(Ordering::SeqCst)))
            }
            Ok(None) if Instant::now() >= deadline => break Ok(Ended::TimedOut),
            Ok(None) => {
                if !named_holders && started.elapsed() >= HOLDER_NOTICE_AFTER {
                    named_holders = true;
                    for held in other_cargo_holders(child.id()) {
                        eprintln!("fno doctor update: still installing; {held}");
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => break Err(e),
        }
    };
    if !matches!(ended, Ok(Ended::Exited(_))) {
        crate::pid::Pid::kill_child_group(&child);
        child.wait().ok();
    }
    for (sig, old) in signals.iter().zip(previous) {
        // SAFETY: restores the disposition read back from the same call.
        unsafe { libc::signal(*sig, old) };
    }
    ended
}

/// `pid (command) holds path` lines for every cargo or rustc process holding
/// one of cargo's lock files, best effort (lsof absent or slow answers empty).
pub(crate) fn cargo_lock_holders() -> Vec<String> {
    let mut command = crate::process_admission::std_command("lsof");
    command.args(["-nP", "-w", "-F", "pcn", "-c", "cargo", "-c", "rustc"]);
    let Ok(run) = crate::process_admission::output_with_timeout(&mut command, 15) else {
        return Vec::new();
    };
    parse_lock_holders(&String::from_utf8_lossy(&run.output.stdout))
}

/// Lock holders that are cargo itself and not the install child: another
/// build this one may be queued behind. Our own rustc children are not cargo.
fn other_cargo_holders(own_pid: u32) -> Vec<String> {
    let own = format!("pid {own_pid} ");
    cargo_lock_holders()
        .into_iter()
        .filter(|held| held.contains("(cargo)") && !held.starts_with(&own))
        .collect()
}

/// Parse `lsof -F pcn` output: `p<pid>`, `c<command>`, then `n<path>` per file.
pub(crate) fn parse_lock_holders(lsof: &str) -> Vec<String> {
    let (mut pid, mut name) = (String::new(), String::new());
    let mut found: Vec<String> = Vec::new();
    for line in lsof.lines() {
        let Some(tag) = line.chars().next() else {
            continue;
        };
        let rest = line.get(tag.len_utf8()..).unwrap_or_default();
        match tag {
            'p' => pid = rest.to_string(),
            'c' => name = rest.to_string(),
            'n' if CARGO_LOCKS.iter().any(|lock| rest.ends_with(lock)) => {
                let held = format!("pid {pid} ({name}) holds {rest}");
                if !found.contains(&held) {
                    found.push(held);
                }
            }
            _ => {}
        }
    }
    found
}

/// The lines a killed install prints so the operator sees who held the lock.
pub(crate) fn lock_holder_report(ended: &Ended) -> Vec<String> {
    let why = match ended {
        Ended::TimedOut => format!(
            "cargo install passed its {} minute bound and was killed",
            CARGO_INSTALL_BOUND.as_secs() / 60
        ),
        Ended::Interrupted(_) => {
            "cargo install was killed: fno doctor update was told to stop".into()
        }
        Ended::Exited(_) => return Vec::new(),
    };
    let holders = cargo_lock_holders();
    let mut lines = vec![why];
    if holders.is_empty() {
        lines.push("no cargo or rustc process holds a cargo lock file".into());
    } else {
        lines.extend(holders);
    }
    lines
}
