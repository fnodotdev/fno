//! The one way fno collects a child's output under a time and a size limit.
//!
//! The direct child's exit does not end the read: a descendant it left behind
//! can hold the stdout or stderr pipe open for as long as it lives. So the
//! clock keeps running after the exit, and a pipe still held when it runs out
//! cuts the output. Nothing is signalled once the child is reaped: its group id
//! can be reused, and a holder that called setsid is outside the group anyway.
//! A cut reader thread is left to finish on its own when the holder closes the
//! pipe. It stops keeping bytes, so it costs a thread and no memory. Closing
//! our read ends instead would kill a daemon the child started with SIGPIPE on
//! its next write.

use std::io::{self, Read, Write};
use std::process::{Child, ExitStatus, Output};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The most one pipe may keep. Past it the reader drains without keeping.
pub const KEEP_BYTES: usize = 64 * 1024 * 1024;

/// How long the readers get after the deadline to collect bytes already in a
/// pipe. It ends even when a process outside the child's group holds the pipe.
pub const DRAIN: Duration = Duration::from_millis(500);

/// The wait between exit polls: 1 ms doubling to 50 ms, so a short child pays
/// a millisecond, not a fixed 50.
const MAX_PAUSE: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// Why the captured output is incomplete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    /// The child was still running at the deadline, and `on_deadline` ran.
    TimedOut,
    /// The child exited, but a pipe was still held when the limit ran out.
    HeldAfterExit,
    /// A stream passed `keep_bytes`; only its first `keep_bytes` are kept.
    Overflow { stream: Stream },
}

impl std::fmt::Display for Cut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Cut::TimedOut => f.write_str("the deadline passed"),
            Cut::HeldAfterExit => f.write_str("a descendant still held the pipe"),
            Cut::Overflow {
                stream: Stream::Stdout,
            } => f.write_str("stdout passed the keep limit"),
            Cut::Overflow {
                stream: Stream::Stderr,
            } => f.write_str("stderr passed the keep limit"),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// When the whole read must end, counted from before the spawn.
    pub deadline: Instant,
    /// How long the readers may wait for EOF once the child exits. Never more
    /// than the time left to the deadline plus [`DRAIN`].
    pub after_exit: Duration,
    pub keep_bytes: usize,
}

impl Limits {
    /// Readers wait for EOF until the deadline, and each pipe keeps
    /// [`KEEP_BYTES`]. A child whose own helper holds the pipe for a moment
    /// still reads as a success when the helper lets go in time.
    pub fn until(deadline: Instant) -> Self {
        Limits {
            deadline,
            after_exit: Duration::MAX,
            keep_bytes: KEEP_BYTES,
        }
    }
}

pub struct Captured {
    pub output: Output,
    pub cut: Option<Cut>,
}

impl Captured {
    /// The shape the bounded helpers return: a deadline kill reads as the
    /// killed status, and any other cut as an error that keeps what was read.
    pub fn into_result(self) -> io::Result<Output> {
        match self.cut {
            None | Some(Cut::TimedOut) => Ok(self.output),
            Some(cut) => Err(io::Error::other(CutError {
                cut,
                output: self.output,
            })),
        }
    }
}

/// A cut that came after the child exited. It carries the exit status, so a
/// caller that wrote something can tell the write was done.
#[derive(Debug)]
pub struct CutError {
    pub cut: Cut,
    pub output: Output,
}

impl std::fmt::Display for CutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let status = self.output.status;
        match status.code() {
            Some(code) => write!(f, "output cut: {} after exit {code}", self.cut),
            None => write!(f, "output cut: {} after exit {status}", self.cut),
        }
    }
}

impl std::error::Error for CutError {}

/// The cut a bounded helper's error carries, if it is one.
pub fn cut_of(err: &io::Error) -> Option<&CutError> {
    err.get_ref()?.downcast_ref::<CutError>()
}

/// The output of a run whose write is done once the child exits, or whose
/// child starts something meant to outlive it: a cut after the exit keeps
/// what was read and the status the child exited with, so a write that
/// exited 0 reads as done and is never run again.
pub fn settled(result: io::Result<Output>) -> io::Result<Output> {
    result.or_else(|err| err.downcast::<CutError>().map(|cut| cut.output))
}

