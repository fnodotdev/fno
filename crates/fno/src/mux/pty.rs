//! PTY spawn + reader thread for the mux server.
//!
//! Seeded from `crates/fno-agent/src/pty.rs`, adapted for the mux: there is
//! no output ring here - the VT grid (`vt.rs`) is the retention - so the
//! reader thread forwards raw chunks straight into a bounded tokio channel
//! the server core loop consumes. PTY master reads are blocking, so they live
//! on a dedicated thread and tokio stays at the edges. When
//! the channel is full the reader blocks, which backpressures the child via
//! the kernel PTY buffer - bounded memory, never an unbounded server-side
//! queue (AC2-EDGE).

use crate::pid::Pid;
#[allow(unused_imports)]
use crate::process_admission::{OutputBounded, LOCAL_SECS};
use crate::shell_init::{BASH_SHELL_INIT, ZSH_SHELL_INIT};
use fno_agent::spawn::subprocess_ask::kernel_nofile_cap;
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// One event on a pane's `out_tx` channel: real bytes to feed the VT, or a
/// resize that already took effect and must be applied to the VT at this
/// exact point in the ordered per-pane stream. A keeper-hosted pane's resize
/// is a round trip (server -> socket -> keeper -> socket -> server), so
/// applying it to the VT the instant the server ISSUES it would race
/// trailing output the child produced before the round trip lands: that
/// output is still ahead of the resize in this same channel, so feeding it
/// after an eager VT resize corrupts the grid. Routing the resize through
/// this channel instead - as `Resized`, sent only once the keeper's
/// `KEEPER_TAG_RESIZE_ACK` confirms it applied - keeps the two in the one
/// order that already governs everything else on the channel: arrival order.
pub enum PaneChunk {
    Output(Vec<u8>),
    Resized(u16, u16),
}

/// Serializes every PTY fork in this process.
///
/// `spawn_command` forks, then runs a `pre_exec` hook in the child before
/// `exec`. Only async-signal-safe calls are legal in that window, but
/// portable-pty's hook calls `close_random_fds`, which reads `/dev/fd` and so
/// allocates. Forking a MULTITHREADED process while another thread holds the
/// allocator lock is undefined behaviour, and it surfaces as the child acting on
/// an inconsistent fd list: `EBADF` from a pty that opened fine, panes that fail
/// to spawn for no reason. Both our processes are multithreaded - the server
/// runs tokio, the test binary runs a thread per test - so the forks must not
/// overlap. Held across the fork only (~1ms), never across the child's life, so
/// concurrent panes still run concurrently once spawned.
///
/// Poison is recovered rather than propagated: one panicking spawn must not turn
/// every later spawn into a second failure.
static FORK_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    // Instant of the last openpty timeout, scoped per thread rather than a
    // process-wide static. In production this is a no-op difference: the
    // mux server's single-threaded core loop is the only caller, so a
    // thread-local and a process-wide value hold identical state. In this
    // crate's test binary it matters a great deal - `cargo test` runs many
    // threads concurrently, and a process-wide cooldown let one test's
    // deliberately-injected wedge get read as a real wedge by an unrelated,
    // healthy `server::tests` spawn racing it on another thread (observed:
    // CI failures like "openpty skipped: it timed out 2ms ago" in tests that
    // never touch the wedge machinery). Thread-local closes that class of
    // failure by construction, not by narrowing a window.
    //
    // While fresher than one timeout window, further opens on the same
    // thread refuse immediately instead of paying the deadline again: a
    // wedged host wedges every pty, not just the first. Self-clearing, so a
    // host that recovers needs no reset.
    static LAST_OPENPTY_TIMEOUT: std::cell::Cell<Option<std::time::Instant>> =
        const { std::cell::Cell::new(None) };
}

/// Record that an openpty call just timed out, starting the cooldown window.
fn note_wedge() {
    LAST_OPENPTY_TIMEOUT.with(|c| c.set(Some(std::time::Instant::now())));
}

/// `Some(elapsed)` when the last timeout is still fresher than `timeout`,
/// `None` when there was no recent timeout or the cooldown has expired.
fn wedge_cooldown(timeout: std::time::Duration) -> Option<std::time::Duration> {
    let elapsed = LAST_OPENPTY_TIMEOUT.with(|c| c.get())?.elapsed();
    (elapsed < timeout).then_some(elapsed)
}

thread_local! {
    // Count of openpty calls that have timed out, ever (this thread only -
    // see LAST_OPENPTY_TIMEOUT above). The cooldown only throttles retry
    // *rate*; a host that stays wedged past the cooldown window would
    // otherwise leak one more thread every window, forever, which is the
    // failure mode this module exists to prevent.
    //
    // Deliberately monotonic and single-thread-written, unlike an earlier
    // version of this fix that tracked a *live* in-flight count incremented
    // by the caller and decremented by the offloaded probe thread on
    // completion: that required cross-thread bookkeeping, and this crate's
    // own test for it proved the hazard - the test's 64 probe threads,
    // still sleeping a 60s injected hang, decremented the shared counter
    // long after the test itself had returned and reset it for the next
    // test, underflowing an AtomicUsize and silently wedging every later
    // open_pty call in the same process. A count that only ever goes up,
    // written only from the timeout branch below (always this thread),
    // cannot underflow and needs no cross-thread handoff.
    static TOTAL_TIMEOUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Once a thread has seen this many of its own openpty calls time out,
/// further calls refuse immediately without spawning another probe: a host
/// this persistently wedged is not going to recover on the next attempt, so
/// there is nothing more to learn by leaking another thread. Comfortably
/// above anything a real incident's retry cadence would hit by accident.
const MAX_TIMEOUTS_BEFORE_GIVING_UP: usize = 200;

/// Owns a TEST child so it is killed and waited on every path. The inline
/// `let _ = child.kill(); let _ = child.wait();` pairs ran only on the happy
/// path: a panic or early return between spawn and cleanup left a live child,
/// and once the test binary wedged, its corpse had no reaper. `Drop` does the
/// kill+wait; `wait_now` reaps early when a test must observe the death.
#[cfg(test)]
pub(crate) struct ChildGuard(Option<std::process::Child>);

#[cfg(test)]
impl ChildGuard {
    pub(crate) fn spawn(cmd: &mut std::process::Command) -> Self {
        Self(Some(cmd.spawn().expect("test child spawns")))
    }

    pub(crate) fn id(&self) -> u32 {
        self.0.as_ref().expect("child present").id()
    }

    pub(crate) fn wait_now(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
struct TestHome(PathBuf);

#[cfg(test)]
impl TestHome {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "fno-pty-test-home-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create isolated PTY test HOME");
        Self(dir)
    }
}

#[cfg(test)]
impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
thread_local! {
    static TEST_HOME: TestHome = TestHome::new();
}

fn fork_guard() -> std::sync::MutexGuard<'static, ()> {
    FORK_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Detect a full descriptor table and return its typed diagnostic, or `None`
/// while spawn headroom remains. Duplicating an owned fd allocates a slot
/// without opening anything, so the probe reads the table's true state; two
/// probes refuse typed when only one slot remains, before a mid-spawn EMFILE
/// can surface as some other subsystem's failure.
pub(crate) fn fd_ceiling_refusal() -> Option<PtyError> {
    let dup_probe = || i32::from(unsafe { libc::dup(2) });
    let first = dup_probe();
    if first < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EMFILE) {
            let limit = nofile_limit();
            return Some(PtyError::SpawnFdLimit {
                open: usize::try_from(limit).unwrap_or(0),
                limit,
                detail: "dup probe hit EMFILE at the descriptor table's ceiling".into(),
            });
        }
        return None;
    }
    let second = dup_probe();
    unsafe { libc::close(first) };
    if second < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EMFILE) {
            let limit = nofile_limit();
            return Some(PtyError::SpawnFdLimit {
                open: usize::try_from(limit.saturating_sub(1)).unwrap_or(0),
                limit,
                detail: "dup probe hit EMFILE one slot short of the ceiling".into(),
            });
        }
        return None;
    }
    unsafe { libc::close(second) };
    None
}

/// The soft `RLIMIT_NOFILE` for this process. A read failure answers 0, which
/// the caller's formatting tolerates (the diagnostic still names the remedy).
pub(crate) fn nofile_limit() -> libc::rlim_t {
    let mut rl = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: plain rlimit read, no pointers beyond the caller-owned struct.
    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) };
    rl.rlim_cur
}

#[derive(Debug, thiserror::Error)]
pub enum PtyError {
    /// A keeper was launched with the command and then could not be reached:
    /// the command may have run, so no caller may start it again.
    #[error("the command may have run, so it was not run again: {0}")]
    MayHaveRun(String),
    #[error("failed to open pty: {0}")]
    OpenPty(String),
    #[error(
        "failed to open pty: this mux server is at its open-file ceiling \
         ({open} of {limit} fds in use). Raise it with setrlimit(RLIMIT_NOFILE) at \
         server start, or restart the server to reclaim descriptors (this kills live panes). \
         `fno agent spawn --substrate bg` needs no pane. Underlying: {detail}"
    )]
    OpenPtyFdLimit {
        open: usize,
        limit: libc::rlim_t,
        detail: String,
    },
    #[error(
        "failed to spawn pty child: this mux server is at its open-file ceiling \
         ({open} of {limit} fds in use). Raise it with setrlimit(RLIMIT_NOFILE) at \
         server start, or restart the server to reclaim descriptors (this kills live panes). \
         `fno agent spawn --substrate bg` needs no pane. Underlying: {detail}"
    )]
    SpawnFdLimit {
        open: usize,
        limit: libc::rlim_t,
        detail: String,
    },
    #[error(
        "openpty did not return within {0:?}; the host pty layer may be wedged (check: ls /dev). \
             This pane was refused, the mux server is still serving"
    )]
    OpenPtyTimeout(std::time::Duration),
    #[error(
        "openpty skipped: it timed out {0:?} ago and the host pty layer is still suspect \
             (check: ls /dev). Retry once ls /dev returns"
    )]
    OpenPtyWedged(std::time::Duration),
    #[error(
        "openpty skipped: {0} of this thread's openpty calls have already timed out \
             (check: ls /dev). This pty layer is not recovering; no further probes will be spawned"
    )]
    OpenPtyGivenUp(usize),
    #[error("no spawnable shell: {0}")]
    Spawn(String),
    #[error("failed to obtain pty writer: {0}")]
    Writer(String),
    #[error("failed to obtain pty reader: {0}")]
    Reader(String),
    #[error("pty write failed: {0}")]
    Write(std::io::Error),
    #[error("pty resize failed: {0}")]
    Resize(String),
}

/// Resolve the shell candidates to try, in order: `$SHELL` (when set and
/// non-empty) then `/bin/sh` (AC1-ERR fallback). `OsStr` in/out so a non-UTF-8
/// shell path survives without lossy conversion (gemini). Pure so it is
/// unit-testable.
pub fn shell_candidates(env_shell: Option<&OsStr>) -> Vec<OsString> {
    let mut v = Vec::new();
    if let Some(s) = env_shell {
        let is_empty = match s.to_str() {
            Some(utf8) => utf8.trim().is_empty(),
            None => s.is_empty(),
        };
        if !is_empty {
            v.push(s.to_os_string());
        }
    }
    if !v.iter().any(|s| s == OsStr::new("/bin/sh")) {
        v.push(OsString::from("/bin/sh"));
    }
    v
}

/// A live PTY-managed shell. Local panes keep their master in the mux server;
/// worker panes use Keeper, where the server keeps only a socket. Client
/// attach/detach never kills either form (AC4-HP).
///
/// Two ownership forms. `Local` is today's inline master: the mux server
/// process holds the pty master, and a server death hangs the child up
/// (SIGHUP through the closing master) - correct for plain shells. `Keeper`
/// holds only a unix socket to a worker-lane keeper process (the fno image
/// at the nested `agent internal runtime worker --pane` argv) that
/// owns the master out-of-process; the child survives the server and a
/// fresh server re-adopts it. No trait: one enum, two variants, and there
/// will never be a third.
pub enum PtyShell {
    Local(LocalPty),
    Keeper(KeeperPty),
}

/// The kill and reap steps every child here needs, so one bounded
/// implementation covers the pty child and the plain keeper child alike.
trait KillableChild {
    /// Deliver SIGKILL; an already-dead child is fine, so errors are dropped.
    fn signal_kill(&mut self);
    /// One non-blocking reap poll. True once the child is reaped or was
    /// never reapable by us (already reaped elsewhere).
    fn poll_reap(&mut self) -> bool;
}

impl KillableChild for Box<dyn portable_pty::Child + Send + Sync> {
    fn signal_kill(&mut self) {
        let _ = self.as_mut().kill();
    }
    fn poll_reap(&mut self) -> bool {
        !matches!(self.as_mut().try_wait(), Ok(None))
    }
}

impl KillableChild for std::process::Child {
    fn signal_kill(&mut self) {
        let _ = std::process::Child::kill(self);
    }
    fn poll_reap(&mut self) -> bool {
        !matches!(std::process::Child::try_wait(self), Ok(None))
    }
}

