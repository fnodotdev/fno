//! The one resolver for the runtime lanes (wave 3 of the one-binary fold).
//! Both lanes live inside the `fno` image, so a launcher needs two answers
//! that must never drift: the image to exec and the argv that names the lane
//! inside it. [`runtime_lane`] returns both as one [`LaneLaunch`], read once
//! by every launcher - the daemon lazy-start, the store doors, the pane and
//! thread keepers, the footnote and muse hosts - and by the drift
//! fingerprint, which must stat the same path the spawn runs.
//!
//! The ladder, first hit wins:
//! 1. the lane's env pin (`FNO_AGENT_DAEMON_BIN`, `FNO_AGENT_WORKER_BIN` or
//!    `FNO_AGENT_WORKER`), authoritative when set. A legacy standalone name
//!    (`fno-agent-daemon`, `fno-agent-worker`) launches bare, because that
//!    binary IS the lane; anything else is treated as the `fno` image and
//!    launches nested. A pin naming a missing file still wins - the exec
//!    names the stale path itself, exactly as the pre-fold resolution did
//!    (`paired_bin` returned a set pin unchecked; so did
//!    `resolve_daemon_bin`).
//! 2. the running executable, when it IS the `fno` image: the common
//!    production case, where `fno` spawns its own lanes.
//! 3. a sibling of the running executable named `fno`: the deployed layout
//!    ships the triad in one dir. A workspace test binary sits in
//!    `target/debug/deps/`, a level deeper, so the probe misses there and
//!    the tests' sanitized-PATH refusal paths stay honest.
//! 4. a sibling of `FNO_AGENT_FRONT` named `fno`: the dev export points at
//!    the client binary, whose build dir holds the image too.
//! 5. the lane's standalone binary beside the running executable, launched
//!    bare: the workspace and dev layouts build the triad into one dir with
//!    no `fno` image beside it, and the sibling is the same build as the
//!    running client, so it outranks the machine-global probes below.
//! 6. `fno` on `PATH`.
//! 7. a `PATH` copy of the lane's standalone binary, launched bare, so a new
//!    `fno-agent` still works on a machine upgraded one piece at a time.
//!
//! `None` means nothing resolved; each launcher renders its own refusal.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The argv between the `fno` image and the daemon's own flags. The fno
/// binary's lane dispatch (`run_runtime_lane`) reads exactly this prefix and
/// hands the tail to `fno_agent::entry::daemon_main`.
pub const DAEMON_LANE_ARGV: &[&str] = &["agent", "internal", "runtime", "daemon"];

/// The argv between the `fno` image and the worker lane's own flags
/// (`--keeper`, `--store-exec`, `--footnote-host`, ...).
pub const WORKER_LANE_ARGV: &[&str] = &["agent", "internal", "runtime", "worker"];

/// The legacy standalone binaries, matched by basename for one release.
/// Wave 4 deletes the bins and with them every arm keyed on these names.
const LEGACY_DAEMON_NAMES: &[&str] = &["fno-agent-daemon", "fno-agent-daemon.exe"];
const LEGACY_WORKER_NAMES: &[&str] = &["fno-agent-worker", "fno-agent-worker.exe"];

/// The ladder's first rung: the pinned-image env var per lane. UPPER_SNAKE
/// consts spelled inside the `var_os` calls so the env-registry scanner
/// (scripts/ci/check_env_registry.py) resolves the ladder's reads to their
/// docs rows; a name read through a lowercase variable is invisible to it
/// by design.
const DAEMON_BIN_ENV: &str = "FNO_AGENT_DAEMON_BIN";
const WORKER_BIN_ENV: &str = "FNO_AGENT_WORKER_BIN";
/// The store doors' older spelling of the same worker pin.
const WORKER_ENV_ALT: &str = "FNO_AGENT_WORKER";

/// Which lane a caller wants to launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Daemon,
    Worker,
}

impl Lane {
    /// The nested argv prefix the fno binary's lane dispatch matches.
    pub fn lane_argv(self) -> &'static [&'static str] {
        match self {
            Lane::Daemon => DAEMON_LANE_ARGV,
            Lane::Worker => WORKER_LANE_ARGV,
        }
    }

    fn legacy_names(self) -> &'static [&'static str] {
        match self {
            Lane::Daemon => LEGACY_DAEMON_NAMES,
            Lane::Worker => LEGACY_WORKER_NAMES,
        }
    }
}

/// One launch answer: the image to exec and the argv that names the lane
/// inside it. `lane_argv` is empty exactly when the image is a legacy
/// standalone lane binary, which launches with its own flags directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneLaunch {
    /// The `fno` image the child runs, or a legacy standalone lane binary
    /// under the one-release grace.
    pub image: PathBuf,
    /// [`Lane::lane_argv`] for the nested spelling; empty for the legacy
    /// bare shape. Push these before the lane's own flags.
    pub lane_argv: &'static [&'static str],
}

impl LaneLaunch {
    /// True when the image is a legacy standalone lane binary. Readers key
    /// on this to keep matching old-shaped processes for one release.
    pub fn is_legacy(&self) -> bool {
        self.lane_argv.is_empty()
    }
}

