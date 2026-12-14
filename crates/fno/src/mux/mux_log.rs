//! Bounded records for mux failures, shared by the client and server.
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const CAP: u64 = 2 * 1024 * 1024;
const REPEAT_WINDOW: Duration = Duration::from_secs(60);
static LOGS: OnceLock<Mutex<HashMap<PathBuf, Record>>> = OnceLock::new();
static SERVER: OnceLock<PathBuf> = OnceLock::new();

struct Record {
    level: String,
    message: String,
    since: Instant,
    repeats: u64,
}

fn logs() -> &'static Mutex<HashMap<PathBuf, Record>> {
    LOGS.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("mux-log".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_secs(1));
                if let Some(logs) = LOGS.get() {
                    if let Ok(mut logs) = logs.lock() {
                        for (path, record) in logs.iter_mut() {
                            if record.since.elapsed() >= REPEAT_WINDOW {
                                record.flush(path);
                            }
                        }
                    }
                }
            });
        Mutex::new(HashMap::new())
    })
}

impl Record {
    fn flush(&mut self, path: &Path) {
        if self.repeats > 0 {
            let _ = write_record(
                path,
                &self.level,
                &format!("repeated {} times", self.repeats),
            );
            self.repeats = 0;
        }
        self.since = Instant::now();
    }
}

/// Server breadcrumbs share the writer and its timestamps, gated off in production.
pub(crate) fn server_breadcrumb(msg: std::fmt::Arguments<'_>) {
    static ON: OnceLock<bool> = OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("FNO_E2E").is_some()) {
        server(
            "info",
            &format!("fno mux e2e[pid {}]: {msg}", std::process::id()),
        );
    }
}

pub fn client_path() -> PathBuf {
    crate::proto::mux_dir().join("client.log")
}

pub fn client(level: &str, message: &str) {
    append(&client_path(), level, message);
}

pub fn server(level: &str, message: &str) {
    if let Some(path) = SERVER.get() {
        append(path, level, message);
    } else {
        let _ = writeln!(
            std::io::stderr(),
            "{} {level} {message}",
            chrono::Utc::now().to_rfc3339()
        );
    }
}

pub fn server_init(path: &Path) -> std::io::Result<()> {
    let file = open_capped(path)?;
    let _ = SERVER.set(path.to_owned());
    redirect_stderr(path, &file)?;
    drop(file);
    // The pump is asynchronous: a panic that ends the process could outrun it.
    let (log, previous) = (path.to_owned(), std::panic::take_hook());
    std::panic::set_hook(Box::new(move |info| {
        write_record(&log, "panic", &info.to_string()).ok();
        previous(info);
    }));
    crate::debug_log::note_startup(
        &crate::setup::state_layout::home_of(&home_dir().join(".fno"), "logs").join("debug.log"),
        "fno mux",
        &format!("server start pid {}", std::process::id()),
    );
    Ok(())
}

