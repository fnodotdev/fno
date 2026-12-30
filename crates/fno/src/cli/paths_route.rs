//! `fno config doctor --paths emit-shell`, `shell-stub`, `verify` and `handoff`: the
//! paths commands answered natively.
//!
//! One command per PR (law d-450caaeb): all four landed across four PRs; the
//! Python paths group is gone. The route execs the worker's `--paths-exec`
//! lane (worker_lane resolution like the law door), argv and exit code
//! pass through unchanged.

use std::ffi::OsString;
use std::process::Command;

/// All four paths commands, one per PR (law d-450caaeb): emit-shell,
/// shell-stub, verify, handoff. The Python group is retired whole.
pub const NATIVE_PATHS_COMMANDS: &[&str] = &["emit-shell", "shell-stub", "verify", "handoff"];

/// Classify the paths command for the front door: `fno config doctor --paths <v> ...`
/// and its deprecated top-level spelling `fno config doctor --paths <v> ...` both route
/// here when the command is served natively.
pub fn classify(args: &[OsString]) -> Option<Vec<OsString>> {
    if !(args.get(0).is_some_and(|a| a == "config")
        && args.get(1).is_some_and(|a| a == "doctor")
        && args.get(2).is_some_and(|a| a == "--paths"))
        || args.len() <= 3
    {
        return None;
    }
    let start = 3;
    Some(args[start..].to_vec())
}

/// Exec the worker's `--paths-exec` lane; stdout, stderr and the exit code
/// pass through. A missing worker is a refusal (exit 3), never an empty
/// answer, matching the law door's posture.
pub fn run(args: &[OsString]) -> i32 {
    let Some(launch) = crate::store_client::worker_lane() else {
        eprintln!(
            "fno config doctor --paths: refused: {}.",
            crate::store_client::WORKER_LANE_REFUSAL
        );
        return 3;
    };
    match Command::new(&launch.image)
        .args(launch.lane_argv)
        .arg("--paths-exec")
        .args(args)
        .status()
    {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("fno config doctor --paths: refused: cannot spawn the paths worker: {e}");
            3
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oss(pieces: &[&str]) -> Vec<OsString> {
        pieces.iter().map(OsString::from).collect()
    }
    #[test]
    fn classify_leaves_other_commands_to_python() {
        for command in ["bogus"] {
            assert!(classify(&oss(&["config", "doctor", "--paths", command])).is_some());
            assert!(classify(&oss(&["paths", command])).is_none());
        }
        assert!(classify(&oss(&["config", "setup", "auto-wire"])).is_none());
        assert!(classify(&oss(&["paths"])).is_none());
        assert!(classify(&oss(&["config", "paths"])).is_none());
    }
}