/// The image name every nested launch resolves to.
pub const IMAGE_NAME: &str = "fno";

/// One env-pin rung: a pin, when set, IS the answer - the exec names a
/// stale path itself, exactly as the pre-fold `paired_bin` miss did, and a
/// keeper pointed at a missing binary degrades to the unkept-inline-fallback
/// instead of silently launching a different build. `None` only when the
/// spelling is unset, which falls to the next rung.
fn pinned_image(lane: Lane, found: Option<OsString>) -> Option<LaneLaunch> {
    found.map(|path| LaneLaunch::for_image(PathBuf::from(path), lane))
}

/// Resolve the lane: see the module doc for the ladder. The filesystem
/// probes read the live machine, so tests drive the pure
/// [`LaneLaunch::for_image`] decision instead of this ladder.
pub fn runtime_lane(lane: Lane) -> Option<LaneLaunch> {
    match lane {
        Lane::Daemon => {
            if let Some(launch) = pinned_image(lane, std::env::var_os(DAEMON_BIN_ENV)) {
                return Some(launch);
            }
        }
        Lane::Worker => {
            if let Some(launch) = pinned_image(lane, std::env::var_os(WORKER_BIN_ENV)) {
                return Some(launch);
            }
            if let Some(launch) = pinned_image(lane, std::env::var_os(WORKER_ENV_ALT)) {
                return Some(launch);
            }
        }
    }
    let exe = std::env::current_exe().ok();
    if let Some(image) = exe.as_ref().filter(|p| is_image_name(p)) {
        return Some(LaneLaunch::for_image(image.clone(), lane));
    }
    if let Some(sibling) = exe.as_ref().and_then(|p| p.parent()).and_then(|dir| {
        let candidate = dir.join(IMAGE_NAME);
        candidate.is_file().then_some(candidate)
    }) {
        return Some(LaneLaunch::nested(sibling, lane));
    }
    if let Some(front) = std::env::var_os("FNO_AGENT_FRONT") {
        let candidate = Path::new(&front).parent().map(|dir| dir.join(IMAGE_NAME));
        if let Some(image) = candidate.filter(|p| p.is_file()) {
            return Some(LaneLaunch::nested(image, lane));
        }
    }
    // Same-dir legacy grace, ABOVE the machine-global probes: the sibling is
    // the same build as the running client (the workspace and dev layouts
    // build the triad into one dir with no `fno` image beside it), while a
    // PATH `fno` is an unrelated installation that may predate the lane
    // dispatch. Bare shape: that binary IS the lane.
    let legacy_sibling = |name: &str| -> Option<PathBuf> {
        exe.as_ref()
            .and_then(|p| p.parent())
            .map(|dir| dir.join(name))
            .filter(|p| p.is_file())
    };
    if let Some(found) = lane
        .legacy_names()
        .iter()
        .find_map(|name| legacy_sibling(name))
    {
        return Some(LaneLaunch::bare(found));
    }
    if let Some(on_path) = which(IMAGE_NAME) {
        return Some(LaneLaunch::nested(on_path, lane));
    }
    // Machine-global legacy grace: a PATH copy of the standalone lane binary,
    // for a machine upgraded one piece at a time.
    if let Some(found) = lane.legacy_names().iter().find_map(|name| which(name)) {
        return Some(LaneLaunch::bare(found));
    }
    None
}

/// `which(1)`: the first `PATH` dir holding `program` as a runnable file.
/// Admission is the exec bit (the twin `find_on_path` walk in fno reads the
/// same), so a non-executable lookalike falls to the rung below instead of
/// dying EACCES at exec.
pub fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| runnable(candidate))
}

/// PATH admission: a regular file the OS would exec. Unix reads the exec
/// bit; Windows' loader decides by extension, so a regular file admits.
fn runnable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Reader-side match: does this argv name the lane's live process? True for
/// the nested spelling (argv[0] is the `fno` image and the tokens after it
/// start with the lane argv) and, for one release, a legacy standalone
/// basename. The process readers - the census keeper rows, the watchdog
/// keeper lane, the orphan sweep's daemon exemption - match through this so
/// old- and new-shaped processes stay visible while the standalone bins
/// exist (wave 4 deletes the legacy leg).
pub fn is_lane_process<S: AsRef<str>>(lane: Lane, argv: &[S]) -> bool {
    let Some(first) = argv.first() else {
        return false;
    };
    let base = first.as_ref().rsplit('/').next().unwrap_or_default();
    if lane.legacy_names().contains(&base) {
        return true;
    }
    if !is_image_name(Path::new(first.as_ref())) {
        return false;
    }
    argv.len() >= lane.lane_argv().len() + 1
        && argv
            .iter()
            .skip(1)
            .zip(lane.lane_argv())
            .all(|(tok, want)| tok.as_ref() == *want)
}

