//! One subprocess read under a wall-clock budget (moved out of daemon.rs,
//! : the file-budget ratchet made daemon.rs shrink-only).

use crate::pid::Pid;

thread_local! {
    static PUSH_DEADLINE: std::cell::RefCell<Option<(std::time::Instant, String)>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn push_deadline_start(duration: std::time::Duration) {
    PUSH_DEADLINE.with(|state| {
        *state.borrow_mut() = Some((
            std::time::Instant::now() + duration,
            "initialization".into(),
        ))
    });
}

pub(crate) fn push_deadline_limit(limit: std::time::Duration, step: &str) -> std::time::Duration {
    PUSH_DEADLINE.with(|state| {
        let mut state = state.borrow_mut();
        match state.as_mut() {
            Some((deadline, current)) => {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if !remaining.is_zero() {
                    *current = step.to_string();
                }
                limit.min(remaining)
            }
            None => limit,
        }
    })
}

/// The wall-clock time left until the active deadline, with no per-step
/// ceiling applied, or `None` when no deadline is running (a caller outside
/// `pr push`'s own CLI entry, e.g. `sandbox/ops.rs`'s direct `guarded_push`,
/// never starts one). [`push_deadline_limit`] only ever shrinks a step's own
/// bound toward this figure; a caller that means to let its own bound GROW
/// with the whole command's `--timeout` reads the raw figure here instead.
pub(crate) fn push_deadline_remaining(step: &str) -> Option<std::time::Duration> {
    PUSH_DEADLINE.with(|state| {
        let mut state = state.borrow_mut();
        state.as_mut().map(|(deadline, current)| {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if !remaining.is_zero() {
                *current = step.to_string();
            }
            remaining
        })
    })
}

pub(crate) fn push_deadline_finish() -> (bool, String) {
    PUSH_DEADLINE.with(|state| match state.borrow_mut().take() {
        Some((deadline, step)) => (std::time::Instant::now() >= deadline, step),
        None => (false, "unknown".into()),
    })
}

pub(crate) fn push_deadline_expired() -> bool {
    PUSH_DEADLINE.with(|state| {
        state
            .borrow()
            .as_ref()
            .is_some_and(|(deadline, _)| std::time::Instant::now() >= *deadline)
    })
}

pub(crate) fn push_deadline_active() -> bool {
    PUSH_DEADLINE.with(|state| state.borrow().is_some())
}

pub(crate) fn push_deadline_remaining(limit: std::time::Duration) -> std::time::Duration {
    PUSH_DEADLINE.with(|state| {
        state.borrow().as_ref().map_or(limit, |(deadline, _)| {
            limit.min(deadline.saturating_duration_since(std::time::Instant::now()))
        })
    })
}

/// The budget for a read that crosses the network: fetch, push, ls-remote, gh.
pub(crate) const NET_SECS: u64 = 120;
/// The budget for a probe of local state.
pub(crate) const LOCAL_SECS: u64 = 30;

/// The most a child's pipe may contribute to memory. Past it the reader
/// drains to EOF without keeping, so a runaway child can never grow this
/// process; the overflow is named on stderr once and the truncated output
/// fails the caller's parse loudly.
pub(crate) const PIPE_KEEP_BYTES: usize = 64 * 1024 * 1024;

fn keep_capped<R: std::io::Read>(pipe: Option<R>, name: &str) -> Vec<u8> {
    let mut kept: Vec<u8> = Vec::new();
    let Some(mut pipe) = pipe else {
        return kept;
    };
    let mut chunk = [0u8; 65536];
    let mut named = false;
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => return kept,
            Ok(n) => {
                if kept.len() < PIPE_KEEP_BYTES {
                    let room = PIPE_KEEP_BYTES - kept.len();
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                } else if !named {
                    named = true;
                    eprintln!(
                        "bounded_cmd: {name} passed the {} byte keep cap; output truncated",
                        PIPE_KEEP_BYTES
                    );
                }
            }
        }
    }
}

/// One subprocess read under a wall-clock budget: `std` has no
/// `Command::output` timeout, and a git stalled on a wedged filesystem must
/// not park the daemon's rm handler forever. Past the deadline the child's
/// process group is killed and the killed status returned, so a "kept"
/// receipt can never be contradicted by a removal finishing in the
/// background. The group kill matters: a child that forked a grandchild
/// would otherwise stay alive holding the piped stdout and park the read
/// past its bound. Spawn and wait failures carry as `Err`, for callers that
/// must tell "the binary is gone" apart from "it ran and was killed".
pub(crate) fn output_with_timeout_result(
    mut cmd: std::process::Command,
    secs: u64,
) -> std::io::Result<std::process::Output> {
    run_bounded(&mut cmd, secs)
}

/// The method form for a builder chain: `Command::new(..).args(..)` yields a
/// `&mut Command`, which the by-value function above cannot take.
/// `.output_bounded(secs)` replaces `.output()` at the call site and nothing
/// else changes.
pub(crate) trait OutputBounded {
    fn output_bounded(&mut self, secs: u64) -> std::io::Result<std::process::Output>;
    /// Same bound for a child that reads `input` on its stdin.
    fn output_bounded_from(
        &mut self,
        input: std::fs::File,
        secs: u64,
    ) -> std::io::Result<std::process::Output>;
    /// Same bound with no gh-budget consult. Only the quota-lock probe needs it.
    fn output_bounded_unadmitted(&mut self, secs: u64) -> std::io::Result<std::process::Output>;
}