/// [`settled`] for a caller that reads only the exit status.
pub fn status_of(result: io::Result<Output>) -> io::Result<ExitStatus> {
    settled(result).map(|output| output.status)
}

/// Collect `child`'s piped stdout and stderr, feeding `input` on its piped
/// stdin, until `limits` say stop. While the child runs, the deadline calls
/// `on_deadline` (the caller's group kill) and then kills the child itself.
/// The stdin writer runs on its own thread and is never waited for, so a child
/// that never reads its input cannot hold the call past the deadline.
pub fn capture(
    child: Child,
    input: Option<Vec<u8>>,
    limits: Limits,
    on_deadline: impl FnOnce(&Child),
) -> io::Result<Captured> {
    capture_with(
        child,
        input,
        limits,
        on_deadline,
        |child| child.try_wait().map(|status| status.is_some()),
        |_| {},
    )
}

/// [`capture`] with the exit poll and a hook before the reap supplied by the
/// caller. `exited` answers whether the child has exited; one that peeks
/// without reaping (`waitid` with `WNOWAIT`) keeps the leader a zombie, so its
/// pid and group id stay reserved. `before_reap` then runs once, on every
/// path, before the reap: the one window where signalling the group cannot
/// reach a process that reused the id. With [`capture`]'s `try_wait` poll the
/// leader is already reaped by then.
pub fn capture_with(
    mut child: Child,
    input: Option<Vec<u8>>,
    limits: Limits,
    on_deadline: impl FnOnce(&Child),
    mut exited: impl FnMut(&mut Child) -> io::Result<bool>,
    before_reap: impl FnOnce(&Child),
) -> io::Result<Captured> {
    match (child.stdin.take(), input) {
        (Some(mut pipe), Some(bytes)) => {
            std::thread::spawn(move || pipe.write_all(&bytes).ok());
        }
        (pipe, _) => drop(pipe),
    }
    let (done, finished) = mpsc::channel();
    let out = keep_capped(child.stdout.take(), limits.keep_bytes, done.clone());
    let err = keep_capped(child.stderr.take(), limits.keep_bytes, done);

    let mut pause = Duration::from_millis(1);
    let timed_out = loop {
        match exited(&mut child) {
            Ok(true) => break false,
            Ok(false) => {
                let left = limits.deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    on_deadline(&child);
                    child.kill().ok();
                    break true;
                }
                std::thread::sleep(pause.min(left));
                pause = (pause * 2).min(MAX_PAUSE);
            }
            Err(e) => {
                on_deadline(&child);
                child.kill().ok();
                before_reap(&child);
                child.wait().ok();
                return Err(e);
            }
        }
    };
    before_reap(&child);
    let status = child.wait()?;

    // A child that exited 0 between the last poll and the kill finished: its
    // output reads as held, overflow or complete, never as a deadline kill.
    let timed_out = timed_out && !status.success();
    let exited = Instant::now();
    let cap = limits.deadline.max(exited) + DRAIN;
    let give_up = if timed_out {
        cap
    } else {
        exited
            .checked_add(limits.after_exit)
            .map_or(cap, |end| end.min(cap))
    };
    let mut open = 2;
    while open > 0 {
        let left = give_up.saturating_duration_since(Instant::now());
        match finished.recv_timeout(left) {
            Ok(()) => open -= 1,
            Err(_) => break,
        }
    }

    let (stdout, stdout_over) = take(&out);
    let (stderr, stderr_over) = take(&err);
    let cut = if timed_out {
        Some(Cut::TimedOut)
    } else if open > 0 {
        Some(Cut::HeldAfterExit)
    } else if stdout_over {
        Some(Cut::Overflow {
            stream: Stream::Stdout,
        })
    } else if stderr_over {
        Some(Cut::Overflow {
            stream: Stream::Stderr,
        })
    } else {
        None
    };
    Ok(Captured {
        output: Output {
            status,
            stdout,
            stderr,
        },
        cut,
    })
}