impl LaneLaunch {
    /// The launch shape for one image path, decided by its basename: the
    /// `fno` image (or anything not naming a legacy lane binary) launches
    /// nested; a legacy standalone name launches bare. The pure half of
    /// [`runtime_lane`]; tests drive this.
    pub fn for_image(image: PathBuf, lane: Lane) -> LaneLaunch {
        let name = image
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if lane.legacy_names().contains(&name) {
            LaneLaunch {
                image,
                lane_argv: &[],
            }
        } else {
            LaneLaunch {
                image,
                lane_argv: lane.lane_argv(),
            }
        }
    }

    /// A nested launch on a known `fno` image.
    fn nested(image: PathBuf, lane: Lane) -> LaneLaunch {
        LaneLaunch {
            image,
            lane_argv: lane.lane_argv(),
        }
    }

    /// A bare launch of a legacy standalone lane binary.
    fn bare(image: PathBuf) -> LaneLaunch {
        LaneLaunch {
            image,
            lane_argv: &[],
        }
    }
}

/// Basename is the `fno` image, with the Windows arm the repo's other name
/// matchers keep.
fn is_image_name(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some("fno" | "fno.exe")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_naming_a_legacy_lane_binary_launches_bare() {
        let launch =
            LaneLaunch::for_image(PathBuf::from("/opt/bin/fno-agent-worker"), Lane::Worker);
        assert_eq!(launch.image, PathBuf::from("/opt/bin/fno-agent-worker"));
        assert!(launch.lane_argv.is_empty());
        assert!(launch.is_legacy());
        let daemon =
            LaneLaunch::for_image(PathBuf::from("/opt/bin/fno-agent-daemon"), Lane::Daemon);
        assert!(daemon.is_legacy());
    }

    #[test]
    fn override_naming_the_image_or_anything_else_launches_nested() {
        let launch = LaneLaunch::for_image(PathBuf::from("/usr/local/bin/fno"), Lane::Worker);
        assert_eq!(launch.lane_argv, WORKER_LANE_ARGV);
        assert!(!launch.is_legacy());
        // A foreign path is treated as an image, never a bare binary: the
        // nested prefix is what the fno dispatch matches, and a non-image
        // path there refuses loudly instead of running a random program.
        let foreign = LaneLaunch::for_image(PathBuf::from("/tmp/not-fno"), Lane::Daemon);
        assert_eq!(foreign.lane_argv, DAEMON_LANE_ARGV);
    }

    #[test]
    fn lane_tables_carry_the_nested_spelling_the_fno_dispatch_matches() {
        assert_eq!(
            DAEMON_LANE_ARGV,
            &["agent", "internal", "runtime", "daemon"]
        );
        assert_eq!(
            WORKER_LANE_ARGV,
            &["agent", "internal", "runtime", "worker"]
        );
        assert_eq!(Lane::Worker.lane_argv(), WORKER_LANE_ARGV);
        assert!(Lane::Worker.legacy_names().contains(&"fno-agent-worker"));
    }

    #[test]
    fn legacy_names_launch_bare_by_the_platform_basename() {
        let launch = LaneLaunch::for_image(PathBuf::from("fno-agent-worker"), Lane::Worker);
        assert!(launch.is_legacy());
        // Basename splitting is the platform's: Windows reads the .exe arm,
        // while on unix the whole backslash-spelled string is one legal
        // basename and reads as a foreign image.
        let win =
            LaneLaunch::for_image(PathBuf::from("C:\\bin\\fno-agent-worker.exe"), Lane::Worker);
        assert_eq!(win.is_legacy(), cfg!(windows));
    }

    #[test]
    fn reader_match_accepts_both_argv_shapes_and_nothing_else() {
        let nested = ["fno", "agent", "internal", "runtime", "worker", "--keeper"];
        assert!(is_lane_process(Lane::Worker, &nested));
        let deployed = [
            "/usr/local/bin/fno",
            "agent",
            "internal",
            "runtime",
            "daemon",
            "--home",
            "/h",
        ];
        assert!(is_lane_process(Lane::Daemon, &deployed));
        // The lane prefix decides: a worker argv is no daemon process.
        assert!(!is_lane_process(Lane::Daemon, &nested));
        let legacy = ["/opt/bin/fno-agent-worker", "--keeper"];
        assert!(is_lane_process(Lane::Worker, &legacy));
        // A bare image without the lane prefix, a lookalike middle token and
        // a truncated prefix are not lane processes.
        let lookalike = ["fno", "agent", "internal", "spawn", "worker"];
        assert!(!is_lane_process(Lane::Worker, &lookalike));
        let short = ["fno", "agent"];
        assert!(!is_lane_process(Lane::Worker, &short));
    }

    #[cfg(unix)]
    #[test]
    fn path_admission_reads_the_exec_bit() {
        let dir = std::env::temp_dir().join(format!("fno-lane-which-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A plain write never sets an exec bit, so a fresh file is refused.
        let plain = dir.join("fno");
        std::fs::write(&plain, b"").unwrap();
        assert!(!runnable(&plain));
        // The executable arm goes through the sanctioned stub writer: a
        // direct chmod in a lib test trips the exec-stub audit (ETXTBSY).
        let exec = crate::write_exec_stub(&dir, "fno", "");
        assert!(runnable(&exec));
        std::fs::remove_dir_all(&dir).ok();
    }
}
