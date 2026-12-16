//! The headless exit notice: a `--as headless` worker that ends without a
//! return mails its spawner why. The parent lane is the one process that
//! sees the child end, so it is the one that speaks; without it a worker
//! that dies in cold start leaves no RESULT, no mail and no row, and the
//! lead finds out only by peeking at the transcript.

use std::process::ExitStatus;

/// The most stderr lines the notice carries, and their byte bound.
const STDERR_TAIL_LINES: usize = 8;
const STDERR_TAIL_BYTES: usize = 800;

/// How the parent lane saw the child end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadlessExit {
    Code(i32),
    Signal(i32),
    /// The lane's own `--timeout` bound killed the child.
    TimedOut,
    /// No live lane saw the child end: it died first, or its wait failed.
    Unobserved,
}

impl HeadlessExit {
    pub fn from_status(status: ExitStatus) -> Self {
        use std::os::unix::process::ExitStatusExt;
        match (status.code(), status.signal()) {
            (Some(code), _) => Self::Code(code),
            (None, Some(signal)) => Self::Signal(signal),
            (None, None) => Self::Code(1),
        }
    }

    fn describe(self) -> String {
        match self {
            Self::Code(code) => format!("exit {code}"),
            Self::Signal(9) => "killed by signal 9 (SIGKILL)".to_string(),
            Self::Signal(15) => "killed by signal 15 (SIGTERM)".to_string(),
            Self::Signal(signal) => format!("killed by signal {signal}"),
            Self::TimedOut => "killed at the spawn --timeout bound".to_string(),
            Self::Unobserved => "no live spawner saw the exit".to_string(),
        }
    }
}

/// True when the reply carries a return-contract answer: a `RESULT:` line,
/// a fenced or `<result>`-wrapped JSON object with a `result` key, or a
/// `<promise>` tag.
pub fn has_return(stdout: &str) -> bool {
    stdout
        .lines()
        .any(|line| line.trim_start().starts_with("RESULT:"))
        || stdout.contains("<promise>")
        || ((stdout.contains("```") || stdout.contains("<result>"))
            && stdout.contains("\"result\""))
}

/// The notice text, or `None` when nothing is owed. A clean exit owes a
/// notice only when the worker was bound to a node (it owed a RESULT); an
/// abnormal end always owes one, because nothing else records the reason.
pub fn notice(
    name: &str,
    node: Option<&str>,
    exit: HeadlessExit,
    stdout: &str,
    stderr: &str,
) -> Option<String> {
    if has_return(stdout) {
        return None;
    }
    if exit == HeadlessExit::Code(0) && node.is_none() {
        return None;
    }
    let bound = node.map(|n| format!(" on {n}")).unwrap_or_default();
    // Unwatched, a RESULT can have been written to a pipe nobody read.
    let ended = if exit == HeadlessExit::Unobserved {
        "ended unwatched"
    } else {
        "ended with no RESULT"
    };
    let mut text = format!(
        "headless worker {name}{bound} {ended}: {}.",
        exit.describe()
    );
    if exit == HeadlessExit::TimedOut {
        text.push_str(" Its output was abandoned at the kill.");
    } else if exit == HeadlessExit::Unobserved {
        text.push_str(" Any RESULT it printed was lost with the spawner.");
    } else {
        match stderr_tail(stderr) {
            Some(tail) => {
                text.push_str(" stderr tail:\n");
                text.push_str(&tail);
            }
            None => text.push_str(" stderr was empty."),
        }
    }
    if let Some(node) = node {
        text.push_str(&format!(
            "\nThe node claim may be stale: fno agent claim status node:{node}"
        ));
    }
    Some(text)
}

fn stderr_tail(stderr: &str) -> Option<String> {
    let lines: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return None;
    }
    let skip = lines.len().saturating_sub(STDERR_TAIL_LINES);
    let tail = lines.into_iter().skip(skip).collect::<Vec<_>>().join("\n");
    if tail.len() <= STDERR_TAIL_BYTES {
        return Some(tail);
    }
    let floor = tail.len() - STDERR_TAIL_BYTES;
    let kept: String = tail
        .char_indices()
        .skip_while(|(at, _)| *at < floor)
        .map(|(_, c)| c)
        .collect();
    Some(format!("...{kept}"))
}

/// The node a `spawn-handover:<name>` claim holds for this worker, live or
/// stale: the window claim expires while a slow cold start still runs.
pub(crate) fn bound_node(name: &str) -> Option<String> {
    let holder = format!("{}{name}", crate::spawn_guard::HANDOVER_HOLDER_PREFIX);
    crate::claims::list(Some("node:"), None, true)
        .unwrap_or_default()
        .into_iter()
        .find(|claim| claim.holder == holder)
        .and_then(|claim| claim.key.strip_prefix("node:").map(str::to_string))
}

/// Mail `spawner` when the run owes a notice. Best-effort: a failed send is
/// printed, never turned into the spawn's exit code.
pub fn notify(spawner: &str, name: &str, exit: HeadlessExit, stdout: &str, stderr: &str) {
    let node = bound_node(name);
    let Some(text) = notice(name, node.as_deref(), exit, stdout, stderr) else {
        return;
    };
    if let Err(error) = crate::runtime::lead_mail::send_to_name(name, spawner, &text) {
        eprintln!("fno: could not mail {spawner} the headless exit notice: {error}");
    }
}

#[cfg(test)]
#[path = "headless_exit_notice_tests.rs"]
mod tests;