#[derive(Default)]
struct Sink {
    kept: Vec<u8>,
    over: bool,
    /// The caller took the bytes: keep reading so the writer never blocks,
    /// but keep nothing.
    taken: bool,
}

fn lock(sink: &Mutex<Sink>) -> MutexGuard<'_, Sink> {
    sink.lock().unwrap_or_else(PoisonError::into_inner)
}

fn take(sink: &Mutex<Sink>) -> (Vec<u8>, bool) {
    let mut sink = lock(sink);
    sink.taken = true;
    (std::mem::take(&mut sink.kept), sink.over)
}

/// Read `pipe` to EOF on its own thread, then send on `done`. An absent pipe
/// sends at once.
fn keep_capped<R: Read + Send + 'static>(
    pipe: Option<R>,
    keep: usize,
    done: mpsc::Sender<()>,
) -> Arc<Mutex<Sink>> {
    let sink = Arc::new(Mutex::new(Sink::default()));
    let Some(mut pipe) = pipe else {
        done.send(()).ok();
        return sink;
    };
    let shared = Arc::clone(&sink);
    std::thread::spawn(move || {
        let mut chunk = vec![0u8; 65536];
        loop {
            let n = match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let mut sink = lock(&shared);
            if sink.taken {
                continue;
            }
            let room = keep.saturating_sub(sink.kept.len());
            if let Some(fresh) = chunk.get(..n.min(room)) {
                sink.kept.extend_from_slice(fresh);
            }
            if n > room {
                sink.over = true;
            }
        }
        done.send(()).ok();
    });
    sink
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    fn spawn_sh(script: &str) -> Child {
        Command::new("sh")
            .args(["-c", script])
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sh spawns")
    }

    fn kill_group(pgid: u32) {
        Command::new("kill")
            .args(["-9", "--", &format!("-{pgid}")])
            .status()
            .ok();
    }

    // Model: 1 child, 1 grandchild, 2 bytes.
    #[test]
    fn capture_returns_after_exit_while_a_grandchild_holds_the_pipe() {
        let child = spawn_sh("(sleep 30) & printf hi; echo $! >&2");
        let pgid = child.id();
        let started = Instant::now();
        let limits = Limits {
            after_exit: Duration::from_millis(200),
            ..Limits::until(started + Duration::from_secs(10))
        };
        let got = capture(child, None, limits, |_| panic!("the child exited")).expect("capture");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(got.output.stdout, b"hi");
        assert_eq!(got.cut, Some(Cut::HeldAfterExit));
        assert!(got.output.status.success());
        let sleeper = String::from_utf8_lossy(&got.output.stderr)
            .trim()
            .to_string();
        let alive = Command::new("kill")
            .args(["-0", &sleeper])
            .status()
            .expect("kill -0");
        kill_group(pgid);
        assert!(
            alive.success(),
            "nothing may signal the holder after the reap"
        );
    }

    // Model: 4 KiB stream, 1 KiB cap.
    #[test]
    fn capture_names_an_overflow() {
        let child = spawn_sh("head -c 4096 /dev/zero");
        let limits = Limits {
            keep_bytes: 1024,
            ..Limits::until(Instant::now() + Duration::from_secs(10))
        };
        let got = capture(child, None, limits, |_| {}).expect("capture");
        assert_eq!(got.output.stdout.len(), 1024);
        assert_eq!(
            got.cut,
            Some(Cut::Overflow {
                stream: Stream::Stdout
            })
        );
    }

    // Model: 1 child, 1 grandchild.
    #[test]
    fn capture_kills_at_the_deadline_while_the_child_runs() {
        let child = spawn_sh("(sleep 30) & sleep 30");
        let started = Instant::now();
        let fired = std::cell::Cell::new(0);
        let limits = Limits::until(started + Duration::from_millis(300));
        let got = capture(child, None, limits, |child| {
            fired.set(fired.get() + 1);
            kill_group(child.id());
        })
        .expect("capture");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(fired.get(), 1);
        assert_eq!(got.cut, Some(Cut::TimedOut));
        assert!(!got.output.status.success());
    }
}
