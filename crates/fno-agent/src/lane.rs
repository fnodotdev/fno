//! The one resolver for the runtime lanes (wave 3 of the one-binary fold).
//! Both lanes live inside the `fno` image, so a launcher needs two answers
//! that must never drift: the image to exec and the argv that names the lane
//! inside it. [`runtime_lane`] returns both as one [`LaneLaunch`], read once
//! by every launcher - the daemon lazy-start, the store doors, the pane and
//! thread keepers, the footnote and muse hosts - and by the drift
//! fingerprint, which must stat the same path the spawn runs.
//!
//! The ladder, first hit wins:
//! 1. the lane's env override (`FNO_AGENT_DAEMON_BIN`, `FNO_AGENT_WORKER_BIN`
//!    or `FNO_AGENT_WORKER`) naming an existing file. A legacy standalone
//!    name (`fno-agent-daemon`, `fno-agent-worker`) launches bare, because
//!    that binary IS the lane; anything else is treated as the `fno` image
//!    and launches nested. This is the one-release grace that keeps a
//!    pointer at an older checkout's build dir working while the standalone
//!    bins still exist (they retire in wave 4).
//! 2. the running executable, when it IS the `fno` image: the common
//!    production case, where `fno` spawns its own lanes.
//! 3. a sibling of the running executable named `fno`: the deployed layout
//!    ships the triad in one dir. A workspace test binary sits in
//!    `target/debug/deps/`, a level deeper, so the probe misses there and
//!    the tests' sanitized-PATH refusal paths stay honest.
//! 4. a sibling of `FNO_AGENT_FRONT` named `fno`: the dev export points at
//!    the client binary, whose build dir holds the image too.
//! 5. `fno` on `PATH`.
//! 6. the legacy grace reversed: a sibling or `PATH` copy of the lane's
//!    standalone binary, launched bare, so a new `fno-agent` still works on
//!    a machine upgraded one piece at a time.
//!
//! `None` means nothing resolved; each launcher renders its own refusal.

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

    /// The override env var this lane reads first.
    fn env_override(self) -> &'static str {
        match self {
            Lane::Daemon => "FNO_AGENT_DAEMON_BIN",
            Lane::Worker => "FNO_AGENT_WORKER_BIN",
        }
    }

    /// The secondary override, the store doors' spelling of the same knob.
    fn env_override_alt(self) -> Option<&'static str> {
        match self {
            Lane::Daemon => None,
            Lane::Worker => Some("FNO_AGENT_WORKER"),
        }
    }

    fn legacy_names(self) -> &'static [&'static str] {
        match self {
            Lane::Daemon => LEGACY_DAEMON_NAMES,
            Lane::Worker => LEGACY_WORKER_NAMES,
        }
    }

    /// The bare legacy binary name, the last-resort `PATH` fallback.
    fn legacy_name(self) -> &'static str {
        match self {
            Lane::Daemon => "fno-agent-daemon",
            Lane::Worker => "fno-agent-worker",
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

/// Resolve the lane: see the module doc for the ladder. The filesystem
/// probes read the live machine, so tests drive the pure
/// [`LaneLaunch::for_image`] decision instead of this ladder.
pub fn runtime_lane(lane: Lane) -> Option<LaneLaunch> {
    for var in Some(lane.env_override())
        .into_iter()
        .chain(lane.env_override_alt())
    {
        if let Some(found) = std::env::var_os(var) {
            let path = PathBuf::from(&found);
            if path.is_file() {
                return Some(LaneLaunch::for_image(path, lane));
            }
            // A set-but-missing pin is an operator's stale intent: say the
            // ladder is ignoring it instead of resolving silently.
            eprintln!(
                "note: {var} names a missing file ({}); ignoring the pin",
                found.to_string_lossy()
            );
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
        if let Some(true) = candidate.as_ref().map(|p| p.is_file()) {
            return Some(LaneLaunch::nested(candidate.unwrap(), lane));
        }
    }
    if let Some(on_path) = which(IMAGE_NAME) {
        return Some(LaneLaunch::nested(on_path, lane));
    }
    // Legacy grace: the standalone lane binary beside this process, then on
    // PATH. Bare shape: that binary IS the lane.
    let legacy = |name: &str| -> Option<PathBuf> {
        let sibling = exe
            .as_ref()
            .and_then(|p| p.parent())
            .map(|dir| dir.join(name))
            .filter(|p| p.is_file());
        sibling.or_else(|| which(name))
    };
    if let Some(found) = lane.legacy_names().iter().find_map(|name| legacy(name)) {
        return Some(LaneLaunch::bare(found));
    }
    None
}

/// `which(1)`: the first `PATH` dir holding `program` as a file.
pub fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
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
        assert_eq!(Lane::Daemon.env_override(), "FNO_AGENT_DAEMON_BIN");
        assert_eq!(Lane::Worker.env_override(), "FNO_AGENT_WORKER_BIN");
        assert_eq!(Lane::Worker.env_override_alt(), Some("FNO_AGENT_WORKER"));
        assert_eq!(Lane::Daemon.env_override_alt(), None);
        assert_eq!(Lane::Worker.legacy_name(), "fno-agent-worker");
    }

    #[test]
    fn windows_spelled_legacy_names_launch_bare_too() {
        let launch =
            LaneLaunch::for_image(PathBuf::from("C:\\bin\\fno-agent-worker.exe"), Lane::Worker);
        assert!(launch.is_legacy());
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
}
