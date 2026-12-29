//! One subprocess read under a wall-clock budget (moved out of daemon.rs,
//! : the file-budget ratchet made daemon.rs shrink-only).

use crate::pid::Pid;

thread_local! {
    static PUSH_DEADLINE: std::cell::RefCell<Option<(std::time::Instant, String)>> = const { std::cell::RefCell::new(None) };
    static PUSH_SLOWEST: std::cell::RefCell<Option<(String, std::time::Duration)>> = const { std::cell::RefCell::new(None) };
}

/// What a step says when the push deadline left it no time to start.
pub(crate) const NEVER_STARTED: &str = "never started: the push deadline was already gone";

/// One timed step under a push deadline. Dropping it keeps the longest one, so
/// a run that ran out of time can name what used it.
pub(crate) struct PushStep {
    label: String,
    started: std::time::Instant,
}

/// Start timing `program args`, or `None` when no push deadline is running.
pub(crate) fn push_step<'a>(
    program: &std::ffi::OsStr,
    args: impl IntoIterator<Item = &'a std::ffi::OsStr>,
) -> Option<PushStep> {
    if !push_deadline_active() {
        return None;
    }
    let name = std::path::Path::new(program).file_name().unwrap_or(program);
    let mut label = name.to_string_lossy().into_owned();
    for arg in args {
        label.push(' ');
        label.push_str(&arg.to_string_lossy());
    }
    Some(PushStep {
        label: label.chars().take(100).collect(),
        started: std::time::Instant::now(),
    })
}

impl Drop for PushStep {
    fn drop(&mut self) {
        let took = self.started.elapsed();
        PUSH_SLOWEST.with(|slowest| {
            let mut slowest = slowest.borrow_mut();
            if slowest.as_ref().is_none_or(|(_, longest)| took > *longest) {
                *slowest = Some((std::mem::take(&mut self.label), took));
            }
        });
    }
}

/// The longest step since the deadline started, and how long it took.
pub(crate) fn push_deadline_slowest() -> Option<(String, std::time::Duration)> {
    PUSH_SLOWEST.with(|slowest| slowest.borrow().clone())
}

/// The active deadline has no time left to start another step.
pub(crate) fn push_deadline_spent() -> bool {
    push_deadline_active()
        && push_deadline_remaining(std::time::Duration::MAX) <= std::time::Duration::from_millis(1)
}