/// The server log as a child's stderr, for a child that must outlive the
/// server and so cannot hold the stderr pipe. None before `server_init`.
pub(crate) fn server_log_stdio() -> Option<std::process::Stdio> {
    open_capped(SERVER.get()?)
        .ok()
        .map(std::process::Stdio::from)
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Point fd 2 at a pipe a thread drains through `write_record`, so raw stderr
/// (`eprintln!`, panics, children that inherit fd 2) rotates at the cap like
/// every other record. If the pipe cannot be made, fd 2 falls back to the log
/// file itself: unbounded, but never lost.
fn redirect_stderr(path: &Path, file: &File) -> std::io::Result<()> {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` is a writable array of two c_ints, as pipe(2) requires.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
        // SAFETY: `file` is an open fd for the whole call; fd 2 is ours to replace.
        if unsafe { libc::dup2(file.as_raw_fd(), 2) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        return Ok(());
    }
    // SAFETY: pipe(2) just returned these two fds and nothing else owns them.
    let (read, write) = unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) };
    for fd in fds {
        // SAFETY: `fd` is an open pipe end owned by `read` or `write` above.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    let path = path.to_owned();
    // Start the reader before fd 2 points at the pipe: a pipe nobody drains
    // blocks the first writer once full, or fails it with EPIPE.
    std::thread::Builder::new()
        .name("mux-stderr".into())
        .spawn(move || {
            block_termination_signals();
            pump_stderr(read, &path)
        })?;
    // SAFETY: `write` is an open pipe end for the whole call; fd 2 is ours to replace.
    if unsafe { libc::dup2(write.as_raw_fd(), 2) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// The server's `sigwait` thread is the only one meant to consume SIGTERM and
/// SIGINT, and it blocks them for threads created after it. This pump starts
/// earlier, so it blocks them itself: left open, a SIGTERM delivered here kills
/// the process by default action and skips the pane teardown.
fn block_termination_signals() {
    // SAFETY: `set` is initialised by sigemptyset before sigaddset and
    // pthread_sigmask read it; all three only touch this thread's own mask.
    unsafe {
        let mut set = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

fn pump_stderr(mut pipe: impl Read, path: &Path) {
    let mut chunk = [0u8; 8192];
    let mut line = Vec::new();
    let emit = |line: &mut Vec<u8>| {
        if !line.is_empty() {
            write_record(path, "stderr", &String::from_utf8_lossy(line)).ok();
            line.clear();
        }
    };
    loop {
        let n = match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for &byte in chunk.iter().take(n) {
            if byte == b'\n' {
                emit(&mut line);
            } else {
                line.push(byte);
                if line.len() >= 16_384 {
                    emit(&mut line);
                }
            }
        }
    }
    emit(&mut line);
}

pub fn append(path: &Path, level: &str, message: &str) {
    let Ok(mut logs) = logs().lock() else { return };
    if let Some(previous) = logs.get_mut(path) {
        if previous.level == level
            && previous.message == message
            && previous.since.elapsed() < REPEAT_WINDOW
        {
            previous.repeats = previous.repeats.saturating_add(1);
            return;
        }
        previous.flush(path);
    }
    if write_record(path, level, message).is_ok() {
        logs.insert(
            path.to_owned(),
            Record {
                level: level.into(),
                message: message.into(),
                since: Instant::now(),
                repeats: 0,
            },
        );
    }
}

pub fn flush(path: &Path) {
    if let Some(mut logs) = LOGS.get().and_then(|logs| logs.lock().ok()) {
        if let Some(record) = logs.get_mut(path) {
            record.flush(path);
        }
    }
}

struct FileLock(File);
impl Drop for FileLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn lock_for(path: &Path) -> std::io::Result<FileLock> {
    let lock_path = path.with_file_name(format!(
        "{}.lock",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let lock = FileLock(
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(lock_path)?,
    );
    if unsafe { libc::flock(lock.0.as_raw_fd(), libc::LOCK_EX) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(lock)
}

fn rotated_path(path: &Path) -> PathBuf {
    path.with_file_name(format!(
        "{}.1",
        path.file_name().unwrap_or_default().to_string_lossy()
    ))
}

/// Open `path` for appending under the shared lock, first rotating a log
/// already at the cap. The server spawn path and `server_init` use this, so a
/// log a previous server filled never becomes the new server's stderr.
pub(crate) fn open_capped(path: &Path) -> std::io::Result<File> {
    let _lock = lock_for(path)?;
    if std::fs::metadata(path).is_ok_and(|m| m.len() >= CAP) {
        std::fs::rename(path, rotated_path(path))?;
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

fn write_record(path: &Path, level: &str, message: &str) -> std::io::Result<()> {
    let _lock = lock_for(path)?;
    // Reopen under the shared lock: another client may have rotated this path.
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    let timestamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    for text in message
        .lines()
        .chain(if message.is_empty() { Some("") } else { None })
    {
        let text: String = text.chars().take(16_384).collect();
        let line = format!("{timestamp} {level} {text}\n");
        if file.metadata()?.len() + line.len() as u64 >= CAP {
            std::fs::rename(path, rotated_path(path))?;
            file = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(path)?;
        }
        file.write_all(line.as_bytes())?;
    }
    Ok(())
}

pub fn tail(path: &Path, lines: usize) -> String {
    flush(path);
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let Ok(size) = file.metadata().map(|m| m.len()) else {
        return String::new();
    };
    let offset = size.saturating_sub(65_536);
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.take(65_536).read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let text = if offset > 0 {
        text.split_once('\n').map(|(_, rest)| rest).unwrap_or("")
    } else {
        &text
    };
    let mut selected: Vec<_> = text.lines().rev().take(lines).collect();
    selected.reverse();
    selected.join("\n")
}

/// The last `fno mux: shutting down (...)` line in the server's log, read
/// from the log tail so a long-lived log costs a bounded read.
pub(crate) fn last_shutdown_line(log: &std::path::Path) -> Option<String> {
    tail(log, usize::MAX)
        .lines()
        .rev()
        .find(|line| line.contains("fno mux: shutting down"))
        .map(str::to_string)
}

#[macro_export]
macro_rules! mux_log {
    ($level:ident; $($arg:tt)*) => { $crate::mux_log::server(stringify!($level), &format!($($arg)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mux_log_collapses_repeats_and_follows_another_writers_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.log");
        let shutdown = dir.path().join("shutdown.log");
        let mut unicode = format!("{}\nfno mux: shutting down (probe)\n", "é".repeat(40_000));
        while unicode.is_char_boundary(unicode.len() - 65_536) {
            unicode.push('\n');
        }
        std::fs::write(&shutdown, unicode).unwrap();
        assert!(
            last_shutdown_line(&shutdown)
                .is_some_and(|line| line.contains("shutting down (probe)")),
            "shutdown cause survives a UTF-8 tail boundary"
        );
        for _ in 0..10_000 {
            append(&path, "warn", "same failure");
        }
        flush(&path);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2, "one failure and its repeat count");
        assert!(text.contains("repeated 9999 times"));
        std::fs::rename(&path, dir.path().join("client.log.1")).unwrap();
        std::fs::write(&path, "").unwrap();
        append(&path, "error", "fresh inode");
        assert!(tail(&path, 40).contains("fresh inode"));
        assert!(!std::fs::read_to_string(dir.path().join("client.log.1"))
            .unwrap()
            .contains("fresh inode"));
        append(
            &dir.path().join("missing/client.log"),
            "error",
            "unwritable",
        );
        assert!(tail(&dir.path().join("missing/client.log"), 40).is_empty());
    }

    #[test]
    fn open_capped_rotates_a_full_log_before_the_server_inherits_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.log");
        std::fs::write(&path, vec![b'x'; CAP as usize]).unwrap();
        let file = open_capped(&path).unwrap();
        assert_eq!(file.metadata().unwrap().len(), 0, "fresh live log");
        assert_eq!(
            std::fs::metadata(dir.path().join("server.log.1"))
                .unwrap()
                .len(),
            CAP
        );
        drop(file);
        std::fs::write(&path, "small").unwrap();
        open_capped(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "small");
    }

    #[test]
    fn pumped_stderr_stays_under_the_cap_and_keeps_partial_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.log");
        let mut raw: Vec<u8> = Vec::new();
        for n in 0..3200 {
            raw.extend_from_slice(format!("{n} {}\n", "y".repeat(1024)).as_bytes());
        }
        raw.extend_from_slice(b"panic with no newline");
        pump_stderr(raw.as_slice(), &path);
        assert!(path.metadata().unwrap().len() < CAP, "live log under cap");
        assert!(dir.path().join("server.log.1").exists());
        let live = std::fs::read_to_string(&path).unwrap();
        assert!(live.lines().all(|l| l.contains(" stderr ")));
        assert!(live.trim_end().ends_with("stderr panic with no newline"));
    }

    #[test]
    fn mux_log_bounds_distinct_records_and_timestamps_each_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.log");
        for n in 0..3200 {
            append(&path, "error", &format!("{n} {}", "x".repeat(1024)));
        }
        assert!(
            path.metadata().unwrap().len() < 2 * 1024 * 1024,
            "live log must stay below 2 MiB"
        );
        assert!(dir.path().join("server.log.1").exists());
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let (stamp, rest) = line.split_once(' ').unwrap();
            assert!(chrono::DateTime::parse_from_rfc3339(stamp).is_ok());
            assert!(rest.starts_with("error "));
        }
    }
}