/// Kill and reap a child without ever blocking in `wait`.
///
/// A blocking `wait` after SIGKILL is not safe here: on macOS a
/// session-leader pty child can die between the kill and the wait's
/// registration on the wait channel, and the wakeup for that exit is lost.
/// The call then sleeps forever while the child sits in the child list as a
/// zombie no one reaps - the teardown hang every pane test is exposed to.
/// `try_wait` re-scans the child list on every poll, so it reaps the moment
/// the exit lands; the deadline only bounds a child that survives SIGKILL,
/// leaving its zombie to the process-exit reaping rather than wedging the
/// core loop. The bound mirrors the keeper close's 2s wait.
fn kill_and_reap(child: &mut impl KillableChild) {
    child.signal_kill();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !child.poll_reap() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The inline form: the server holds the master. The pre-keeper body,
/// moved wholesale.
pub struct LocalPty {
    // Held for the fd + resize; boxed trait object as returned by portable-pty.
    master: Box<dyn MasterPty + Send>,
    // Input goes through a dedicated writer thread (spawn_writer): a PTY
    // master write blocks when the kernel input buffer is full, and doing
    // that on the tokio core loop could deadlock the whole server against a
    // child that is itself blocked on output (gemini high). Bounded queue:
    // when a pathological child stops reading input, keystrokes drop
    // (fail-closed, same policy as input-after-exit) - never unbounded memory.
    input_tx: std::sync::mpsc::SyncSender<Vec<u8>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    exit_note: Mutex<Option<String>>,
    // The raw code behind `exit_note`'s formatted string, cached at the same
    // moment (`is_child_alive`): `Some(0)` success, `Some(n)` failure, `None`
    // while still alive OR force-killed before it exited on its own (the
    // latter is reported unknown, never success, by `PtyShell::exit_code`).
    exit_code: Mutex<Option<i32>>,
    reader_done: Arc<AtomicBool>,
    // Shell-integration rc temp dir, held purely for cleanup (RAII): dropped
    // when the pane closes / the server exits. `None` for non-shell / off panes.
    _shell_rc: Option<ShellRc>,
}

/// The keeper-hosted form: the master lives in a worker-lane keeper
/// process; this side holds the single-client unix socket to it.
pub struct KeeperPty {
    // The socket path, for diagnostics, the keeper list, and the
    // pane-to-thread hand-off, which renames it into the thread dir.
    sock_path: PathBuf,
    // The CHILD's pid (answered by the keeper's Identify), never the
    // keeper's: a fleet count and any later kill must aim at the process
    // the user sees.
    child_pid: Option<u32>,
    // Set when the Exited frame arrives OR the socket dies without one
    // (a dead keeper takes its child's terminal down with it).
    exited: Arc<AtomicBool>,
    exit_code: Arc<Mutex<Option<i32>>>,
    reader_done: Arc<AtomicBool>,
    // Encoded frames queued for the writer thread: Input, Resize, Kill.
    // Same shape and rationale as LocalPty's input queue - the socket write
    // can block against a keeper whose child stopped reading, so it never
    // runs on the core loop.
    frame_tx: std::sync::mpsc::SyncSender<Vec<u8>>,
    // A private handle on the wire socket for Drop only (see the Drop impl).
    shutdown: std::os::unix::net::UnixStream,
}

impl LocalPty {
    /// Spawn the first spawnable candidate from `candidates` on a fresh
    /// `rows`x`cols` PTY, starting the shell in `cwd` when given and still a
    /// directory (a vanished dir degrades to the server's cwd rather than
    /// refusing the pane). Output chunks flow into the SHARED `out_tx` tagged
    /// with `pane_id`; when the child is gone (EOF/EIO on the master) the
    /// reader thread sends `pane_id` on `exit_tx` and ends. An explicit exit
    /// channel replaces Phase 1's channel-close signal: with one shared
    /// output channel for N panes, one reader exiting can no longer close it.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        candidates: &[OsString],
        rows: u16,
        cols: u16,
        cwd: Option<&std::path::Path>,
        session: &str,
        pane_id: u64,
        out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
        exit_tx: tokio::sync::mpsc::Sender<u64>,
    ) -> Result<LocalPty, PtyError> {
        let permit =
            crate::process_admission::admit_fleet().map_err(|e| PtyError::Spawn(e.to_string()))?;
        Self::spawn_with_permit(
            candidates, rows, cols, cwd, session, pane_id, out_tx, exit_tx, permit,
        )
    }

    /// Spawn after the server has performed the combined fleet/tab decision.
    /// The permit remains alive through the PTY child-creation syscall.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_permit(
        candidates: &[OsString],
        rows: u16,
        cols: u16,
        cwd: Option<&std::path::Path>,
        session: &str,
        pane_id: u64,
        out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
        exit_tx: tokio::sync::mpsc::Sender<u64>,
        permit: crate::process_admission::AdmissionPermit,
    ) -> Result<LocalPty, PtyError> {
        let pair = open_pty(rows, cols)?;
        let mut errors = Vec::new();
        let mut child = None;
        let mut shell_rc = None;
        let fork = fork_guard();
        for cand in candidates {
            let mut cmd = base_command(cand, cwd, session, pane_id);
            let rc = apply_shell_integration(&mut cmd, cand, session, pane_id);
            match pair.slave.spawn_command(cmd) {
                Ok(c) => {
                    child = Some(c);
                    shell_rc = rc;
                    break;
                }
                // rc drops here on failure -> its temp dir is removed.
                Err(e) if is_typed_emfile(e.as_ref()) => {
                    drop(fork);
                    return Err(classify_spawn_fd_ceiling(format!(
                        "{}: {e}",
                        cand.to_string_lossy()
                    )));
                }
                Err(e) => errors.push(format!("{}: {e}", cand.to_string_lossy())),
            }
        }
        drop(fork);
        let mut child = child.ok_or_else(|| PtyError::Spawn(errors.join("; ")))?;
        if let Some(pid) = child.process_id() {
            if let Err(error) = permit.record_child(pid) {
                kill_and_reap(&mut child);
                return Err(PtyError::Spawn(format!("admission marker failed: {error}")));
            }
        }
        wire(pair, child, pane_id, out_tx, exit_tx, shell_rc)
    }

    /// Spawn an explicit command after a server-owned admission decision.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_cmd_with_permit(
        argv: &[String],
        rows: u16,
        cols: u16,
        cwd: Option<&std::path::Path>,
        session: &str,
        pane_id: u64,
        out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
        exit_tx: tokio::sync::mpsc::Sender<u64>,
        permit: crate::process_admission::AdmissionPermit,
        env: &[(String, String)],
    ) -> Result<LocalPty, PtyError> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| PtyError::Spawn("empty argv".into()))?;
        let pair = open_pty(rows, cols)?;
        let mut cmd = base_command(OsStr::new(program), cwd, session, pane_id);
        // A bare shell argv (`pane run -- zsh`) is wrapped; a non-shell argv (an
        // agent TUI) passes through untouched. Wrap before the caller's args so
        // bash's `--rcfile` leads.
        let shell_rc = apply_shell_integration(&mut cmd, OsStr::new(program), session, pane_id);
        for a in args {
            cmd.arg(a);
        }
        // Serve-seat pairs (and any future carrier): child env, stated like
        // base_command's own set, never argv.
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = {
            let _fork = fork_guard();
            pair.slave.spawn_command(cmd).map_err(|e| {
                let detail = format!("{program}: {e}");
                if is_typed_emfile(e.as_ref()) {
                    classify_spawn_fd_ceiling(detail)
                } else {
                    PtyError::Spawn(detail)
                }
            })?
        };
        if !crate::process_admission::is_root_program(OsStr::new(program)) {
            if let Some(pid) = child.process_id() {
                if let Err(error) = permit.record_child(pid) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(PtyError::Spawn(format!("admission marker failed: {error}")));
                }
            }
        }
        wire(pair, child, pane_id, out_tx, exit_tx, shell_rc)
    }

    /// The child's OS process id, when the platform reported one. Read for
    /// `pane ls`; `None` never means "dead" (use [`PtyShell::is_child_alive`]).
    pub fn child_pid(&self) -> Option<u32> {
        self.child.lock().ok().and_then(|c| c.process_id())
    }

    /// Queue keystrokes for the child (the writer thread performs the actual
    /// blocking write, so this never blocks the caller). The caller decides
    /// what a failure means (the server drops input fail-closed once the
    /// child has exited, AC2-ERR); a full queue drops the chunk the same way.
    pub fn write_input(&self, bytes: &[u8]) -> Result<(), PtyError> {
        use std::sync::mpsc::TrySendError;
        self.input_tx.try_send(bytes.to_vec()).map_err(|e| match e {
            TrySendError::Full(_) => PtyError::Write(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "pty input queue full; chunk dropped",
            )),
            TrySendError::Disconnected(_) => PtyError::Write(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "pty writer thread gone (child exited)",
            )),
        })
    }

    /// Resize the PTY. Pixel dimensions ride along for programs that read
    /// `ws_xpixel`/`ws_ypixel`; pass 0 when unknown (the Phase-1 protocol does
    /// not carry pixels yet).
    pub fn resize(
        &self,
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<(), PtyError> {
        self.master
            .resize(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width,
                pixel_height,
            })
            .map_err(|e| PtyError::Resize(e.to_string()))
    }

    /// True while the child has not exited. A poisoned lock still owns a valid
    /// child handle, so recover it. An OS inspection error remains fail-safe
    /// ("alive") but is reported instead of silently defeating the reaper.
    pub fn is_child_alive(&self) -> bool {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut note = self.exit_note.lock().unwrap_or_else(|e| e.into_inner());
                note.get_or_insert_with(|| {
                    status
                        .to_string()
                        .replace("Exited with code ", "exit code ")
                });
                let mut code = self.exit_code.lock().unwrap_or_else(|e| e.into_inner());
                code.get_or_insert_with(|| status.exit_code() as i32);
                false
            }
            Ok(None) => true,
            Err(e) => {
                eprintln!(
                    "fno mux: cannot inspect pane child {:?}; retaining pane: {e}",
                    child.process_id()
                );
                true
            }
        }
    }

    pub fn exit_note(&self) -> Option<String> {
        self.exit_note
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The raw code behind [`Self::exit_note`]. `None` while the child is
    /// still alive, or if it was force-killed before `is_child_alive` ever
    /// observed it exit on its own.
    pub fn exit_code(&self) -> Option<i32> {
        *self.exit_code.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// True only after the child is dead and the PTY reader has enqueued every
    /// final output chunk. The acquire pairs with the reader's release store,
    /// letting the server snapshot safe reaper candidates before draining its
    /// output channel and closing panes.
    pub fn is_reap_ready(&self) -> bool {
        self.reader_done.load(Ordering::Acquire) && !self.is_child_alive()
    }

    /// Kill and reap the child (explicit ClosePane / CloseTab). Idempotent:
    /// killing an already-dead child errors harmlessly and the reap polls
    /// either way, so a close racing a natural exit never double-reaps or
    /// leaves a zombie. The reap is bounded, so this is safe on the core
    /// loop.
    pub fn kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            kill_and_reap(&mut *child);
        }
    }
}