impl OutputBounded for std::process::Command {
    fn output_bounded(&mut self, secs: u64) -> std::io::Result<std::process::Output> {
        run_bounded(self, secs)
    }

    fn output_bounded_from(
        &mut self,
        input: std::fs::File,
        secs: u64,
    ) -> std::io::Result<std::process::Output> {
        run_unadmitted(self, input.into(), secs)
    }

    fn output_bounded_unadmitted(&mut self, secs: u64) -> std::io::Result<std::process::Output> {
        run_unadmitted(self, std::process::Stdio::null(), secs)
    }
}

fn run_bounded(
    cmd: &mut std::process::Command,
    secs: u64,
) -> std::io::Result<std::process::Output> {
    // The fleet budget admits before the spawn: a gh Command refused here
    // leaves no child, and the caller reads the ledger line as exit 75.
    if let Some(line) = crate::gh_budget::admit_command(cmd) {
        return Ok(crate::gh_budget::refused_output(line));
    }
    run_unadmitted(cmd, std::process::Stdio::null(), secs)
}

/// The bounded read with no admission consult: for the one probe that runs
/// under the quota lock, where admission would refuse the read that
/// diagnoses a held budget.
fn run_unadmitted(
    cmd: &mut std::process::Command,
    stdin: std::process::Stdio,
    secs: u64,
) -> std::io::Result<std::process::Output> {
    use std::os::unix::process::CommandExt;
    let step = cmd
        .get_args()
        .next()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| cmd.get_program().to_string_lossy().into_owned());
    let limit = push_deadline_limit(std::time::Duration::from_secs(secs), &step);
    if limit.is_zero() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "push deadline expired",
        ));
    }
    let mut child = cmd
        .process_group(0)
        .stdin(stdin)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    crate::runtime::arm_pass::note_launch();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let out = keep_capped(stdout, "stdout");
        let err = keep_capped(stderr, "stderr");
        (out, err)
    });
    let deadline = std::time::Instant::now() + push_deadline_limit(limit, &step);
    let mut pause = std::time::Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(pause);
                pause = next_pause(pause);
            }
            Ok(None) => {
                // The child is its own group leader (process_group(0)), so
                // this reaches the grandchildren a forking child left behind.
                Pid::kill_child_group(&child);
                break child.wait()?;
            }
            Err(e) => return Err(e),
        }
    };
    let (stdout, stderr) = reader
        .join()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "output reader panicked"))?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// The Option form: every failure - a missing binary, a wait error, a
/// panicked reader - reads the same `None`, which the existing callers
/// already treat as "no receipt".
/// The load-scaled wall budget for one subprocess read: `floor_s` on an
/// idle machine, doubling per 2 jobs per core of load, capped at `cap_s`.
/// A fork-starved machine needs minutes of wall clock for the same
/// subprocess chain; a fixed floor there SIGKILLs every read.
pub(crate) fn load_scaled_budget_s(floor_s: u64, cap_s: u64) -> u64 {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(1.0);
    load_scaled_budget_for_s(
        crate::machine_sample::load_average().map(|(one, _, _)| one / cores),
        floor_s,
        cap_s,
    )
}

/// The pure shape, load handed in so a test drives it.
pub(crate) fn load_scaled_budget_for_s(
    load_per_core: Option<f64>,
    floor_s: u64,
    cap_s: u64,
) -> u64 {
    match load_per_core {
        Some(load) => ((floor_s as f64 * (load / 2.0).max(1.0)) as u64).clamp(floor_s, cap_s),
        None => floor_s,
    }
}

/// The wait between exit polls: 1 ms doubling to 50 ms. A fixed 50 ms
/// added up to 50 ms to every short child, and a hook front starts several.
fn next_pause(pause: std::time::Duration) -> std::time::Duration {
    (pause * 2).min(std::time::Duration::from_millis(50))
}

pub(crate) fn output_with_timeout(
    cmd: std::process::Command,
    secs: u64,
) -> Option<std::process::Output> {
    output_with_timeout_result(cmd, secs).ok()
}

#[cfg(test)]
#[path = "bounded_cmd_tests.rs"]
mod tests;

/// One subprocess read under a wall-clock budget, feeding `input` on the
/// child's stdin. The null-stdin default above stays for every existing
/// caller; the LLM one-shot seam feeds the prompt this way.
pub(crate) fn output_with_timeout_stdin(
    mut cmd: std::process::Command,
    secs: u64,
    input: &str,
) -> std::io::Result<std::process::Output> {
    use std::io::Write as _;
    use std::os::unix::process::CommandExt;
    // Same admission as output_with_timeout_result: one transport, one
    // consult, whichever stdin shape the caller needs.
    if let Some(line) = crate::gh_budget::admit_command(&cmd) {
        return Ok(crate::gh_budget::refused_output(line));
    }
    let mut child = cmd
        .process_group(0)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    crate::runtime::arm_pass::note_launch();
    if let Some(mut pin) = child.stdin.take() {
        let _ = pin.write_all(input.as_bytes());
        let _ = pin.flush();
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let out = keep_capped(stdout, "stdout");
        let err = keep_capped(stderr, "stderr");
        (out, err)
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    let mut pause = std::time::Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(pause);
                pause = next_pause(pause);
            }
            Ok(None) => {
                Pid::kill_child_group(&child);
                break child.wait()?;
            }
            Err(e) => return Err(e),
        }
    };
    let (stdout, stderr) = reader
        .join()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "output reader panicked"))?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}
