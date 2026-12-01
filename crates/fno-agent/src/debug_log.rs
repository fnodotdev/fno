//! The debug log: one switch, one file, both binaries.
//!
//! `debug = true` in the global config turns it on. Each binary then names
//! the log on startup (`<name>: debug log: <path>`) and appends lifecycle
//! breadcrumbs there; the daemon also records one line per served request.
//! Callers resolve the log file through their own state-layout walker and
//! pass it in, so this module stays dependency-free and compiles in the
//! fno contract build (the generated copy strips the test module).
//!
//! Debugging must never break the caller: every write failure is silent,
//! and any config read failure reads as off.

use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// One generation, the same cap the mux logs carry.
const CAP: u64 = 2 * 1024 * 1024;
const LINE_CAP: usize = 16_384;

/// The switch: `debug = true` in the global config, read once per process.
/// Machine posture, so only the global file counts: a project or cloned
/// folder cannot turn the machine's binaries chatty. Precedence mirrors the
/// machine-posture keys in the config loader: an explicit `FNO_CONFIG` pins
/// the file read as-is; otherwise `FNO_GLOBAL_SETTINGS_PATH`'s config.toml
/// sibling, else the discovered `~/.fno/config.toml`. The discovered file
/// still respects `FNO_CONFIG_SEARCH_ROOT`, so a test env never reads the
/// operator's real config.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(read_enabled)
}

fn read_enabled() -> bool {
    if let Some(raw) = non_empty_env("FNO_CONFIG") {
        return bool_at(&PathBuf::from(raw));
    }
    let path = match non_empty_env("FNO_GLOBAL_SETTINGS_PATH") {
        Some(raw) => PathBuf::from(raw).with_file_name("config.toml"),
        None => match std::env::var_os("HOME") {
            Some(home) => PathBuf::from(home).join(".fno/config.toml"),
            None => return false,
        },
    };
    if !within_search_ceiling(&path) {
        return false;
    }
    bool_at(&path)
}

/// `std::env::var_os` but an empty value reads as unset, matching the
/// config loader's treatment of `FNO_CONFIG` and `FNO_GLOBAL_SETTINGS_PATH`.
fn non_empty_env(key: &str) -> Option<std::ffi::OsString> {
    match std::env::var_os(key) {
        Some(v) if !v.is_empty() => Some(v),
        _ => None,
    }
}

/// A discovered config outside every `FNO_CONFIG_SEARCH_ROOT` root is not
/// read; the test env sets that ceiling so no real file reaches a reader.
/// An explicit `FNO_CONFIG` never reaches here.
fn within_search_ceiling(path: &Path) -> bool {
    let Some(raw) = std::env::var_os("FNO_CONFIG_SEARCH_ROOT").filter(|v| !v.is_empty()) else {
        return true;
    };
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    std::env::split_paths(&raw)
        .filter(|r| !r.as_os_str().is_empty())
        .any(|r| {
            let root = std::fs::canonicalize(&r).unwrap_or(r);
            target.starts_with(&root)
        })
}

/// The typed read of the one key this module owns. Any read or parse
/// failure reads as off.
#[derive(Default, serde::Deserialize)]
struct DebugKeys {
    #[serde(default)]
    debug: bool,
}

fn bool_at(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| toml::from_str::<DebugKeys>(&text).ok())
        .map(|keys| keys.debug)
        .unwrap_or(false)
}

/// The line a binary prints when the switch is on. The format is pinned by
/// a test: `{source}: debug log: {path}`.
pub fn where_line(source: &str, path: &Path) -> String {
    format!("{source}: debug log: {}", path.display())
}

/// One startup line for a binary: when the switch is on, print where the
/// log lands and record the invocation.
pub fn note_startup(path: &Path, source: &str, msg: &str) {
    if !enabled() {
        return;
    }
    eprintln!("{}", where_line(source, path));
    note_always(path, source, msg);
}

/// Append one breadcrumb when the switch is on.
pub fn note(path: &Path, source: &str, msg: &str) {
    if enabled() {
        note_always(path, source, msg);
    }
}

/// Append without consulting the switch: the shared writer behind `note`.
pub fn note_always(path: &Path, source: &str, msg: &str) {
    // Silent by design: debugging must never break the caller.
    drop(append_line(path, source, msg));
}

fn append_line(path: &Path, source: &str, msg: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let stamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let text: String = format!("{source} {msg}").chars().take(LINE_CAP).collect();
    let line = format!("{stamp} {text}\n");
    let lock_path = path.with_file_name(format!(
        "{}.lock",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(lock_path)?;
    let _guard = FlockGuard::acquire(lock)?;
    // Reopen under the lock: another process may have rotated the path.
    rotate_if_full(path)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(line.as_bytes())
}

/// One-generation rotation: a file already at the cap moves to `<name>.1`
/// before the next line lands, so a switch left on for weeks cannot grow
/// unbounded.
fn rotate_if_full(path: &Path) -> std::io::Result<()> {
    let full = std::fs::metadata(path)
        .map(|m| m.len() >= CAP)
        .unwrap_or(false);
    if full {
        let rotated = path.with_file_name(format!(
            "{}.1",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        std::fs::rename(path, rotated)?;
    }
    Ok(())
}

struct FlockGuard(std::fs::File);

impl FlockGuard {
    fn acquire(file: std::fs::File) -> std::io::Result<Self> {
        // SAFETY: flock is an advisory-lock syscall on a file descriptor we
        // just opened; it touches no memory and no invariant here.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(FlockGuard(file))
    }
}

impl Drop for FlockGuard {
    fn drop(&mut self) {
        // SAFETY: releasing the advisory lock on the same descriptor the
        // guard acquired; touches no memory.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_line_pins_the_printed_format() {
        assert_eq!(
            where_line("fno", Path::new("/Users/x/.fno/logs/debug.log")),
            "fno: debug log: /Users/x/.fno/logs/debug.log"
        );
        assert_eq!(
            where_line("fno-agent", Path::new("/tmp/debug.log")),
            "fno-agent: debug log: /tmp/debug.log"
        );
    }

    #[test]
    fn debug_key_reads_only_a_real_bool_and_reads_a_failure_as_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "debug = true\n").unwrap();
        assert!(bool_at(&path));
        std::fs::write(&path, "debug = false\n").unwrap();
        assert!(!bool_at(&path));
        std::fs::write(&path, "debug = \"yes\"\n").unwrap();
        assert!(!bool_at(&path), "a non-bool value reads as off");
        std::fs::write(&path, "not toml at all [[[ ").unwrap();
        assert!(!bool_at(&path), "a parse failure reads as off");
        assert!(!bool_at(&dir.path().join("missing.toml")));
    }

    #[test]
    fn note_appends_under_the_lock_and_rotates_at_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/debug.log");
        note_always(&path, "fno", "start one");
        note_always(&path, "fno", "start two");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2, "one line per note");
        for line in text.lines() {
            let (stamp, rest) = line.split_once(' ').unwrap();
            assert!(chrono::DateTime::parse_from_rfc3339(stamp).is_ok());
            assert!(rest.starts_with("fno "));
        }
        let big = "x".repeat(CAP as usize);
        std::fs::write(&path, &big).unwrap();
        note_always(&path, "fno", "after rotation");
        assert!(dir.path().join("logs/debug.log.1").exists());
        let fresh = std::fs::read_to_string(&path).unwrap();
        assert!(fresh.contains("after rotation"));
        assert!(!fresh.contains(&big), "the full generation moved to .1");
        note_always(&dir.path().join("no/dir/debug.log"), "fno", "unwritable");
    }
}