impl PtyShell {
    pub fn exit_note(&self) -> Option<String> {
        match self {
            PtyShell::Local(local) => local.exit_note(),
            PtyShell::Keeper(keeper) => keeper
                .exit_code
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|code| format!("exit code {code}")),
        }
    }

    /// The raw code behind [`Self::exit_note`]. `None` while the child is
    /// still alive, or for a keeper whose socket died without ever relaying
    /// an `Exited` frame (the lost-keeper case: unknown, never success).
    pub fn exit_code(&self) -> Option<i32> {
        match self {
            PtyShell::Local(local) => local.exit_code(),
            PtyShell::Keeper(keeper) => *keeper.exit_code.lock().unwrap_or_else(|e| e.into_inner()),
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        candidates: &[OsString],
        rows: u16,
        cols: u16,
        cwd: Option<&std::path::Path>,
        session: &str,
        pane_id: u64,
        out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
        exit_tx: tokio::sync::mpsc::Sender<u64>,
    ) -> Result<PtyShell, PtyError> {
        LocalPty::spawn(
            candidates, rows, cols, cwd, session, pane_id, out_tx, exit_tx,
        )
        .map(PtyShell::Local)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_permit(
        candidates: &[OsString],
        rows: u16,
        cols: u16,
        cwd: Option<&std::path::Path>,
        session: &str,
        pane_id: u64,
        out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
        exit_tx: tokio::sync::mpsc::Sender<u64>,
        permit: crate::process_admission::AdmissionPermit,
    ) -> Result<PtyShell, PtyError> {
        LocalPty::spawn_with_permit(
            candidates, rows, cols, cwd, session, pane_id, out_tx, exit_tx, permit,
        )
        .map(PtyShell::Local)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_cmd(
        argv: &[String],
        rows: u16,
        cols: u16,
        cwd: Option<&std::path::Path>,
        session: &str,
        pane_id: u64,
        out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
        exit_tx: tokio::sync::mpsc::Sender<u64>,
    ) -> Result<PtyShell, PtyError> {
        LocalPty::spawn_cmd_with_permit(
            argv,
            rows,
            cols,
            cwd,
            session,
            pane_id,
            out_tx,
            exit_tx,
            crate::process_admission::admit_fleet().map_err(|e| PtyError::Spawn(e.to_string()))?,
            &[],
        )
        .map(PtyShell::Local)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_cmd_with_permit(
        argv: &[String],
        rows: u16,
        cols: u16,
        cwd: Option<&std::path::Path>,
        session: &str,
        pane_id: u64,
        out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
        exit_tx: tokio::sync::mpsc::Sender<u64>,
        permit: crate::process_admission::AdmissionPermit,
        env: &[(String, String)],
    ) -> Result<PtyShell, PtyError> {
        LocalPty::spawn_cmd_with_permit(
            argv, rows, cols, cwd, session, pane_id, out_tx, exit_tx, permit, env,
        )
        .map(PtyShell::Local)
    }

    /// Spawn `argv` inside a keeper process (the worker-pane path): the
    /// master is born in the worker-lane keeper, so the child outlives
    /// this server. This server holds only the keeper socket. Admission is
    /// recorded against the CHILD's pid (the keeper's Identify answer), so
    /// a fleet count and any later kill aim at the process the user sees.
    /// Returns the shell plus the ring replay the handshake drained: output
    /// the child produced between its start and the handshake is NOT live on
    /// the socket (the reader thread starts after it), so the caller must
    /// feed those bytes into the pane's VT once registered.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_cmd_keeper_with_permit(
        keeper_launch: &fno_proto::lane::LaneLaunch,
        argv: &[String],
        rows: u16,
        cols: u16,
        cwd: Option<&std::path::Path>,
        session: &str,
        pane_id: u64,
        out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
        exit_tx: tokio::sync::mpsc::Sender<u64>,
        permit: crate::process_admission::AdmissionPermit,
        env: &[(String, String)],
    ) -> Result<(PtyShell, Vec<u8>), PtyError> {
        if argv.is_empty() {
            return Err(PtyError::Spawn("empty argv".into()));
        }
        // The keeper road needs only one descriptor (the socket), so unlike
        // the openpty road it would otherwise walk one slot from the wall,
        // where every later measurement EMFILEs first and the operator sees
        // the wrong diagnostic. Refuse typed while there is still headroom
        // to say so.
        if let Some(err) = fd_ceiling_refusal() {
            return Err(err);
        }
        let dir = keeper_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| PtyError::Spawn(format!("create keeper directory: {e}")))?;
        let sock_path = dir.join(format!("{session}-{pane_id}.sock"));
        std::fs::remove_file(sock_path.with_extension("nostart")).ok();
        let mut keeper_child = launch_keeper(
            keeper_launch,
            &sock_path,
            session,
            pane_id,
            rows,
            cols,
            cwd,
            argv,
            env,
        )?;
        // The failure paths below kill and reap the keeper; a success hands
        // it to a waiter thread that reaps it when it exits.
        let cleanup = |mut child: std::process::Child| kill_and_reap(&mut child);
        let (stream, reply, ring, seed_buf) =
            match keeper_handshake(&sock_path, keeper_handshake_quiet(), false) {
                Ok(Some(found)) => found,
                Ok(None) => {
                    let probe = keeper_command(
                        keeper_launch,
                        &sock_path,
                        session,
                        pane_id,
                        rows,
                        cols,
                        cwd,
                        &[],
                        env,
                    );
                    return Err(unanswered_keeper(keeper_child, probe, &sock_path));
                }
                Err(e) => {
                    let note = keeper_exit_note(
                        &mut keeper_child,
                        matches!(e, HandshakeError::SocketEnded(_)),
                    );
                    cleanup(keeper_child);
                    let detail = format!("keeper handshake: {e}; {note}");
                    return Err(after_launch(&sock_path, detail));
                }
            };
        // A fresh launch owns the seat by connect-before-bind; a held seat
        // here means another server is still attached to this pane's keeper.
        if !reply_holds_seat(&reply) {
            cleanup(keeper_child);
            let detail = format!(
                "keeper at {} is already subscribed by another client",
                sock_path.display()
            );
            return Err(after_launch(&sock_path, detail));
        }
        let child_pid = reply
            .get("child_pid")
            .and_then(serde_json::Value::as_u64)
            .map(|p| p as u32);
        if !crate::process_admission::is_root_program(std::ffi::OsStr::new(&argv[0])) {
            if let Some(pid) = child_pid {
                if let Err(error) = permit.record_child(pid) {
                    cleanup(keeper_child);
                    return Err(PtyError::MayHaveRun(format!(
                        "admission marker failed: {error}"
                    )));
                }
            }
        }
        let pty = wire_keeper(
            stream, child_pid, sock_path, pane_id, seed_buf, out_tx, exit_tx,
        );
        // setsid() leaves the keeper this server's child. Only a wait reaps
        // it; without one it stays a zombie for the server's whole life.
        std::thread::Builder::new()
            .name("fno-mux-keeper-waiter".into())
            .spawn(move || {
                let mut keeper_child = keeper_child;
                let _ = keeper_child.wait();
            })
            .expect("spawn keeper waiter thread");
        Ok((PtyShell::Keeper(pty), ring))
    }

    pub fn child_pid(&self) -> Option<u32> {
        match self {
            PtyShell::Local(local) => local.child_pid(),
            PtyShell::Keeper(keeper) => keeper.child_pid,
        }
    }

    pub fn is_keeper_hosted(&self) -> bool {
        matches!(self, PtyShell::Keeper(_))
    }

    /// The keeper socket this pane is served through, or `None` for an
    /// inline pane. The hand-off renames exactly this path, so it is read
    /// from the shell that holds the connection rather than rebuilt from
    /// the session and pane id: a re-adopted keeper keeps the stem it was
    /// born with, and a rebuilt path would name a socket nobody is behind.
    pub fn keeper_socket_path(&self) -> Option<&std::path::Path> {
        match self {
            PtyShell::Local(_) => None,
            PtyShell::Keeper(keeper) => Some(keeper.sock_path.as_path()),
        }
    }

    /// The wire spelling of who holds this pane's master.
    pub fn pane_host(&self) -> crate::proto::PaneHost {
        match self.keeper_socket_path() {
            Some(sock) => crate::proto::PaneHost::Keeper {
                sock: sock.to_string_lossy().into_owned(),
            },
            None => crate::proto::PaneHost::Inline,
        }
    }

    pub fn write_input(&self, bytes: &[u8]) -> Result<(), PtyError> {
        match self {
            PtyShell::Local(local) => local.write_input(bytes),
            PtyShell::Keeper(keeper) => {
                // The turn hook reads this stamp's age to tell apart two agent
                // TUIs that share a folder. A failed write only loses that.
                if bytes.contains(&b'\r') {
                    std::fs::write(keeper.sock_path.with_extension("submit"), b"\r").ok();
                }
                keeper.send_frame(keeper_frame_input(bytes))
            }
        }
    }

    pub fn resize(
        &self,
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<(), PtyError> {
        match self {
            PtyShell::Local(local) => local.resize(rows, cols, pixel_width, pixel_height),
            // The keeper protocol carries no pixels (the frame is 4 bytes);
            // a hosted TUI re-derives from rows/cols.
            PtyShell::Keeper(keeper) => {
                let _ = (pixel_width, pixel_height);
                if e2e_drop_resize_frame() {
                    return Ok(());
                }
                keeper.send_frame(keeper_frame_resize(rows, cols))
            }
        }
    }

    pub fn is_child_alive(&self) -> bool {
        match self {
            PtyShell::Local(local) => local.is_child_alive(),
            PtyShell::Keeper(keeper) => keeper.is_child_alive(),
        }
    }

    /// Ask the child to repaint: jiggle the kernel winsize (cols+1, then
    /// back to the true size) so both writes are real changes and each
    /// raises SIGWINCH. Same-size writes are silent on macOS and Linux, so
    /// this is the only portable way to re-signal without a new keeper
    /// frame tag (an unknown tag drops the subscriber stream). Rides the
    /// same resize path for local and keeper panes alike.
    pub fn nudge_winch(&self, rows: u16, cols: u16) {
        let wide = (u32::from(cols) + 1).min(u32::from(u16::MAX)) as u16;
        let _ = self.resize(rows, wide, 0, 0);
        let _ = self.resize(rows, cols, 0, 0);
    }

    pub fn is_reap_ready(&self) -> bool {
        match self {
            PtyShell::Local(local) => local.is_reap_ready(),
            PtyShell::Keeper(keeper) => keeper.is_reap_ready(),
        }
    }

    /// Kill and reap. For a keeper pane the Kill frame makes the KEEPER
    /// kill its own child, then the keeper exits (a deliberate close must
    /// kill: surviving a hangup never becomes surviving a close).
    pub fn kill(&self) {
        match self {
            PtyShell::Local(local) => local.kill(),
            PtyShell::Keeper(keeper) => keeper.kill(),
        }
    }
}

// ---- the keeper client half ------------------------------------------------

/// The keeper frame protocol tags. Mirrors
/// `crates/fno-agent/src/runtime/pane_keeper.rs`; the two sides ship from this
/// repo, and the version rides the Identify reply so an upgraded client
/// meeting an older keeper refuses loudly instead of decoding garbage.
const KEEPER_TAG_INPUT: u8 = 1;
const KEEPER_TAG_RESIZE: u8 = 2;
const KEEPER_TAG_KILL: u8 = 3;
const KEEPER_TAG_IDENTIFY: u8 = 4;
pub(crate) const KEEPER_TAG_IDENTIFY_REPLY: u8 = 5;
pub(crate) const KEEPER_TAG_OUTPUT: u8 = 6;
const KEEPER_TAG_EXITED: u8 = 7;
/// Mirrors `pane_keeper::TAG_RESIZE_ACK`: sent after the keeper's
/// `master.resize()` applies, carrying the same dims the outgoing Resize
/// frame asked for. See [`spawn_keeper_reader`] for why the client applies
/// its VT resize on receipt of this frame instead of when it sends Resize.
const KEEPER_TAG_RESIZE_ACK: u8 = 8;

/// The keeper protocol version this client speaks.
pub const KEEPER_PROTOCOL_VERSION: u32 = 2;

fn keeper_frame_input(bytes: &[u8]) -> Vec<u8> {
    keeper_encode(KEEPER_TAG_INPUT, bytes)
}

fn keeper_frame_resize(rows: u16, cols: u16) -> Vec<u8> {
    let mut payload = Vec::with_capacity(4);
    payload.extend_from_slice(&rows.to_le_bytes());
    payload.extend_from_slice(&cols.to_le_bytes());
    keeper_encode(KEEPER_TAG_RESIZE, &payload)
}

/// E2E fault seam: drop the first N resize frames this process sends
/// (`FNO_E2E_DROP_RESIZE_FRAME`, default 1), holding panes at their
/// pre-change sizes the way a full keeper frame queue or a pre-ResizeAck
/// keeper build would. Counted per process, so the tick's reconciliation
/// pass re-issues later resizes through and converges.
fn e2e_drop_resize_frame() -> bool {
    static DROPPED: AtomicU32 = AtomicU32::new(0);
    if std::env::var_os("FNO_E2E").is_none() {
        return false;
    }
    let Some(budget) = std::env::var_os("FNO_E2E_DROP_RESIZE_FRAME") else {
        return false;
    };
    let budget: u32 = budget.to_string_lossy().parse().unwrap_or(1);
    let dropped = DROPPED.fetch_add(1, Ordering::Relaxed);
    dropped < budget
}

fn keeper_frame_kill() -> Vec<u8> {
    keeper_encode(KEEPER_TAG_KILL, &[])
}

pub(crate) fn keeper_frame_identify() -> Vec<u8> {
    keeper_encode(KEEPER_TAG_IDENTIFY, &[])
}

fn keeper_encode(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(tag);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub(crate) enum KeeperRead {
    /// tag, payload, bytes consumed.
    Frame(u8, Vec<u8>, usize),
    NeedMore,
}

/// Read one frame from `buf`, consuming whole frames only.
pub(crate) fn keeper_decode(buf: &[u8]) -> KeeperRead {
    if buf.len() < 5 {
        return KeeperRead::NeedMore;
    }
    let tag = buf[0];
    let len = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
    if buf.len() < 5 + len {
        return KeeperRead::NeedMore;
    }
    KeeperRead::Frame(tag, buf[5..5 + len].to_vec(), 5 + len)
}

/// `<state-root>/mux/panes/`: session-keyed keeper sockets. See
/// docs/state-root-inventory.md for the owner + lifetime row.
pub fn keeper_dir() -> PathBuf {
    crate::proto::mux_dir().join("panes")
}

/// `<state-root>/mux/threads/`: keeper sockets that a pane-to-thread
/// conversion moved out of the pane tree. Same keeper, same child, new
/// address. A reader that walks only [`keeper_dir`] goes blind to every
/// converted session.
pub fn thread_keeper_dir() -> PathBuf {
    crate::proto::mux_dir().join("threads")
}

/// The pane key a keeper socket stem carries, when the stem belongs to
/// `session`. The birth pane id: the one identity that outlives the server.
/// Free function so the prefix-collision rule is unit-testable without a mux
/// dir - a prefix match would let session `work` adopt session `work-2`'s
/// live keeper panes at startup.
fn pane_key_of(stem: &str, session: &str) -> Option<u64> {
    let (sock_session, pane_key) = stem.rsplit_once('-')?;
    (sock_session == session)
        .then(|| pane_key.parse().ok())
        .flatten()
}

/// Every keeper socket for `session` with the pane key its stem carries,
/// sorted by key, newest-last. The sweep and the `pane keeper list` command both
/// read this. A stem whose key does not parse is skipped here, so the sweep
/// never sees a socket it could not adopt at its own key.
pub fn keeper_sockets(session: &str) -> Vec<(u64, PathBuf)> {
    let dir = keeper_dir();
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".sock") else {
            // A keeper unlinks its socket at exit and leaves the submit stamp.
            if name.ends_with(".submit") && !entry.path().with_extension("sock").exists() {
                std::fs::remove_file(entry.path()).ok();
            }
            continue;
        };
        if let Some(key) = pane_key_of(stem, session) {
            out.push((key, entry.path()));
        }
    }
    out.sort();
    out
}

/// One successful re-adoption: the wired shell plus the handshake facts the
/// server needs to rebuild the pane's identity and its lost window.
pub struct KeeperAdoption {
    pub shell: PtyShell,
    pub reply: serde_json::Value,
    /// Output produced while no server watched, already drained from the
    /// keeper's ring during the handshake.
    pub ring: Vec<u8>,
}

/// The three ways reading one keeper socket can land. Distinguishing
/// SeatHeld from NoListener matters: a seat held by a dying previous server
/// is a pane to RETRY and leave alone, never a stale socket to unlink.
pub enum KeeperAdopt {
    /// The socket has no listener behind it; the CALLER unlinks and names it.
    NoListener,
    /// A live keeper answered but another connection holds the subscriber
    /// seat (a server still mid-death, or another live server). The caller
    /// leaves the socket alone and names the pane.
    SeatHeld,
    Adopted(KeeperAdoption),
}

/// How long adopt_keeper_socket waits for a held subscriber seat to clear:
/// the holder is a SIGKILLed server whose EOF the keeper processes within
/// milliseconds; the bound only covers a pathologically slow reap.
const SEAT_RETRY_ATTEMPTS: u32 = 10;
const SEAT_RETRY_SLEEP: std::time::Duration = std::time::Duration::from_millis(150);

/// True when the reply names THIS connection the subscriber. A reply from a
/// keeper predating the field reads as subscribed, preserving that pair's
/// today-behavior (the field is additive; both sides ship from this repo).
fn reply_holds_seat(reply: &serde_json::Value) -> bool {
    reply
        .get("subscriber")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
}

/// The keeper's exit status, for a failure message that must name the death.
/// `await_exit` is true when the handshake saw the socket end (EOF, reset,
/// Exited frame): the keeper is dying, so wait for the reap up to
/// `KEEPER_EXIT_WAIT`, since a loaded host can be slow to deliver a SIGKILL.
/// After a spent deadline or a protocol error the keeper may be alive: read
/// `try_wait` once, and a keeper still running reads `keeper still running`.
fn keeper_exit_note(child: &mut std::process::Child, await_exit: bool) -> String {
    use std::os::unix::process::ExitStatusExt;
    let give_up = std::time::Instant::now() + KEEPER_EXIT_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return match (status.code(), status.signal()) {
                    (_, Some(sig)) => format!("keeper exited: signal {sig}"),
                    (Some(code), None) => format!("keeper exited: exit code {code}"),
                    _ => format!("keeper exited: {status}"),
                };
            }
            Ok(None) if await_exit && std::time::Instant::now() < give_up => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Ok(None) => return "keeper still running".into(),
            Err(e) => return format!("keeper wait failed: {e}"),
        }
    }
}

/// How long a failed handshake waits for a dying keeper to be reaped.
const KEEPER_EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Adopt a live keeper through its socket: handshake synchronously (ring
/// drained, child pid learned), then wire the reader/writer threads. A held
/// subscriber seat is retried briefly before giving up as SeatHeld - the
/// seat's holder is a server whose EOF the keeper is still processing, and
/// adopting as a silent probe would freeze the pane.
#[allow(clippy::too_many_arguments)]
pub fn adopt_keeper_socket(
    sock: &std::path::Path,
    pane_id: u64,
    out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
    exit_tx: tokio::sync::mpsc::Sender<u64>,
) -> Result<KeeperAdopt, String> {
    let mut held = 0u32;
    let (stream, reply, ring, seed_buf) = loop {
        match keeper_handshake(sock, keeper_handshake_quiet(), true).map_err(|e| e.to_string())? {
            None => return Ok(KeeperAdopt::NoListener),
            Some((stream, reply, ring, seed_buf)) => {
                if reply_holds_seat(&reply) {
                    break (stream, reply, ring, seed_buf);
                }
                // Another connection holds the seat. Drop this probe and
                // retry: the holder is a dead server whose EOF the keeper
                // processes within milliseconds of the kill.
                held += 1;
                if held >= SEAT_RETRY_ATTEMPTS {
                    return Ok(KeeperAdopt::SeatHeld);
                }
                std::thread::sleep(SEAT_RETRY_SLEEP);
            }
        }
    };
    let child_pid = reply
        .get("child_pid")
        .and_then(serde_json::Value::as_u64)
        .map(|p| p as u32);
    let shell = wire_keeper(
        stream,
        child_pid,
        sock.to_path_buf(),
        pane_id,
        seed_buf,
        out_tx,
        exit_tx,
    );
    Ok(KeeperAdopt::Adopted(KeeperAdoption {
        shell: PtyShell::Keeper(shell),
        reply,
        ring,
    }))
}

/// Build the keeper command for one pane: argv and stdio, unspawned. Split
/// from `launch_keeper` so tests can inspect the command shape (the
/// cfg(test) owner env) without forking a process. Plain pipes (the
/// conversation lives on the keeper's OWN pty); the keeper setsid's itself
/// out of this process group before anything else.
#[allow(clippy::too_many_arguments)]
fn keeper_command(
    keeper_launch: &fno_proto::lane::LaneLaunch,
    sock_path: &std::path::Path,
    session: &str,
    pane_id: u64,
    rows: u16,
    cols: u16,
    cwd: Option<&std::path::Path>,
    argv: &[String],
    env: &[(String, String)],
) -> std::process::Command {
    let mut cmd = std::process::Command::new(&keeper_launch.image);
    cmd.args(keeper_launch.lane_argv);
    cmd.args([
        "--pane",
        "--sock",
        &sock_path.to_string_lossy(),
        "--session",
        session,
        "--pane-key",
        &pane_id.to_string(),
        "--cwd",
        &cwd.map(|p| p.to_path_buf())
            .unwrap_or_else(std::env::temp_dir)
            .to_string_lossy(),
        "--rows",
        &rows.max(1).to_string(),
        "--cols",
        &cols.max(1).to_string(),
        "--",
    ]);
    cmd.args(argv);
    // The serve seat's pairs ride the KEEPER's env: apply_pane_child_env
    // (pane_keeper.rs) removes only the fixed host lists, so the child
    // inherits these - the password crosses one process boundary by env,
    // never by argv.
    for (k, v) in env {
        cmd.env(k, v);
    }
    // A keeper outlives this server, so it gets the log file itself: the
    // stderr pipe dies with the server and would fail the keeper's next write.
    // Without a server log (unit tests) stderr inherits.
    if let Some(log) = crate::mux_log::server_log_stdio() {
        cmd.stderr(log);
    }
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::null());
    // In-process unit tests reach this builder directly (Core::run_pane):
    // stamp the test owner so the keeper's watchdog reaps it when the test
    // process exits, instead of orphaning it at ppid 1. The shipped server
    // and the integration binaries skip this arm.
    #[cfg(test)]
    cmd.envs(crate::test_owner::self_owner_env());
    cmd
}

/// The error for a launched keeper that failed. The command may have run,
/// unless the keeper left proof that it failed before starting it.
fn after_launch(sock_path: &std::path::Path, detail: String) -> PtyError {
    let never_started = sock_path.with_extension("nostart");
    match std::fs::read_to_string(&never_started) {
        Ok(cause) => {
            std::fs::remove_file(&never_started).ok();
            PtyError::Spawn(format!("{cause}; {detail}"))
        }
        Err(_) => PtyError::MayHaveRun(detail),
    }
}