pub(crate) fn push_deadline_start(duration: std::time::Duration) {
    PUSH_SLOWEST.with(|slowest| *slowest.borrow_mut() = None);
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
/// Named distinctly from the pre-existing [`push_deadline_remaining`], whose
/// `Duration -> Duration` shape (a per-call ceiling, never `None`) answers a
/// different question.
pub(crate) fn push_deadline_step_remaining(step: &str) -> Option<std::time::Duration> {
    push_deadline_active().then(|| push_deadline_limit(std::time::Duration::MAX, step))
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

/// One subprocess read under a wall-clock budget: `std` has no
/// `Command::output` timeout, and a git stalled on a wedged filesystem must
/// not park the daemon's rm handler forever. Past the deadline the child's
/// process group is killed and the killed status returned, so a "kept"
/// receipt can never be contradicted by a removal finishing in the
/// background. The group kill matters: a child that forked a grandchild
/// would otherwise stay alive holding the piped stdout and park the read
/// past its bound. A pipe still held after the child exits, or a stream past
/// `fno_proto::capture::KEEP_BYTES`, cuts the output: the read returns an
/// `Err` that carries the exit status (`fno_proto::capture::status_of`), so a
/// caller never parses partial stdout under a success status. Spawn and wait
/// failures carry as `Err`, for callers that must tell "the binary is gone"
/// apart from "it ran and was killed".
pub(crate) fn output_with_timeout_result(
    mut cmd: std::process::Command,
    secs: u64,
) -> std::io::Result<std::process::Output> {
    run_bounded(&mut cmd, secs, std::time::Duration::MAX)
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
    /// Same bound, but the pipes get only `after_exit` once the child exits:
    /// for a child that starts something meant to outlive it.
    fn output_bounded_after(
        &mut self,
        secs: u64,
        after_exit: std::time::Duration,
    ) -> std::io::Result<std::process::Output>;
}

impl OutputBounded for std::process::Command {
    fn output_bounded(&mut self, secs: u64) -> std::io::Result<std::process::Output> {
        run_bounded(self, secs, std::time::Duration::MAX)
    }

    fn output_bounded_from(
        &mut self,
        input: std::fs::File,
        secs: u64,
    ) -> std::io::Result<std::process::Output> {
        run_unadmitted(self, input.into(), None, secs, std::time::Duration::MAX)
    }

    fn output_bounded_unadmitted(&mut self, secs: u64) -> std::io::Result<std::process::Output> {
        run_unadmitted(
            self,
            std::process::Stdio::null(),
            None,
            secs,
            std::time::Duration::MAX,
        )
    }

    fn output_bounded_after(
        &mut self,
        secs: u64,
        after_exit: std::time::Duration,
    ) -> std::io::Result<std::process::Output> {
        run_bounded(self, secs, after_exit)
    }
}

fn run_bounded(
    cmd: &mut std::process::Command,
    secs: u64,
    after_exit: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    // The fleet budget admits before the spawn: a gh Command refused here
    // leaves no child, and the caller reads the ledger line as exit 75.
    if let Some(line) = crate::gh_budget::admit_command(cmd) {
        return Ok(crate::gh_budget::refused_output(line));
    }
    run_unadmitted(cmd, std::process::Stdio::null(), None, secs, after_exit)
}

/// The bounded read with no admission consult: for the one probe that runs
/// under the quota lock, where admission would refuse the read that
/// diagnoses a held budget.
fn run_unadmitted(
    cmd: &mut std::process::Command,
    stdin: std::process::Stdio,
    input: Option<Vec<u8>>,
    secs: u64,
    after_exit: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    use std::os::unix::process::CommandExt;
    // The step a push deadline names: the subcommand, or the program when the
    // first argument is a flag (`curl -K -`, `git -C <dir>`).
    let step = cmd
        .get_args()
        .next()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|first| !first.starts_with('-'))
        .unwrap_or_else(|| {
            std::path::Path::new(cmd.get_program())
                .file_name()
                .unwrap_or(cmd.get_program())
                .to_string_lossy()
                .into_owned()
        });
    let limit = push_deadline_limit(std::time::Duration::from_secs(secs), &step);
    if limit.is_zero() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            NEVER_STARTED,
        ));
    }
    let _step = push_step(cmd.get_program(), cmd.get_args());
    let limits = fno_proto::capture::Limits {
        after_exit,
        ..fno_proto::capture::Limits::until(std::time::Instant::now() + limit)
    };
    let child = cmd
        .process_group(0)
        .stdin(stdin)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    crate::runtime::arm_pass::note_launch();
    // The child leads its own group (process_group(0)), so the deadline kill
    // reaches the grandchildren a forking child left behind.
    fno_proto::capture::capture(child, input, limits, Pid::kill_child_group)?.into_result()
}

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

/// The Option form: every failure - a missing binary, a wait error, a
/// panicked reader - reads the same `None`, which the existing callers
/// already treat as "no receipt".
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
    // Same admission as output_with_timeout_result: one transport, one
    // consult, whichever stdin shape the caller needs.
    if let Some(line) = crate::gh_budget::admit_command(&cmd) {
        return Ok(crate::gh_budget::refused_output(line));
    }
    run_unadmitted(
        &mut cmd,
        std::process::Stdio::piped(),
        Some(input.as_bytes().to_vec()),
        secs,
        std::time::Duration::MAX,
    )
}