/// A keeper whose socket never appeared. Reaps it and names what happened.
fn unanswered_keeper(
    mut child: std::process::Child,
    probe: std::process::Command,
    sock_path: &std::path::Path,
) -> PtyError {
    let note = keeper_exit_note(&mut child, false);
    // Exit 2 is a refused command line, and also what a command can return.
    // The same flags with no command tell which.
    let refused_flags = matches!(
        child.try_wait(),
        Ok(Some(status)) if status.code() == Some(2)
    ) && keeper_refuses_flags(probe);
    kill_and_reap(&mut child);
    let detail = format!(
        "keeper at {} died before answering Identify ({}); its stderr \
         carries the startup error - a keeper binary from before \
         the pane lane exits on the unknown flags (check \
         FNO_AGENT_WORKER_BIN and the binary pairing)",
        sock_path.display(),
        note
    );
    if refused_flags {
        PtyError::Spawn(detail)
    } else {
        after_launch(sock_path, detail)
    }
}

/// Whether this keeper image rejects the pane flags themselves. `probe` carries
/// no command, so nothing can start. An image that accepts the flags answers
/// that the command is missing; one that predates them names the flag instead.
fn keeper_refuses_flags(mut probe: std::process::Command) -> bool {
    probe.stderr(std::process::Stdio::piped());
    probe.output_bounded(LOCAL_SECS).is_ok_and(|out| {
        let said = String::from_utf8_lossy(&out.stderr);
        out.status.code() == Some(2) && said.contains("unknown arg:")
    })
}

/// Launch the keeper for one pane: build the command, then spawn under the
/// fork guard (never overlap a fork with another spawn's fork window).
#[allow(clippy::too_many_arguments)]
fn launch_keeper(
    keeper_launch: &fno_proto::lane::LaneLaunch,
    sock_path: &std::path::Path,
    session: &str,
    pane_id: u64,
    rows: u16,
    cols: u16,
    cwd: Option<&std::path::Path>,
    argv: &[String],
    env: &[(String, String)],
) -> Result<std::process::Child, PtyError> {
    let mut cmd = keeper_command(
        keeper_launch,
        sock_path,
        session,
        pane_id,
        rows,
        cols,
        cwd,
        argv,
        env,
    );
    let _fork = fork_guard();
    cmd.spawn().map_err(|e| {
        PtyError::Spawn(format!(
            "cannot launch keeper {}: {e}",
            keeper_launch.image.display()
        ))
    })
}

/// One wall-clock bound over the whole handshake (connect, Identify, ring
/// drain), shared by the spawn road and the adopt road. A wedged keeper
/// parks the startup thread for at most this long, then the caller moves on
/// to the next socket. A chatty one is cut off by `KEEPER_DRAIN_CAP` first.
const KEEPER_HANDSHAKE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(3);
/// The ring drain's own cap, counted from the Identify reply. A child that
/// prints without a quiet gap would otherwise hold each adoption for the
/// whole deadline; whatever arrives later reaches the pane through the
/// reader thread, which the leftover frame bytes seed.
const KEEPER_DRAIN_CAP: std::time::Duration = std::time::Duration::from_millis(500);
/// After the Identify reply, drain ring Output until this much silence -
/// the replay is finite and arrives in one burst.
fn keeper_handshake_quiet() -> std::time::Duration {
    std::time::Duration::from_millis(150)
}

/// A connect that can only mean the path holds no live keeper: a socket
/// file whose listener is gone (power loss) answers ECONNREFUSED; a plain
/// leftover FILE at the socket path answers ENOTSOCK, and macOS folds that
/// into EINVAL - the os error 22 the spawn road used to surface bare after
/// burning the whole connect budget.
fn stale_connect(e: &std::io::Error) -> bool {
    match e.kind() {
        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::InvalidInput => true,
        _ => e.raw_os_error() == Some(libc::ENOTSOCK),
    }
}

/// Why a keeper handshake failed. `SocketEnded` means the keeper's end
/// closed or reset (it is dying or dead), so the caller may wait for its
/// reap. `Other` is a spent deadline, a protocol error or a bad reply: the
/// keeper may still be alive, and the caller must not wait on it.
#[derive(Debug)]
enum HandshakeError {
    SocketEnded(String),
    Other(String),
}

impl std::fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SocketEnded(m) | Self::Other(m) => f.write_str(m),
        }
    }
}

impl From<String> for HandshakeError {
    fn from(m: String) -> Self {
        Self::Other(m)
    }
}

impl From<&str> for HandshakeError {
    fn from(m: &str) -> Self {
        Self::Other(m.to_string())
    }
}

/// Connect to a keeper and run the Identify handshake synchronously.
/// Returns (stream, IdentifyReply json, ring bytes). The stream is returned
/// with blocking reads restored. `None`-valued Ok means the socket never
/// appeared (the keeper died at startup). The whole handshake - connect,
/// Identify, ring drain - shares one wall-clock deadline. `stale_is_final`
/// marks the adopt road: there the socket file outlived its keeper, so a
/// refused connect is final (the NoListener path unlinks it); the
/// fresh-launch road keeps the retry because the keeper has not bound yet.
#[allow(clippy::type_complexity)]
fn keeper_handshake(
    sock_path: &std::path::Path,
    quiet: std::time::Duration,
    stale_is_final: bool,
) -> Result<
    Option<(
        std::os::unix::net::UnixStream,
        serde_json::Value,
        Vec<u8>,
        Vec<u8>,
    )>,
    HandshakeError,
> {
    let hand_deadline = std::time::Instant::now() + KEEPER_HANDSHAKE_DEADLINE;
    let expired = || {
        HandshakeError::Other(format!(
            "keeper at {} did not finish the handshake within 3s",
            sock_path.display()
        ))
    };
    let time_left = || hand_deadline.checked_duration_since(std::time::Instant::now());
    let mut stream = loop {
        match std::os::unix::net::UnixStream::connect(sock_path) {
            Ok(s) => break s,
            Err(e) if stale_is_final && stale_connect(&e) && sock_path.exists() => return Ok(None),
            Err(_) if std::time::Instant::now() < hand_deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(_) => return Ok(None),
        }
    };
    let Some(left) = time_left() else {
        return Err(expired());
    };
    set_keeper_timeout(&stream, Some(left))?;
    stream
        .write_all(&keeper_frame_identify())
        .map_err(|e| HandshakeError::SocketEnded(e.to_string()))?;

    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut ring = Vec::new();
    let mut read_buf = [0u8; 8192];
    // Phase 1: read until the IdentifyReply lands. A premature EOF or the
    // Exited frame means the keeper's child died at startup. Each read gets
    // only the time the deadline has left.
    let reply = loop {
        // Parse whatever whole frames are already buffered.
        let mut answered = None;
        'frames: loop {
            match keeper_decode(&buf) {
                KeeperRead::NeedMore => break,
                KeeperRead::Frame(tag, payload, used) => {
                    buf.drain(..used);
                    match tag {
                        KEEPER_TAG_IDENTIFY_REPLY => {
                            let value: serde_json::Value = serde_json::from_slice(&payload)
                                .map_err(|e| format!("identify reply is not json: {e}"))?;
                            match value.get("v").and_then(serde_json::Value::as_u64) {
                                Some(v) if v <= KEEPER_PROTOCOL_VERSION as u64 => {}
                                Some(v) => {
                                    return Err(format!(
                                        "keeper speaks protocol v{v}; this client speaks \
                                         v{KEEPER_PROTOCOL_VERSION} - update fno"
                                    )
                                    .into());
                                }
                                None => return Err("identify reply carries no version".into()),
                            }
                            answered = Some(value);
                            break 'frames;
                        }
                        KEEPER_TAG_OUTPUT => ring.extend_from_slice(&payload),
                        KEEPER_TAG_EXITED => {
                            return Err(HandshakeError::SocketEnded(
                                "keeper's child exited during the handshake".into(),
                            ));
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some(value) = answered {
            break value;
        }
        let Some(left) = time_left() else {
            return Err(expired());
        };
        set_keeper_timeout(&stream, Some(left))?;
        let n = match stream.read(&mut read_buf) {
            Ok(n) => n,
            // A signal landing mid-read is not the keeper's answer: read again
            // inside the same deadline.
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            // A read parked past the deadline surfaces as the expiry, never
            // as a raw OS error.
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Err(expired());
            }
            Err(e) => return Err(HandshakeError::SocketEnded(e.to_string())),
        };
        if n == 0 {
            return Err(HandshakeError::SocketEnded(
                "keeper closed the socket before answering Identify".into(),
            ));
        }
        buf.extend_from_slice(&read_buf[..n]);
    };
    // Phase 2: the ring replay follows the reply in one burst; drain until
    // `quiet` of silence. A child that prints without pause ends the drain
    // at the cap instead of failing the adoption.
    let drain_deadline = hand_deadline.min(std::time::Instant::now() + KEEPER_DRAIN_CAP);
    let drain_left = || drain_deadline.checked_duration_since(std::time::Instant::now());
    'drain: loop {
        'frames: loop {
            match keeper_decode(&buf) {
                KeeperRead::NeedMore => break 'frames,
                KeeperRead::Frame(tag, payload, used) => {
                    buf.drain(..used);
                    match tag {
                        KEEPER_TAG_OUTPUT => ring.extend_from_slice(&payload),
                        KEEPER_TAG_EXITED => {
                            buf.extend_from_slice(&keeper_encode(tag, &payload));
                            break 'drain;
                        }
                        _ => {}
                    }
                }
            }
        }
        let Some(left) = drain_left() else {
            break;
        };
        set_keeper_timeout(&stream, Some(left.min(quiet)))?;
        let n = match stream.read(&mut read_buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&read_buf[..n]);
    }
    // The reader thread inherits this fd; it needs clean blocking reads.
    // `buf` may hold a PARTIAL frame the quiet window cut in half: it must
    // seed the reader, or the tail arrives unanchored and the stream
    // desyncs (a payload byte read as a tag decodes as garbage - observed
    // as a phantom Exited that reaped a live pane).
    set_keeper_timeout(&stream, None)?;
    Ok(Some((stream, reply, ring, buf)))
}

fn set_keeper_timeout(
    stream: &std::os::unix::net::UnixStream,
    timeout: Option<std::time::Duration>,
) -> Result<(), HandshakeError> {
    match stream.set_read_timeout(timeout) {
        Ok(()) => Ok(()),
        Err(error) if error.raw_os_error() == Some(libc::EINVAL) => Ok(()),
        Err(error) => Err(HandshakeError::Other(error.to_string())),
    }
}

/// Wire a handshaken keeper connection into the mux: the reader thread
/// turns Output frames into pane-tagged sends and the Exited frame into the
/// exit signal; the writer thread drains the bounded frame queue. Shape is
/// the Local variant's, with the socket standing in for the pty.
#[allow(clippy::too_many_arguments)]
fn wire_keeper(
    stream: std::os::unix::net::UnixStream,
    child_pid: Option<u32>,
    sock_path: PathBuf,
    pane_id: u64,
    seed_buf: Vec<u8>,
    out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
    exit_tx: tokio::sync::mpsc::Sender<u64>,
) -> KeeperPty {
    let exited = Arc::new(AtomicBool::new(false));
    let exit_code = Arc::new(Mutex::new(None));
    let reader_done = Arc::new(AtomicBool::new(false));
    let read_half = stream.try_clone().expect("clone keeper stream");
    let shutdown = stream
        .try_clone()
        .expect("clone keeper stream for shutdown");
    spawn_keeper_reader(
        read_half,
        pane_id,
        seed_buf,
        out_tx,
        exit_tx,
        Arc::clone(&exited),
        Arc::clone(&exit_code),
        Arc::clone(&reader_done),
    );
    let (frame_tx, frame_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(256);
    let mut writer_half = stream;
    std::thread::Builder::new()
        .name("fno-mux-keeper-writer".into())
        .spawn(move || {
            while let Ok(frame) = frame_rx.recv() {
                if writer_half
                    .write_all(&frame)
                    .and_then(|()| writer_half.flush())
                    .is_err()
                {
                    break; // keeper gone; senders see Disconnected
                }
            }
        })
        .expect("spawn keeper writer thread");
    KeeperPty {
        sock_path,
        child_pid,
        exited,
        exit_code,
        reader_done,
        frame_tx,
        shutdown,
    }
}

/// The keeper reader thread: socket frames -> the shared pane-tagged
/// channel. A socket EOF with no Exited frame means the keeper is gone;
/// the keeper holds the master, so its child is going down with it - mark
/// exited and signal the pane's death the same way a Local reader would.
/// `seed_buf` carries the partial frame the handshake's quiet window cut in
/// half; seeding it keeps the byte stream anchored (see `keeper_handshake`).
#[allow(clippy::too_many_arguments)]
fn spawn_keeper_reader(
    mut reader: std::os::unix::net::UnixStream,
    pane_id: u64,
    seed_buf: Vec<u8>,
    out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
    exit_tx: tokio::sync::mpsc::Sender<u64>,
    exited: Arc<AtomicBool>,
    exit_code: Arc<Mutex<Option<i32>>>,
    reader_done: Arc<AtomicBool>,
) {
    std::thread::Builder::new()
        .name("fno-mux-keeper-reader".into())
        .spawn(move || {
            let mut buf = seed_buf;
            let mut read_buf = [0u8; 8192];
            'outer: loop {
                loop {
                    match keeper_decode(&buf) {
                        KeeperRead::NeedMore => break,
                        KeeperRead::Frame(tag, payload, used) => {
                            buf.drain(..used);
                            match tag {
                                KEEPER_TAG_OUTPUT => {
                                    if out_tx
                                        .blocking_send((pane_id, PaneChunk::Output(payload)))
                                        .is_err()
                                    {
                                        break 'outer; // consumer gone
                                    }
                                }
                                KEEPER_TAG_RESIZE_ACK if payload.len() == 4 => {
                                    let rows = u16::from_le_bytes([payload[0], payload[1]]);
                                    let cols = u16::from_le_bytes([payload[2], payload[3]]);
                                    // Same channel as Output above, so this
                                    // lands after any already-sent trailing
                                    // pre-resize bytes and before whatever
                                    // the child produces once the resize is
                                    // visible to it (see `PaneChunk`).
                                    if out_tx
                                        .blocking_send((pane_id, PaneChunk::Resized(rows, cols)))
                                        .is_err()
                                    {
                                        break 'outer; // consumer gone
                                    }
                                }
                                KEEPER_TAG_EXITED => {
                                    if let Ok(bytes) = <[u8; 4]>::try_from(payload.as_slice()) {
                                        let code = i32::from_le_bytes(bytes);
                                        *exit_code.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some(code);
                                    }
                                    exited.store(true, Ordering::Release);
                                    break 'outer;
                                }
                                // Identify replies are a handshake-time
                                // shape; late ones are noise.
                                _ => {}
                            }
                        }
                    }
                }
                match reader.read(&mut read_buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&read_buf[..n]),
                }
            }
            exited.store(true, Ordering::Release);
            reader_done.store(true, Ordering::Release);
            // The lost-exit fault seam, mirrored from the Local reader: a
            // keeper pane's exit is a notification too, so the defensive
            // reaper's sweep is exercisable for it the same way.
            if std::env::var_os("FNO_E2E").is_some()
                && std::env::var_os("FNO_E2E_DROP_PTY_EXIT").is_some()
            {
                eprintln!("fno mux e2e: deliberately dropped exit for pane {pane_id}");
            } else {
                let _ = exit_tx.blocking_send(pane_id);
            }
        })
        .expect("spawn keeper reader thread");
}

impl KeeperPty {
    /// Queue one encoded frame. Same fail-closed policy as LocalPty's
    /// keystroke queue: a full queue drops, a dead writer thread reports.
    fn send_frame(&self, frame: Vec<u8>) -> Result<(), PtyError> {
        use std::sync::mpsc::TrySendError;
        self.frame_tx.try_send(frame).map_err(|e| match e {
            TrySendError::Full(_) => PtyError::Write(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "keeper frame queue full; frame dropped",
            )),
            TrySendError::Disconnected(_) => PtyError::Write(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "keeper writer thread gone (keeper exited)",
            )),
        })
    }

    /// The child lives while the keeper has not told us otherwise AND the
    /// pid itself still exists - a wedged keeper cannot fake a live child,
    /// and a dead one cannot hide a live child behind a lost socket.
    fn is_child_alive(&self) -> bool {
        if self.exited.load(Ordering::Acquire) {
            return false;
        }
        match self.child_pid {
            Some(pid) => Pid::new(pid).is_some_and(|p| p.probe()),
            None => true, // unknown pid: the socket is the only evidence
        }
    }

    fn is_reap_ready(&self) -> bool {
        self.reader_done.load(Ordering::Acquire) && !self.is_child_alive()
    }

    /// Deliberate close: Kill frame, then wait briefly for the Exited that
    /// proves the child is down and the keeper is leaving. The reader
    /// thread performs the actual state flip; this only bounds the wait.
    fn kill(&self) {
        if self.send_frame(keeper_frame_kill()).is_err() {
            return; // keeper already gone; the exit signal fires from the reader
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !self.exited.load(Ordering::Acquire) {
            if std::time::Instant::now() >= deadline {
                // A keeper that has not answered the Kill inside the grace
                // window is wedged, not slow. Leave the child to the
                // keeper's own buffered Kill frame: our child_pid is an
                // Identify-time snapshot, and a SIGKILL through a recycled
                // pid would hit an unrelated process. The Drop below shuts
                // the socket down, which frees the reader either way.
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// A Keeper wired to an in-process socket pair: no real keeper process.
    /// The shutdown-sweep and deliberate-close contract tests assert frames
    /// on the wire, which needs a peer that observes them - the fake keeps
    /// those tests honest without dragging real processes into unit time.
    #[cfg(test)]
    pub(crate) fn for_test(
        stream: std::os::unix::net::UnixStream,
        child_pid: Option<u32>,
    ) -> KeeperPty {
        let exited = Arc::new(AtomicBool::new(false));
        let exit_code = Arc::new(Mutex::new(None));
        let reader_done = Arc::new(AtomicBool::new(false));
        let read_half = stream.try_clone().expect("clone keeper test stream");
        let shutdown = stream
            .try_clone()
            .expect("clone keeper test shutdown stream");
        let (out_tx, _out_rx) = tokio::sync::mpsc::channel(64);
        let (exit_tx, _exit_rx) = tokio::sync::mpsc::channel(4);
        spawn_keeper_reader(
            read_half,
            0,
            Vec::new(),
            out_tx,
            exit_tx,
            Arc::clone(&exited),
            Arc::clone(&exit_code),
            Arc::clone(&reader_done),
        );
        let (frame_tx, frame_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(16);
        let mut writer_half = stream;
        std::thread::Builder::new()
            .name("fno-mux-keeper-test-writer".into())
            .spawn(move || {
                while let Ok(frame) = frame_rx.recv() {
                    if writer_half.write_all(&frame).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn keeper test writer thread");
        KeeperPty {
            sock_path: PathBuf::from("/fno-test/keeper.sock"),
            child_pid,
            exited,
            exit_code,
            reader_done,
            frame_tx,
            shutdown,
        }
    }
}

/// Dropping a keeper connection releases the pane's server-side descriptors
/// even when the keeper never closes its end. The reader thread blocks in
/// read() and owns no other exit cue: without this, a keeper that misses the
/// Kill frame (wedged, mid-handshake) would hold the descriptor until the
/// keeper process itself dies. Shutdown wakes the reader on every drop, and
/// on the hand-off release path it is exactly the hangup a keeper survives
/// (pane_release.rs), which today only lands when the server process exits.
impl Drop for KeeperPty {
    fn drop(&mut self) {
        let _ = self.shutdown.shutdown(std::net::Shutdown::Both);
    }
}

/// How long `open_pty` waits for the kernel before refusing the pane.
/// A healthy openpty returns in well under a millisecond, so this is four
/// orders of magnitude of headroom, chosen short enough that a burst of
/// spawns against a wedged host costs seconds rather than minutes.
const OPENPTY_TIMEOUT_MS: u64 = 5_000;

/// `FNO_MUX_OPENPTY_TIMEOUT_MS` overrides `OPENPTY_TIMEOUT_MS`. A zero or
/// unparseable value reads as the default rather than as no timeout, since
/// "no timeout" is the bug this exists to fix.
fn openpty_timeout() -> std::time::Duration {
    let ms = std::env::var("FNO_MUX_OPENPTY_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .unwrap_or(OPENPTY_TIMEOUT_MS);
    std::time::Duration::from_millis(ms)
}

thread_local! {
    // Fault-injection knob for tests: seeded once per thread from
    // `FNO_MUX_OPENPTY_HANG_MS`, so the shipped `--server` binary can drive
    // it too (this is a runtime read, not `#[cfg(test)]`) and one test's
    // injection never poisons a sibling test on another thread.
    static OPENPTY_HANG: std::cell::Cell<std::time::Duration> = std::cell::Cell::new(
        std::env::var("FNO_MUX_OPENPTY_HANG_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(std::time::Duration::from_millis)
            .unwrap_or_default(),
    );
}

fn hang_injection() -> std::time::Duration {
    OPENPTY_HANG.with(|c| c.get())
}

#[cfg(test)]
fn set_hang_injection(d: std::time::Duration) {
    OPENPTY_HANG.with(|c| c.set(d));
}

#[cfg(test)]
fn clear_wedge_cooldown() {
    LAST_OPENPTY_TIMEOUT.with(|c| c.set(None));
}

/// The soft `RLIMIT_NOFILE` to install, or `None` when the current soft limit
/// already stands at the installable ceiling. `cap` is the platform's
/// per-process file cap, when it has one separate from the hard limit.
fn target_fd_limit(
    soft: libc::rlim_t,
    hard: libc::rlim_t,
    cap: Option<libc::rlim_t>,
) -> Option<libc::rlim_t> {
    let target = cap.map_or(hard, |cap| hard.min(cap));
    if target == libc::RLIM_INFINITY {
        return None;
    }
    (target > soft).then_some(target)
}

fn fd_limits() -> Result<(libc::rlim_t, libc::rlim_t), std::io::Error> {
    let mut limits = std::mem::MaybeUninit::<libc::rlimit>::uninit();
    // SAFETY: `getrlimit` initializes the supplied `rlimit` on success.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, limits.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the successful call above initialized the value.
    let limits = unsafe { limits.assume_init() };
    Ok((limits.rlim_cur, limits.rlim_max))
}

/// Count descriptors without opening another descriptor. The diagnostic runs
/// only after EMFILE, where `/dev/fd` cannot be opened and an accept loop can
/// consume any descriptor released from a traditional emergency reserve.
fn count_open_fds(limit: libc::rlim_t) -> usize {
    let upper = limit.min(libc::c_int::MAX as libc::rlim_t) as libc::c_int;
    (0..upper)
        .filter(|fd| {
            // SAFETY: F_GETFD only inspects the integer descriptor and does not
            // read through a pointer or allocate a new descriptor.
            let rc = unsafe { libc::fcntl(*fd, libc::F_GETFD) };
            rc != -1 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EBADF)
        })
        .count()
}

/// Raise this process's soft open-file limit to the installable ceiling.
/// Returns the values read before and after the change, never the requested
/// value in place of the kernel's answer.
pub fn raise_fd_limit() -> Result<Option<(libc::rlim_t, libc::rlim_t)>, std::io::Error> {
    let (before, hard) = fd_limits()?;
    let Some(target) = target_fd_limit(before, hard, kernel_nofile_cap()) else {
        return Ok(None);
    };
    let limits = libc::rlimit {
        rlim_cur: target,
        rlim_max: hard,
    };
    // SAFETY: `limits` preserves the current hard limit and only raises the
    // soft limit to a value bounded by both the hard and platform limits.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limits) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let (after, _) = fd_limits()?;
    Ok((after > before).then_some((before, after)))
}

/// `portable-pty` formats the original `io::Error` into text, so EMFILE is no
/// longer available for downcasting here. Match both forms its debug string
/// can retain.
fn is_fd_ceiling(message: &str) -> bool {
    message.contains("Too many open files") || message.contains("code: 24,")
}

fn is_typed_emfile(mut error: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.raw_os_error() == Some(libc::EMFILE))
        {
            return true;
        }
        let Some(source) = error.source() else {
            return false;
        };
        error = source;
    }
}

fn fd_ceiling_state() -> Option<(usize, libc::rlim_t)> {
    let (limit, _) = fd_limits().ok()?;
    let open = count_open_fds(limit);
    Some((open, limit))
}

fn classify_open_pty_error(detail: String) -> PtyError {
    if is_fd_ceiling(&detail) {
        if let Some((open, limit)) = fd_ceiling_state() {
            return PtyError::OpenPtyFdLimit {
                open,
                limit,
                detail,
            };
        }
    }
    PtyError::OpenPty(detail)
}

fn classify_spawn_fd_ceiling(detail: String) -> PtyError {
    if let Some((open, limit)) = fd_ceiling_state() {
        PtyError::SpawnFdLimit {
            open,
            limit,
            detail,
        }
    } else {
        PtyError::Spawn(detail)
    }
}

/// Open a fresh PTY pair at `rows`x`cols` (clamped to >=1).
///
/// The real `openpty(3)` call runs on a throwaway thread with a bounded
/// wait, because it is a blocking syscall against a kernel resource
/// (`/dev/tty*`) that can wedge, and this runs on the server's single
/// core-loop thread: without the offload, a wedge stalls that thread, and
/// so the server, forever (see the module-level incident writeup this
/// fixes). This bounds the stall to `timeout` instead of removing it - the
/// core loop is synchronous, so every other client is still frozen for that
/// window - but the server recovers and refuses that one pane afterward,
/// rather than staying wedged indefinitely.
fn open_pty(rows: u16, cols: u16) -> Result<portable_pty::PtyPair, PtyError> {
    let timeout = openpty_timeout();
    if let Some(ago) = wedge_cooldown(timeout) {
        return Err(PtyError::OpenPtyWedged(ago));
    }
    let total_timeouts = TOTAL_TIMEOUTS.with(|c| c.get());
    if total_timeouts >= MAX_TIMEOUTS_BEFORE_GIVING_UP {
        // This many of this thread's own openpty calls have already timed
        // out; spawning yet another leaked thread teaches us nothing a real
        // host recovery wouldn't already show up as a fresh cooldown expiry.
        return Err(PtyError::OpenPtyGivenUp(total_timeouts));
    }
    let size = PtySize {
        rows: rows.max(1),
        cols: cols.max(1),
        pixel_width: 0,
        pixel_height: 0,
    };
    let hang = hang_injection();
    // Buffered (capacity 1), never a rendezvous channel: a late thread must
    // be able to hand off and exit even after the receiver gave up, so the
    // dropped PtyPair closes its fds instead of the sender parking forever.
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("fno-mux-openpty".into())
        .spawn(move || {
            if !hang.is_zero() {
                std::thread::sleep(hang);
            }
            let result = native_pty_system().openpty(size).map_err(|e| e.to_string());
            // Send may fail when we already timed out; the pair drops here
            // and its fds close, so a late success leaks nothing.
            let _ = tx.send(result);
        });
    if let Err(e) = spawned {
        return Err(PtyError::OpenPty(format!(
            "could not start the openpty thread: {e}"
        )));
    }
    match rx.recv_timeout(timeout) {
        Ok(Ok(pair)) => {
            // A live open proves the host isn't wedged right now, so past
            // timeouts stop counting toward the give-up threshold. Without
            // this, MAX_TIMEOUTS_BEFORE_GIVING_UP accumulates across the
            // thread's entire lifetime rather than one sustained incident -
            // a server that recovers from several unrelated wedge episodes
            // over weeks of uptime would otherwise permanently refuse every
            // later pane, healthy host or not, until restarted.
            TOTAL_TIMEOUTS.with(|c| c.set(0));
            Ok(pair)
        }
        Ok(Err(e)) => Err(classify_open_pty_error(e)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            // This thread's spawned probe leaks (an uninterruptible kernel
            // sleep no timeout can cancel); MAX_TIMEOUTS_BEFORE_GIVING_UP
            // bounds how many times that can happen before this thread
            // stops trying, instead of leaking one more per cooldown window
            // forever.
            TOTAL_TIMEOUTS.with(|c| c.set(c.get() + 1));
            note_wedge();
            Err(PtyError::OpenPtyTimeout(timeout))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(PtyError::OpenPty(
            "the openpty thread ended without answering (it panicked before replying)".into(),
        )),
    }
}

/// A `CommandBuilder` for `program` carrying the pane environment: a login-ish
/// `TERM`, `FNO_SESSION` (AC3-HP: the nested-attach guard and kill-server both
/// read it), `FNO_PANE` (4a-G2: the pane's own id, so an agent hosted in a
/// pane can name itself to the registry and an in-pane spawn can address its
/// host), `FNO_PANE_EPOCH` (a per-spawn nanosecond token so the turn-marker
/// hook can tell THE pane host from a nested `claude -p` that
/// inherited FNO_PANE - pane ids recycle across server restarts, the epoch
/// does not), and the launch cwd when it is still a directory.
fn base_command(
    program: &OsStr,
    cwd: Option<&std::path::Path>,
    session: &str,
    pane_id: u64,
) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(program);
    #[cfg(test)]
    TEST_HOME.with(|home| {
        cmd.env("HOME", &home.0);
        cmd.env("USERPROFILE", &home.0);
    });
    cmd.env("TERM", "xterm-256color");
    // Stated, never inherited. `CommandBuilder::new` seeds from the SERVER's
    // `std::env::vars_os()`, so without this a pane's color depends on where
    // the detached `fno --server` happened to be launched from - and a server
    // reparented to init carries whatever env that launch had, forever. The
    // symptom is a hosted TUI rendering monochrome while `TERM` still claims
    // 256 colors, because `COLORTERM` is the signal apps actually read
    // (`mux_cli::truecolor_check` says so). We already assert `TERM` here; a
    // pane that advertises 256 colors and withholds the 24-bit signal is
    // asserting half a capability. Stating both is one unconditional rule,
    // which cannot be wrong about a launch context the way inheritance can.
    cmd.env("COLORTERM", "truecolor");
    // And CLEAR the suppression, which is the half that actually greys panes.
    // `NO_COLOR` is honored by nearly every TUI, and it OUTRANKS the two lines
    // above: stating TERM and COLORTERM while `NO_COLOR=1` rides along still
    // renders monochrome. It arrives by inheritance the same way, and the
    // usual source is an agent shell - this harness exports `NO_COLOR=1`, so a
    // server an agent restarts is detached at PPID 1 carrying it for life, and
    // hands it to every pane it will ever spawn. Measured 2026-08-21: a pane
    // env held `NO_COLOR=1` with `COLORTERM=` empty while the outer terminal
    // had neither problem.
    //
    // A pane host IS a terminal. It has no business inheriting a caller's
    // decision to suppress color in that caller's own output.
    cmd.env_remove("NO_COLOR");
    // A server a hook lazy-started carries the hook's FNO_HOOK_CONTEXT=1; a
    // session born in its pane is no hook and must be able to join fno.
    cmd.env_remove("FNO_HOOK_CONTEXT");
    cmd.env_remove(crate::join_marker::NO_JOIN_ENV);
    cmd.env("FNO_SERVER", session);
    cmd.env("FNO_SESSION", session);
    cmd.env("FNO_PANE", pane_id.to_string());
    // Unique per pane-host spawn: every session in this pane (this host and
    // any harness typed into it later) computes the hook's ancestry-verdict
    // pin paths under the SAME key, and a recycled pane_id after a server
    // restart gets a fresh key.
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    cmd.env("FNO_PANE_EPOCH", epoch.to_string());
    // The pane's pinned claude theme: the shell-integration `claude` wrapper
    // hands it to a claude typed by hand, the same value the spawn path
    // already wraps onto worker argv. Resolved from the pane's own config
    // ladder; an unbranded theme sets nothing.
    if let Some(dir) = cwd {
        let theme = crate::digest_overlay::theme_for(dir).0;
        if let Some(name) = crate::theme::claude_theme(&theme) {
            cmd.env("FNO_CLAUDE_THEME", name);
        }
    }
    if let Some(dir) = cwd.filter(|d| d.is_dir()) {
        cmd.cwd(dir);
    }
    cmd
}

/// A shell the mux knows how to inject OSC 133 block markers into.
#[derive(Clone, Copy)]
enum ShellKind {
    Zsh,
    Bash,
}

/// Map the basename of `program` to a known shell. `None` for an agent TUI or
/// any non-shell argv, which passes through un-wrapped.
fn shell_kind(program: &OsStr) -> Option<ShellKind> {
    match std::path::Path::new(program).file_name()?.to_str()? {
        "zsh" => Some(ShellKind::Zsh),
        "bash" => Some(ShellKind::Bash),
        _ => None,
    }
}

/// The knob's only off-switch: `FNO_MUX_SHELL_INTEGRATION=off`. Anything else
/// (absent, `mux-panes`, garbage) reads as on - the feature's default.
fn integration_disabled(knob: Option<&OsStr>) -> bool {
    knob == Some(OsStr::new("off"))
}

/// The temp `.zshenv`: source the user's real `.zshenv` by explicit path, and
/// deliberately do NOT restore `ZDOTDIR` (that stays pointed at the temp dir so
/// zsh reads OUR `.zshrc` next, not the user's).
const ZSH_ZSHENV: &str =
    "[ -f \"${USER_ZDOTDIR:-$HOME}/.zshenv\" ] && . \"${USER_ZDOTDIR:-$HOME}/.zshenv\"\n";

/// The temp `.zshrc`: restore `ZDOTDIR` when the user exported one, else UNSET
/// it - a non-exporting user's rc must see the same pristine state a plain
/// terminal gives it, so `${ZDOTDIR:-default}` modular-config idioms fire.
/// Force-setting `ZDOTDIR=$HOME` here killed those configs silently. Source the
/// user rc from `${USER_ZDOTDIR:-$HOME}` (NOT `$ZDOTDIR`, which may now be
/// unset), then eval the snippet LAST so it wins the prompt.
fn zsh_zshrc() -> String {
    format!(
        "if [ -n \"${{USER_ZDOTDIR:-}}\" ]; then ZDOTDIR=\"$USER_ZDOTDIR\"; else unset ZDOTDIR; fi\n\
         [ -f \"${{USER_ZDOTDIR:-$HOME}}/.zshrc\" ] && . \"${{USER_ZDOTDIR:-$HOME}}/.zshrc\"\n\
         {ZSH_SHELL_INIT}"
    )
}

/// The temp bash `--rcfile`: source the user's `~/.bashrc` then the snippet.
fn bash_rcfile_body() -> String {
    format!("[ -f \"$HOME/.bashrc\" ] && . \"$HOME/.bashrc\"\n{BASH_SHELL_INIT}")
}

/// A per-pane temp dir holding the shell-integration rc file(s). Held by the
/// owning `PtyShell` only for cleanup: the rc is read once at shell startup, so
/// it just has to outlive the child's first few ms, which the pane always does.
/// Dropped -> removed when the pane closes / the server exits.
struct ShellRc {
    dir: PathBuf,
}

impl Drop for ShellRc {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// What one keeper socket answered. `Gone`: nothing listens behind it, so no
/// session runs there. `Silent`: something connected or the connect failed for
/// another reason, and no Identify reply came inside the bound, so the keeper
/// may still run its session. Only `Gone` rules a keeper out.
pub enum KeeperProbe {
    Gone,
    Silent,
    Reply(serde_json::Value),
}

pub fn keeper_probe(sock: &std::path::Path) -> KeeperProbe {
    match std::os::unix::net::UnixStream::connect(sock) {
        Ok(stream) => keeper_identify_over(stream).map_or(KeeperProbe::Silent, KeeperProbe::Reply),
        Err(e) if stale_connect(&e) || e.kind() == std::io::ErrorKind::NotFound => {
            KeeperProbe::Gone
        }
        Err(_) => KeeperProbe::Silent,
    }
}

/// One Identify probe over an ALREADY-CONNECTED keeper stream, with the same
/// short timeouts. Shared with `pane keeper list` and the host-wide pane
/// list, which probe sockets they connected themselves.
pub(crate) fn keeper_identify_over(
    mut stream: std::os::unix::net::UnixStream,
) -> Option<serde_json::Value> {
    use std::io::{Read as _, Write as _};
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(750)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(750)));
    stream.write_all(&keeper_frame_identify()).ok()?;
    let mut buf: Vec<u8> = Vec::new();
    let mut read_buf = [0u8; 4096];
    loop {
        loop {
            match keeper_decode(&buf) {
                KeeperRead::NeedMore => break,
                KeeperRead::Frame(tag, payload, used) => {
                    buf.drain(..used);
                    if tag == KEEPER_TAG_IDENTIFY_REPLY {
                        return serde_json::from_slice(&payload).ok();
                    }
                }
            }
        }
        match stream.read(&mut read_buf) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&read_buf[..n]),
        }
    }
}

/// The per-pane shell-integration rc dir: under the private mux dir, 0700,
/// unique per (session, pane id). Shared by the inline pty (`apply_shell_integration`)
/// and the keeper spawn (`keeper_shell_argv`).
pub fn shell_rc_dir(session: &str, pane_id: u64) -> PathBuf {
    crate::proto::mux_dir()
        .join("shell-rc")
        .join(format!("fno-mux-{session}-{pane_id}"))
}

/// Write the rc files for `kind` into a fresh per-pane dir and return it.
/// The caller owns the dir's lifetime: an inline pty wraps it in a
/// [`ShellRc`] (removed with the pane); a keeper shell carries the path in
/// its argv instead and the SERVER cleans it up on pane close, because a
/// keeper child outlives the server that spawned it.
fn write_shell_rc(kind: ShellKind, session: &str, pane_id: u64) -> Option<PathBuf> {
    let dir = shell_rc_dir(session, pane_id);
    let _ = fs::remove_dir_all(&dir);
    crate::proto::ensure_private_dir(&dir).ok()?;
    match kind {
        ShellKind::Zsh => {
            fs::write(dir.join(".zshenv"), ZSH_ZSHENV).ok()?;
            fs::write(dir.join(".zshrc"), zsh_zshrc()).ok()?;
        }
        ShellKind::Bash => {
            fs::write(dir.join("bashrc"), bash_rcfile_body()).ok()?;
        }
    }
    Some(dir)
}

/// The keeper-shell spawn argv for one shell candidate: the same shell
/// integration [`apply_shell_integration`] gives an inline pty, carried as an
/// `env NAME=VALUE` argv prefix (the wrapper shape `run_pane` uses for
/// `FNO_AGENT_SELF`), because the argv runs inside a keeper process the
/// server cannot reach into. bash keeps `--rcfile` as an argv tail - no env
/// var redirects bash's rc the way `ZDOTDIR` does zsh's. `None` when the
/// candidate is not a shell or the knob is off or the rc write failed: the
/// caller falls back to an inline spawn (fail-open, no integration).
pub fn keeper_shell_argv(
    cand: &OsStr,
    session: &str,
    pane_id: u64,
) -> Option<(Vec<String>, PathBuf)> {
    if integration_disabled(std::env::var_os("FNO_MUX_SHELL_INTEGRATION").as_deref()) {
        return None;
    }
    let kind = shell_kind(cand)?;
    let cand_str = cand.to_str()?.to_string();
    let dir = write_shell_rc(kind, session, pane_id)?;
    let mut argv = vec!["env".to_string()];
    if matches!(kind, ShellKind::Zsh) {
        argv.push(format!("ZDOTDIR={}", dir.display()));
        if let Some(z) = std::env::var_os("ZDOTDIR") {
            argv.push(format!("USER_ZDOTDIR={}", z.to_string_lossy()));
        }
    }
    argv.push(cand_str);
    if matches!(kind, ShellKind::Bash) {
        argv.push("--rcfile".to_string());
        argv.push(dir.join("bashrc").to_string_lossy().into_owned());
    }
    Some((argv, dir))
}

/// Inject the OSC 133 snippet into a mux-spawned shell, and ONLY that shell -
/// never the user's global rc. zsh: a temp `ZDOTDIR` whose `.zshenv` /
/// `.zshrc` source the user's real files (`USER_ZDOTDIR`, or `$HOME` when
/// unset) then eval the snippet LAST, so a prompt owner (starship/p10k) runs
/// first and our `B` marker is appended after. bash: a temp `--rcfile` that
/// sources `~/.bashrc` then the snippet. The snippet's `_FNO_OSC133` guard makes
/// a shell that already emits OSC 133 a no-op, and the scanner is
/// emitter-agnostic. Off when `FNO_MUX_SHELL_INTEGRATION=off`; absent reads as
/// on (`mux-panes`). Fail-open: a temp-write error skips integration rather than
/// failing the pane spawn.
///
/// ponytail: a user whose own `.zshenv` sets `ZDOTDIR` defeats the temp-dir hop
/// (zsh then reads their `.zshrc`, not ours) - the same known limit as VS Code's
/// scheme; the manual `fno mux shell-init` eval is the upgrade path there.
fn apply_shell_integration(
    cmd: &mut CommandBuilder,
    program: &OsStr,
    session: &str,
    pane_id: u64,
) -> Option<ShellRc> {
    if integration_disabled(std::env::var_os("FNO_MUX_SHELL_INTEGRATION").as_deref()) {
        return None;
    }
    let kind = shell_kind(program)?;
    // The rc dir lives under the per-user 0700 mux dir, NOT world-writable
    // /tmp: a shell that sources these rc files is an RCE surface, so a
    // predictable path in a shared temp dir (where an attacker could
    // pre-create the dir and swap the rc) is CWE-377. `ensure_private_dir`
    // forces 0700 on both levels, and no other uid can enter the parent, so
    // the per-pane name being predictable is safe. Unique per pane (session
    // + id); a crashed server's leftover of the same name is removed first,
    // never appended to.
    let dir = write_shell_rc(kind, session, pane_id)?;
    let rc = ShellRc { dir };
    match kind {
        ShellKind::Zsh => {
            cmd.env("ZDOTDIR", &rc.dir);
            // Preserve the user's real ZDOTDIR for the temp rc to source; unset
            // -> the in-shell `${USER_ZDOTDIR:-$HOME}` falls back to $HOME.
            if let Some(z) = std::env::var_os("ZDOTDIR") {
                cmd.env("USER_ZDOTDIR", z);
            }
        }
        ShellKind::Bash => {
            let rcfile = rc.dir.join("bashrc");
            cmd.arg("--rcfile");
            cmd.arg(rcfile);
        }
    }
    Some(rc)
}

/// Wire a spawned child's PTY into the mux: drop the slave (only the child
/// holds it), start the reader + writer threads, and hand back the owning
/// [`PtyShell`]. Shared by [`PtyShell::spawn`] and [`PtyShell::spawn_cmd`].
fn wire(
    pair: portable_pty::PtyPair,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    pane_id: u64,
    out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
    exit_tx: tokio::sync::mpsc::Sender<u64>,
    shell_rc: Option<ShellRc>,
) -> Result<LocalPty, PtyError> {
    // Standard pattern: drop the slave so only the child holds it.
    drop(pair.slave);
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| PtyError::Writer(e.to_string()))?;
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| PtyError::Reader(e.to_string()))?;
    let reader_done = Arc::new(AtomicBool::new(false));
    spawn_reader(reader, pane_id, out_tx, exit_tx, Arc::clone(&reader_done))?;
    let input_tx = spawn_writer(writer)?;
    Ok(LocalPty {
        master: pair.master,
        input_tx,
        child: Mutex::new(child),
        exit_note: Mutex::new(None),
        exit_code: Mutex::new(None),
        reader_done,
        _shell_rc: shell_rc,
    })
}

/// The blocking writer thread: bounded channel -> PTY master. Owns the writer
/// so its blocking `write_all`/`flush` never runs on the tokio core loop
/// (gemini high: a full kernel input buffer + a child blocked on output is a
/// deadlock if the core loop does the write). Exits when the channel closes
/// (PtyShell dropped) or a write fails (child gone).
fn spawn_writer(
    mut writer: Box<dyn Write + Send>,
) -> Result<std::sync::mpsc::SyncSender<Vec<u8>>, PtyError> {
    // 256 keystroke-sized chunks of headroom; beyond that the child has
    // stopped reading input for a long while and dropping is the safe answer.
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(256);
    std::thread::Builder::new()
        .name("fno-mux-pty-writer".into())
        .spawn(move || {
            while let Ok(bytes) = rx.recv() {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break; // child/master gone; senders see Disconnected
                }
            }
        })
        .map_err(|e| PtyError::Writer(format!("writer thread spawn failed: {e}")))?;
    Ok(tx)
}

/// The blocking reader thread: PTY master -> the shared pane-tagged channel.
/// Exits on EOF (child gone; macOS reports Ok(0), Linux EIO) or a closed
/// channel, sending the pane id on `exit_tx` either way so the core loop
/// learns WHICH pane's child ended.
fn spawn_reader(
    mut reader: Box<dyn Read + Send>,
    pane_id: u64,
    out_tx: tokio::sync::mpsc::Sender<(u64, PaneChunk)>,
    exit_tx: tokio::sync::mpsc::Sender<u64>,
    reader_done: Arc<AtomicBool>,
) -> Result<(), PtyError> {
    std::thread::Builder::new()
        .name("fno-mux-pty-reader".into())
        .spawn(move || {
            // diagnostics: the first chunk logged from THIS std thread
            // proves the child spoke even when the tokio runtime is wedged.
            let e2e = std::env::var_os("FNO_E2E").is_some();
            let drop_exit = e2e && std::env::var_os("FNO_E2E_DROP_PTY_EXIT").is_some();
            let mut first = true;
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if e2e && std::mem::take(&mut first) {
                            eprintln!("fno mux e2e: pty reader pane {pane_id}: first {n} bytes");
                        }
                        if e2e {
                            let delay_ms = std::env::var("FNO_E2E_PTY_OUTPUT_DELAY_MS")
                                .ok()
                                .and_then(|value| value.parse::<u64>().ok())
                                .unwrap_or(0);
                            if delay_ms > 0 {
                                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                            }
                        }
                        // blocking_send backpressures the reader (and thus the
                        // child) when the core loop lags; never unbounded.
                        if out_tx
                            .blocking_send((pane_id, PaneChunk::Output(buf[..n].to_vec())))
                            .is_err()
                        {
                            break; // consumer gone; nothing to drain for
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        // Linux: EIO when the slave side closes = normal exit.
                        if e.raw_os_error() != Some(libc::EIO) {
                            eprintln!("fno mux: pty read faulted: {e}");
                        }
                        break;
                    }
                }
            }
            reader_done.store(true, Ordering::Release);
            if drop_exit {
                eprintln!("fno mux e2e: deliberately dropped exit for pane {pane_id}");
            } else {
                let _ = exit_tx.blocking_send(pane_id);
            }
        })
        .map_err(|e| PtyError::Reader(format!("reader thread spawn failed: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeper_handshake_preserves_exit_frame_after_output() {
        let path =
            std::env::temp_dir().join(format!("keeper-handshake-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 5];
            stream.read_exact(&mut request).unwrap();
            let mut frames =
                keeper_encode(KEEPER_TAG_IDENTIFY_REPLY, br#"{"v":1,"child_pid":123}"#);
            frames.extend_from_slice(&keeper_encode(KEEPER_TAG_OUTPUT, b"bad flag"));
            frames.extend_from_slice(&keeper_encode(KEEPER_TAG_EXITED, &12i32.to_le_bytes()));
            stream.write_all(&frames).unwrap();
        });
        let Some((stream, _, ring, seed)) =
            keeper_handshake(&path, std::time::Duration::from_millis(100), true).unwrap()
        else {
            panic!("listener did not accept the handshake");
        };
        assert_eq!(ring, b"bad flag");
        let (out_tx, _out_rx) = tokio::sync::mpsc::channel(4);
        let (exit_tx, _exit_rx) = tokio::sync::mpsc::channel(4);
        let keeper = wire_keeper(stream, Some(123), path.clone(), 9, seed, out_tx, exit_tx);
        let pane = PtyShell::Keeper(keeper);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while pane.exit_note().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(pane.exit_note().as_deref(), Some("exit code 12"));
        assert_eq!(pane.exit_code(), Some(12));
        server.join().unwrap();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn adopt_readopts_a_pane_that_prints_without_pause() {
        let path = std::env::temp_dir().join(format!("keeper-busy-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 5];
            stream.read_exact(&mut request).unwrap();
            let reply = keeper_encode(
                KEEPER_TAG_IDENTIFY_REPLY,
                br#"{"v":1,"child_pid":123,"subscriber":true}"#,
            );
            stream.write_all(&reply).unwrap();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(4);
            let mut late_sent = false;
            while std::time::Instant::now() < end {
                let chunk: &[u8] = if !late_sent && go_rx.try_recv().is_ok() {
                    late_sent = true;
                    b"LATE"
                } else {
                    b"."
                };
                if stream
                    .write_all(&keeper_encode(KEEPER_TAG_OUTPUT, chunk))
                    .is_err()
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
        let (out_tx, mut out_rx) = tokio::sync::mpsc::channel(4096);
        let (exit_tx, _exit_rx) = tokio::sync::mpsc::channel(4);
        let started = std::time::Instant::now();
        let adopted = adopt_keeper_socket(&path, 9, out_tx, exit_tx).unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_millis(1500),
            "drain held the adoption for {:?}",
            started.elapsed()
        );
        let KeeperAdopt::Adopted(a) = adopted else {
            panic!("a busy pane must be adopted");
        };
        assert!(!a.ring.is_empty());
        go_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut late = false;
        while !late && std::time::Instant::now() < deadline {
            while let Ok((_, chunk)) = out_rx.try_recv() {
                if matches!(chunk, PaneChunk::Output(b) if b == b"LATE") {
                    late = true;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(late, "a byte sent after the drain must reach out_tx");
        drop(a);
        server.join().unwrap();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn keeper_exit_frame_retains_child_exit_code() {
        let (mut peer, stream) = std::os::unix::net::UnixStream::pair().unwrap();
        let keeper = KeeperPty::for_test(stream, None);
        peer.write_all(&keeper_encode(KEEPER_TAG_EXITED, &2i32.to_le_bytes()))
            .unwrap();
        let pane = PtyShell::Keeper(keeper);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while pane.exit_note().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(pane.exit_note().as_deref(), Some("exit code 2"));
        assert_eq!(pane.exit_code(), Some(2));
    }

    #[test]
    fn lost_keeper_socket_reads_exited_with_no_exit_code() {
        // The socket dies with no `KEEPER_TAG_EXITED` frame - a lost keeper,
        // never a finished child. `exit_code()` must stay `None` so the wait
        // path reports `Unknown`, never a default `Success`.
        let (peer, stream) = std::os::unix::net::UnixStream::pair().unwrap();
        let keeper = KeeperPty::for_test(stream, None);
        drop(peer);
        let pane = PtyShell::Keeper(keeper);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while pane.is_child_alive() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            !pane.is_child_alive(),
            "the dropped socket must read as exited"
        );
        assert_eq!(pane.exit_note(), None);
        assert_eq!(pane.exit_code(), None);
    }

    #[test]
    fn local_pty_exit_code_distinguishes_success_from_failure() {
        // The LocalPty fallback path (no keeper): the raw code behind
        // `exit_note`, cached at the same `is_child_alive` call.
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let (exit_tx, _exit_rx) = tokio::sync::mpsc::channel(4);
        let ok = PtyShell::spawn_cmd(
            &[
                "/bin/sh".to_string(),
                "-c".to_string(),
                "exit 0".to_string(),
            ],
            24,
            80,
            None,
            "main",
            0,
            tx,
            exit_tx,
        )
        .expect("a real shell must spawn");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while ok.is_child_alive() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(ok.exit_code(), Some(0));

        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let (exit_tx, _exit_rx) = tokio::sync::mpsc::channel(4);
        let failed = PtyShell::spawn_cmd(
            &[
                "/bin/sh".to_string(),
                "-c".to_string(),
                "exit 7".to_string(),
            ],
            24,
            80,
            None,
            "main",
            1,
            tx,
            exit_tx,
        )
        .expect("a real shell must spawn");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while failed.is_child_alive() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(failed.exit_code(), Some(7));
    }

    #[test]
    fn keeper_shape_rows() {
        // AC7: under cfg(test) the builder stamps the owner identity the
        // worker watchdog reads, so the keeper reaps when the test process
        // exits. No keeper binary is needed to assert the command shape.
        let cmd = keeper_command(
            &fno_proto::lane::LaneLaunch::for_image(
                std::path::PathBuf::from("fno"),
                fno_proto::lane::Lane::Worker,
            ),
            std::path::Path::new("/tmp/keeper-command-test.sock"),
            "test",
            7,
            24,
            80,
            None,
            &["/bin/cat".to_string()],
            &[],
        );
        let envs: std::collections::HashMap<String, String> = cmd
            .get_envs()
            .filter_map(|(k, v)| {
                v.map(|v| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
            })
            .collect();
        assert_eq!(
            envs.get("FNO_TEST_OWNER_PID").map(String::as_str),
            Some(std::process::id().to_string()).as_deref(),
        );
        assert!(
            envs.contains_key("FNO_TEST_OWNER_BIRTH"),
            "the birth token rides beside the pid"
        );

        assert_eq!(
            shell_candidates(Some(OsStr::new("/bin/zsh"))),
            vec![OsString::from("/bin/zsh"), OsString::from("/bin/sh")]
        );
        assert_eq!(shell_candidates(None), vec![OsString::from("/bin/sh")]);
        assert_eq!(
            shell_candidates(Some(OsStr::new(""))),
            vec![OsString::from("/bin/sh")]
        );
        assert_eq!(
            shell_candidates(Some(OsStr::new("  "))),
            vec![OsString::from("/bin/sh")]
        );
        // No duplicate when $SHELL already is /bin/sh.
        assert_eq!(
            shell_candidates(Some(OsStr::new("/bin/sh"))),
            vec![OsString::from("/bin/sh")]
        );

        // A prefix match would let session `work` adopt session `work-2`'s
        // live keeper panes at startup.
        assert_eq!(pane_key_of("work-771", "work"), Some(771));
        assert_eq!(pane_key_of("work-2-771", "work-2"), Some(771));
        assert_eq!(pane_key_of("work-2-771", "work"), None);
        assert_eq!(pane_key_of("work", "work"), None, "no pane key, not ours");
        assert_eq!(pane_key_of("work-", "work"), None, "empty pane key");
        assert_eq!(pane_key_of("work-abc", "work"), None, "non-numeric key");
    }

    /// Kills and reaps a spawned pane on every exit path, panic and
    /// early-return included. The echo-probe tests used to drop the
    /// `PtyShell` un-killed on their success return: the shell child died
    /// against the closed pty and sat unreaped, a zombie of this test
    /// binary, for the rest of the run.
    struct ShellGuard(PtyShell);

    impl Drop for ShellGuard {
        fn drop(&mut self) {
            self.0.kill();
        }
    }
    use std::os::fd::AsRawFd;

    /// Serializes every test in this module that reaches `open_pty`. The
    /// wedge cooldown itself is thread-local (see `LAST_OPENPTY_TIMEOUT`
    /// above), so it can't leak between tests on different threads; what
    /// this gate protects is `FNO_MUX_OPENPTY_TIMEOUT_MS`, a process-wide
    /// env var with no thread-local equivalent - two wedge tests setting it
    /// concurrently would race (see `PtyTestGuard` below). Poison recovered
    /// rather than propagated, matching `fork_guard`.
    // tokio::sync::Mutex, not std::sync::Mutex: the `#[tokio::test]` spawn
    // tests hold this guard across an `.await`, which clippy's
    // `await_holding_lock` correctly refuses for a std lock (it can deadlock
    // an executor). `blocking_lock` below is the sync `#[test]` fns' way in -
    // it panics only inside an async context, and these tests have none.
    static PTY_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// A pane must STATE its color capability, never inherit it.
    ///
    /// The regression this pins: `CommandBuilder::new` seeds from the server
    /// process's own `std::env::vars_os()`, so a detached `fno --server`
    /// reparented to init hands every pane whatever env its launch context
    /// had, for the life of that server. A server started without `COLORTERM`
    /// rendered every hosted TUI monochrome while `TERM` still advertised 256
    /// colors - half a capability, asserted.
    ///
    /// Asserts the VALUES, not merely that the keys exist. `TERM` set and
    /// `COLORTERM` missing IS the broken state, so a test checking only
    /// `is_some()` on each would have passed throughout the bug.
    ///
    /// The sentinel is load-bearing and this test is worthless without it.
    /// `CommandBuilder::new` seeds from `std::env::vars_os()`, so a plain
    /// `get_env("COLORTERM") == "truecolor"` assertion reads the value this
    /// TEST PROCESS inherited from the developer's terminal and passes
    /// whether or not the code under test sets anything. Verified: with
    /// `cmd.env("COLORTERM", ...)` deleted, that naive form still passed.
    /// Poisoning the parent env with a value the code must OVERRIDE is what
    /// separates "stated by base_command" from "inherited from whoever ran
    /// the test" - the exact distinction the shipped bug turned on.
    /// A pane must CLEAR `NO_COLOR`, not merely state the two positives.
    ///
    /// `NO_COLOR` outranks `TERM` and `COLORTERM`: a pane carrying all three
    /// renders monochrome anyway, which is why stating the positives alone
    /// left the reported bug alive. It arrives by inheritance, and the usual
    /// source is an agent shell that exports it - a server an agent restarts
    /// is detached at PPID 1 and hands `NO_COLOR=1` to every pane for life.
    ///
    /// The sentinel here is the parent's own `NO_COLOR=1`. Without setting it
    /// first, a machine whose developer has no `NO_COLOR` passes this test
    /// with `env_remove` deleted, because there was nothing to remove.
    #[test]
    fn pane_env_clears_inherited_no_color() {
        let _gate = PTY_GATE.blocking_lock();
        let restore = std::env::var_os("NO_COLOR");
        std::env::set_var("NO_COLOR", "1");

        let cmd = base_command(OsStr::new("/bin/sh"), None, "main", 7);
        let no_color = cmd.get_env("NO_COLOR").map(|v| v.to_owned());

        match restore {
            Some(v) => std::env::set_var("NO_COLOR", v),
            None => std::env::remove_var("NO_COLOR"),
        }

        assert_eq!(
            no_color, None,
            "a pane must CLEAR an inherited NO_COLOR; it outranks TERM and \
             COLORTERM, so a pane that carries it renders monochrome even \
             with both positives stated"
        );
    }

    /// A pane child is a session, not a hook: an inherited FNO_HOOK_CONTEXT
    /// would bar every session in it from joining fno.
    #[test]
    fn pane_env_clears_inherited_hook_context() {
        let _gate = PTY_GATE.blocking_lock();
        let restore = std::env::var_os("FNO_HOOK_CONTEXT");
        std::env::set_var("FNO_HOOK_CONTEXT", "1");

        let cmd = base_command(OsStr::new("/bin/sh"), None, "main", 7);
        let hook_context = cmd.get_env("FNO_HOOK_CONTEXT").map(|v| v.to_owned());

        match restore {
            Some(v) => std::env::set_var("FNO_HOOK_CONTEXT", v),
            None => std::env::remove_var("FNO_HOOK_CONTEXT"),
        }
        assert_eq!(hook_context, None, "a pane must clear FNO_HOOK_CONTEXT");
    }

    /// The pane carries its pinned claude theme so a claude typed by hand in
    /// the pane lands themed (the shell-init wrapper reads the var) - the
    /// same value the spawn path wraps onto worker argv. A branded theme
    /// pins; an unbranded one must not.
    #[test]
    fn pane_env_carries_the_pinned_claude_theme() {
        let home = std::env::temp_dir().join(format!("fno-test-theme-{}", std::process::id()));
        let cfg = home.join(".fno");
        std::fs::create_dir_all(&cfg).expect("scratch config dir");
        std::fs::write(
            cfg.join("config.toml"),
            "[mux]\ntheme = \"footnote-superscript\"\n",
        )
        .expect("write config");

        let cmd = base_command(OsStr::new("/bin/sh"), Some(&home), "main", 7);
        let pinned = cmd.get_env("FNO_CLAUDE_THEME").map(|v| v.to_owned());
        assert_eq!(
            pinned.as_deref(),
            Some(OsStr::new("custom:fno:footnote-superscript")),
            "a branded theme pins FNO_CLAUDE_THEME on the pane env"
        );

        std::fs::write(cfg.join("config.toml"), "[mux]\ntheme = \"terminal\"\n")
            .expect("rewrite config");
        let cmd = base_command(OsStr::new("/bin/sh"), Some(&home), "main", 8);
        let pinned = cmd.get_env("FNO_CLAUDE_THEME").map(|v| v.to_owned());
        assert_eq!(
            pinned, None,
            "an unbranded theme must not pin a claude theme"
        );

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn pane_env_states_both_color_signals() {
        // Serialized: `set_var`/`remove_var` are process-wide, and this is the
        // same hazard PTY_GATE already exists to serialize.
        let _gate = PTY_GATE.blocking_lock();
        let restore = std::env::var_os("COLORTERM");
        std::env::set_var("COLORTERM", "fno-test-sentinel-must-be-overridden");

        let cmd = base_command(OsStr::new("/bin/sh"), None, "main", 7);
        let term = cmd.get_env("TERM").map(|v| v.to_owned());
        let colorterm = cmd.get_env("COLORTERM").map(|v| v.to_owned());

        // Restore before asserting so a failure cannot leak the sentinel into
        // every test that runs after this one.
        match restore {
            Some(v) => std::env::set_var("COLORTERM", v),
            None => std::env::remove_var("COLORTERM"),
        }

        assert_eq!(
            term.as_deref(),
            Some(OsStr::new("xterm-256color")),
            "a pane must state TERM"
        );
        assert_eq!(
            colorterm.as_deref(),
            Some(OsStr::new("truecolor")),
            "a pane must STATE COLORTERM and override the parent's value; \
             inheriting it leaves a hosted TUI monochrome whenever the \
             detached server was launched without one"
        );
    }

    /// Reset the globals a wedge test can leave dirty: the cooldown Instant,
    /// the hang-injection thread-local a worker thread may have carried over
    /// from an earlier test, and the monotonic give-up counter
    /// (`TOTAL_TIMEOUTS`). Zeroing the counter here can under-count a
    /// genuinely concurrent probe from another test running at this exact
    /// instant, which only weakens the cap momentarily - never a spurious
    /// refusal - so that's an acceptable trade for keeping this crate's
    /// wedge tests from permanently eating into the cap themselves.
    fn reset_pty_test_globals() {
        clear_wedge_cooldown();
        set_hang_injection(std::time::Duration::ZERO);
        TOTAL_TIMEOUTS.with(|c| c.set(0));
        // Also covers FNO_MUX_OPENPTY_TIMEOUT_MS: a test that sets it and
        // then panics before its own remove_var would otherwise leave every
        // later open_pty call in the process reading a 50-200ms deadline
        // instead of the 5s default, failing unrelated tests under load.
        // The Drop side of this (see PtyTestGuard) makes that panic-safe.
        std::env::remove_var("FNO_MUX_OPENPTY_TIMEOUT_MS");
    }

    /// A held `PTY_GATE` guard that also resets the wedge globals on drop,
    /// not just on acquire.
    ///
    /// `LAST_OPENPTY_TIMEOUT` and `TOTAL_TIMEOUTS` are thread-local (see
    /// their own doc comments), so a wedge test running on its own `cargo
    /// test` worker thread cannot leak either into a concurrently-running
    /// `server::tests` case on another thread - that class of cross-test
    /// pollution is closed by construction, not by this gate. What the gate
    /// still serializes is `FNO_MUX_OPENPTY_TIMEOUT_MS`: `std::env::set_var`
    /// has no thread-local equivalent, so two wedge tests setting it to
    /// different values concurrently would race, and the reset-on-drop here
    /// (not just on acquire) makes that panic-safe - a wedge test that
    /// panics mid-body still clears its override instead of leaving a
    /// 50-200ms deadline for whichever test runs on this same thread next.
    struct PtyTestGuard(#[allow(dead_code)] tokio::sync::MutexGuard<'static, ()>);

    impl Drop for PtyTestGuard {
        fn drop(&mut self) {
            reset_pty_test_globals();
        }
    }

    /// Gate for the plain `#[test]` fns in this module.
    fn pty_gate() -> PtyTestGuard {
        let guard = PTY_GATE.blocking_lock();
        reset_pty_test_globals();
        PtyTestGuard(guard)
    }

    /// Gate for the `#[tokio::test]` fns, which need to hold it across an
    /// `.await`.
    async fn pty_gate_async() -> PtyTestGuard {
        let guard = PTY_GATE.lock().await;
        reset_pty_test_globals();
        PtyTestGuard(guard)
    }

    #[test]
    fn keeper_argv_rows() {
        let Some((argv, dir)) = keeper_shell_argv(OsStr::new("/bin/zsh"), "sess", 7) else {
            panic!("zsh candidate must produce a keeper argv");
        };
        assert_eq!(argv[0], "env");
        let z = argv
            .iter()
            .find(|a| a.starts_with("ZDOTDIR="))
            .expect("zsh argv carries a ZDOTDIR prefix");
        assert_eq!(
            z,
            &format!("ZDOTDIR={}", dir.display()),
            "ZDOTDIR prefix names the written rc dir: {argv:?}"
        );
        assert_eq!(
            std::path::Path::new(argv.last().unwrap()).file_name(),
            Some(std::ffi::OsStr::new("zsh")),
            "the shell itself is the command: {argv:?}"
        );
        assert!(dir.join(".zshenv").exists(), "the rc dir carries .zshenv");
        assert!(dir.join(".zshrc").exists(), "the rc dir carries .zshrc");
        let _ = std::fs::remove_dir_all(&dir);

        let Some((argv, dir)) = keeper_shell_argv(OsStr::new("/bin/bash"), "sess", 8) else {
            panic!("bash candidate must produce a keeper argv");
        };
        let rcfile = argv
            .iter()
            .position(|a| a == "--rcfile")
            .map(|i| argv[i + 1].clone())
            .expect("bash argv names its rcfile");
        assert!(
            std::path::Path::new(&rcfile).exists(),
            "the rcfile exists: {rcfile}"
        );
        let _ = std::fs::remove_dir_all(&dir);

        assert!(keeper_shell_argv(OsStr::new("/usr/bin/htop"), "sess", 9).is_none());
    }
    #[test]
    fn fd_ceiling_rows() {
        let marker = std::fs::File::open("/dev/null").unwrap();
        let marker_fd = marker.as_raw_fd();
        let count = count_open_fds(marker_fd as libc::rlim_t + 1);
        assert!(count > 0);
        // The scan observes the marker without consuming or replacing it.
        assert_ne!(unsafe { libc::fcntl(marker_fd, libc::F_GETFD) }, -1);

        assert!(is_fd_ceiling(
            "failed to openpty: Os { code: 24, kind: Uncategorized, message: Too many open files }"
        ));
        assert!(is_fd_ceiling(
            "failed to openpty: Os { code: 24, kind: Uncategorized }"
        ));
        assert!(!is_fd_ceiling(
            "failed to openpty: Os { code: 2, kind: NotFound, message: No such file or directory }"
        ));

        let message = PtyError::OpenPtyFdLimit {
            open: 255,
            limit: 256,
            detail: "Too many open files".into(),
        }
        .to_string();
        assert!(message.contains("255 of 256"), "{message}");
        assert!(message.contains("setrlimit"), "{message}");
        assert!(message.contains("open-file ceiling"), "{message}");
    }

    #[test]
    fn shell_integration_rows() {
        // basename maps zsh/bash (bare or full-path); everything else is a
        // non-shell argv that passes through un-wrapped.
        assert!(matches!(
            shell_kind(OsStr::new("zsh")),
            Some(ShellKind::Zsh)
        ));
        assert!(matches!(
            shell_kind(OsStr::new("/bin/zsh")),
            Some(ShellKind::Zsh)
        ));
        assert!(matches!(
            shell_kind(OsStr::new("/usr/local/bin/bash")),
            Some(ShellKind::Bash)
        ));
        assert!(shell_kind(OsStr::new("claude")).is_none());
        assert!(shell_kind(OsStr::new("/usr/bin/nvim")).is_none());
        assert!(shell_kind(OsStr::new("fish")).is_none());

        // Only the literal "off" disables; absent / mux-panes / garbage read on.
        assert!(integration_disabled(Some(OsStr::new("off"))));
        assert!(!integration_disabled(None));
        assert!(!integration_disabled(Some(OsStr::new("mux-panes"))));
        assert!(!integration_disabled(Some(OsStr::new(""))));
        assert!(!integration_disabled(Some(OsStr::new("on"))));

        // zsh: restore-or-unset ZDOTDIR, source the user's .zshrc from
        // ${USER_ZDOTDIR:-$HOME} (not $ZDOTDIR, which may be unset), snippet LAST.
        let zshrc = zsh_zshrc();
        assert!(zshrc.starts_with("if [ -n \"${USER_ZDOTDIR:-}\" ]; then ZDOTDIR=\"$USER_ZDOTDIR\"; else unset ZDOTDIR; fi"));
        assert!(zshrc.contains(". \"${USER_ZDOTDIR:-$HOME}/.zshrc\""));
        assert!(zshrc.contains("_FNO_OSC133"));
        assert!(zshrc.trim_end().ends_with(ZSH_SHELL_INIT.trim_end()));
        // .zshenv must NOT restore ZDOTDIR (keeps zsh reading our .zshrc next).
        assert!(!ZSH_ZSHENV.contains("ZDOTDIR="));
        assert!(ZSH_ZSHENV.contains(".zshenv"));
        // bash: source the user's ~/.bashrc then the snippet.
        let bashrc = bash_rcfile_body();
        assert!(bashrc.contains("$HOME/.bashrc"));
        assert!(bashrc.contains("_FNO_OSC133"));
    }

    /// Write a per-pane mux-hop ZDOTDIR (mirrors `apply_shell_integration`) and
    /// return its path. Caller removes it.
    #[cfg(test)]
    fn write_hop_zdotdir(tag: &str) -> PathBuf {
        let hop = std::env::temp_dir().join(format!("fno-test-hop-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&hop);
        fs::create_dir_all(&hop).unwrap();
        fs::write(hop.join(".zshenv"), ZSH_ZSHENV).unwrap();
        fs::write(hop.join(".zshrc"), zsh_zshrc()).unwrap();
        hop
    }

    #[cfg(test)]
    fn have_zsh() -> bool {
        std::process::Command::new("zsh")
            .arg("--version")
            .output_bounded(LOCAL_SECS)
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn zsh_hop_rows() {
        // Regression guard: a non-exporting user (no ZDOTDIR in env) must
        // see ZDOTDIR *unset* when their own .zshrc runs, so a modular
        // ${ZDOTDIR:-$HOME/.config/zsh} idiom resolves to the user default and
        // their config loads - byte-identical to a plain terminal. The old hop
        // force-set ZDOTDIR=$HOME first, silently killing the whole config.
        if !have_zsh() {
            eprintln!("skipping zsh_hop_preserves_user_default_zdotdir: zsh absent");
            return;
        }
        let hop = write_hop_zdotdir("default");
        let home = std::env::temp_dir().join(format!("fno-test-home-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join(".config/zsh")).unwrap();
        fs::write(
            home.join(".zshrc"),
            "ZDOTDIR=\"${ZDOTDIR:-$HOME/.config/zsh}\"\n\
             [ -r \"$ZDOTDIR/aliases.zsh\" ] && source \"$ZDOTDIR/aliases.zsh\"\n",
        )
        .unwrap();
        fs::write(
            home.join(".config/zsh/aliases.zsh"),
            "alias fno_marker='ok'\n",
        )
        .unwrap();

        let out = std::process::Command::new("zsh")
            .arg("-ic")
            .arg("alias fno_marker; typeset -f _fno_osc133_precmd >/dev/null && echo PRECMD_OK; echo ZD=$ZDOTDIR")
            .env_remove("USER_ZDOTDIR") // non-exporting user: the hop leaves USER_ZDOTDIR unset
            .env("ZDOTDIR", &hop)
            .env("HOME", &home)
            .output_bounded(LOCAL_SECS)
            .expect("spawn zsh");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let _ = fs::remove_dir_all(&hop);
        let _ = fs::remove_dir_all(&home);

        // AC1-HP: the alias loaded (the:- default fired) and ZDOTDIR ended at the user default.
        assert!(
            stdout.contains("fno_marker=ok"),
            "alias missing (ZDOTDIR clobbered): {stdout}"
        );
        assert!(
            stdout.contains(&format!("ZD={}/.config/zsh", home.display())),
            "ZDOTDIR not the user default: {stdout}"
        );
        // AC2-HP: OSC 133 hooks installed - the snippet ran last, not skipped by the fix.
        assert!(
            stdout.contains("PRECMD_OK"),
            "OSC 133 precmd hook missing: {stdout}"
        );

        // AC1-EDGE: a $HOME with no .zshrc opens a working bare zsh with OSC 133
        // installed and prints no rc error.
        if !have_zsh() {
            eprintln!("skipping zsh_hop_no_user_rc: zsh absent");
            return;
        }
        let hop = write_hop_zdotdir("norc");
        let home = std::env::temp_dir().join(format!("fno-test-home-norc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap(); // no .zshrc, no .zshenv

        let out = std::process::Command::new("zsh")
            .arg("-ic")
            .arg("typeset -f _fno_osc133_precmd >/dev/null && echo PRECMD_OK")
            .env_remove("USER_ZDOTDIR")
            .env("ZDOTDIR", &hop)
            .env("HOME", &home)
            .output_bounded(LOCAL_SECS)
            .expect("spawn zsh");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let _ = fs::remove_dir_all(&hop);
        let _ = fs::remove_dir_all(&home);

        assert!(
            stdout.contains("PRECMD_OK"),
            "OSC 133 hook missing on bare shell: {stdout}"
        );
        assert!(
            stderr.is_empty(),
            "temp rc printed an error on the no-user-rc path: {stderr}"
        );
    }
    #[tokio::test]
    async fn server_spine_pane_env_carries_session_and_pane_id() {
        // 4a-G2: FNO_PANE joins FNO_SESSION in every pane child env, so a
        // hosted agent can name its own pane and an in-pane spawn inherits
        // the session. FNO_PANE_EPOCH rides along, non-empty, so the
        // turn-marker hook's ancestry-verdict pins have a per-spawn
        // freshness key.
        let _gate = pty_gate_async().await;
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let (exit_tx, _exit_rx) = tokio::sync::mpsc::channel(4);
        let shell = ShellGuard(
            PtyShell::spawn(
                &shell_candidates(Some(OsStr::new("/bin/sh"))),
                24,
                80,
                None,
                "envtest",
                31,
                tx,
                exit_tx,
            )
            .expect("spawns"),
        );
        // A non-empty epoch prints as `epoch-<digits>-epochend`; an unset one
        // would collapse to `epoch--epochend`, which the assertion rejects.
        shell
            .0
            .write_input(
                b"echo mark-$FNO_SERVER-$FNO_SESSION-$FNO_PANE-end epoch-$FNO_PANE_EPOCH-epochend\r",
            )
            .unwrap();
        let mut seen = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv()).await {
                Ok(Some((_, PaneChunk::Output(chunk)))) => {
                    seen.extend_from_slice(&chunk);
                    let text = String::from_utf8_lossy(&seen);
                    if text.contains("mark-envtest-envtest-31-end") && text.contains("-epochend") {
                        assert!(
                            !text.contains("epoch--epochend"),
                            "FNO_PANE_EPOCH must be non-empty: {text:?}"
                        );
                        return;
                    }
                }
                Ok(Some((_, PaneChunk::Resized(..)))) => {}
                Ok(None) => break,
                Err(_) => {}
            }
        }
        panic!(
            "pane env vars never echoed: {:?}",
            String::from_utf8_lossy(&seen)
        );
    }

    #[test]
    fn server_spine_all_candidates_unspawnable_is_a_clear_error() {
        let _gate = pty_gate();
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let (exit_tx, _exit_rx) = tokio::sync::mpsc::channel(4);
        let err = PtyShell::spawn(
            &["/nonexistent/a".into(), "/nonexistent/b".into()],
            24,
            80,
            None,
            "main",
            0,
            tx,
            exit_tx,
        )
        .err()
        .expect("must fail");
        let msg = err.to_string();
        assert!(msg.contains("/nonexistent/a"), "{msg}");
        assert!(msg.contains("/nonexistent/b"), "{msg}");
    }

    #[test]
    fn open_pty_times_out_instead_of_blocking() {
        let _gate = pty_gate();
        std::env::set_var("FNO_MUX_OPENPTY_TIMEOUT_MS", "200");
        set_hang_injection(std::time::Duration::from_secs(60));
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let (exit_tx, _exit_rx) = tokio::sync::mpsc::channel(4);
        let start = std::time::Instant::now();
        let err = PtyShell::spawn(
            &shell_candidates(Some(OsStr::new("/bin/sh"))),
            24,
            80,
            None,
            "main",
            0,
            tx,
            exit_tx,
        )
        .err()
        .expect("a wedged openpty must refuse the pane");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(1),
            "must not block past the deadline: {:?}",
            start.elapsed()
        );
        let msg = err.to_string();
        assert!(msg.contains("openpty"), "{msg}");
        assert!(msg.contains("ls /dev"), "{msg}");

        // The explicit-argv road carries the same deadline and message (the
        // argv-path test it replaces was the same contract on a second road).
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let (exit_tx, _exit_rx) = tokio::sync::mpsc::channel(4);
        let start = std::time::Instant::now();
        let err = PtyShell::spawn_cmd(
            &["/bin/sh".to_string()],
            24,
            80,
            None,
            "main",
            0,
            tx,
            exit_tx,
        )
        .err()
        .expect("a wedged openpty must refuse spawn_cmd too");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(1),
            "must not block past the deadline: {:?}",
            start.elapsed()
        );
        let msg = err.to_string();
        assert!(msg.contains("openpty"), "{msg}");
        assert!(msg.contains("ls /dev"), "{msg}");
    }
}
