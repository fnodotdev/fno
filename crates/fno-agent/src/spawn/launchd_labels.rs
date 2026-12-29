//! The launchd label derivation: one HOME-derived suffix per install, so two
//! fno HOMEs on one macOS account never share a label.
//!
//! launchd keys jobs by label inside the uid-scoped `gui/<uid>` domain, so a
//! second HOME's install with a fixed label replaces the first HOME's
//! registration (measured in the clean-run events journal).
//! The suffix is the first 8 hex chars of sha256 over the HOME env value:
//! stable per HOME, distinct across HOMEs, and self-consistent inside a job
//! because the plist template pins HOME in its EnvironmentVariables.
//!
//! The plist FILENAME keeps no suffix: the per-HOME `~/Library/LaunchAgents`
//! directory already separates files; only the label is a shared namespace.
//!
//! `FNO_TEST_LAUNCHD_SUFFIX` pins the suffix for tests and golden capture;
//! production code must never set it.
//!
//! The `fno` crate carries a byte-for-byte twin of [`suffix_for`] in
//! `setup_services.rs` (fno cannot depend on this crate); the parity unit
//! tests in both crates pin the same vectors and fail if either drifts.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use std::path::Path;

use sha2::{Digest, Sha256};

/// The test seam env var. Set it to pin the suffix (e.g. `testhome`).
pub const FNO_TEST_LAUNCHD_SUFFIX: &str = "FNO_TEST_LAUNCHD_SUFFIX";

/// The label fno used before the HOME-derived suffix. Installs retire a registration under
/// this label when its plist path points at THIS HOME; a foreign path is
/// another HOME's job and is left alone.
pub const LEGACY_PR_WATCHER_LABEL: &str = "sh.fno.pr-watcher";

/// The groom label before the HOME-derived suffix.
pub const LEGACY_GROOM_LABEL: &str = "sh.fno.groom";

/// The watcher's plist file name (no suffix; the per-HOME LaunchAgents
/// directory already separates files).
pub const PR_WATCHER_PLIST_FILENAME: &str = "sh.fno.pr-watcher.plist";

/// The groom agent's plist file name (no suffix).
pub const GROOM_PLIST_FILENAME: &str = "sh.fno.groom.plist";

/// The nightly law-upkeep agent's plist filename (HOME-derived label inside;
/// the per-HOME LaunchAgents directory separates files).
pub const LAW_UPKEEP_PLIST_FILENAME: &str = "sh.fno.law-upkeep.plist";

/// This HOME's launchd label suffix: 8 hex chars of sha256(HOME). A missing
/// or empty HOME reads as `00000000` and logs nothing.
pub fn launchd_suffix() -> String {
    if let Ok(pinned) = std::env::var(FNO_TEST_LAUNCHD_SUFFIX) {
        if !pinned.is_empty() {
            return pinned;
        }
    }
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() => suffix_for(&home),
        _ => "00000000".to_string(),
    }
}

/// The pure derivation the twin pins: first 8 hex of sha256 over `home`.
pub fn suffix_for(home: &str) -> String {
    hex(&Sha256::digest(home.as_bytes()))[..8].to_string()
}

/// This HOME's pr-watcher launchd label.
pub fn pr_watcher_label() -> String {
    format!("sh.fno.pr-watcher.{}", launchd_suffix())
}

/// This HOME's daily groom launchd label.
pub fn groom_label() -> String {
    format!("sh.fno.groom.{}", launchd_suffix())
}

/// This HOME's nightly law-upkeep launchd label.
pub fn law_upkeep_label() -> String {
    format!("sh.fno.law-upkeep.{}", launchd_suffix())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// One receipt line per action taken migrating the legacy fixed label to
/// this HOME's derived label. A registration whose plist path canonicalizes
/// to `expected_plist` (this HOME's own plist) is booted out; a foreign one
/// stays and the receipt names it. No-op off macOS or without a HOME.
///
/// Goes through PATH-launchctl, so the parity harness's stub answers it and
/// the goldens stay machine-independent.
pub fn retire_legacy_fixed_label(legacy: &str, expected_plist: &Path, what: &str) -> Vec<String> {
    let mut receipts = Vec::new();
    if !cfg!(target_os = "macos") {
        return receipts;
    }
    let Some(uid_num) = uid() else {
        return receipts;
    };
    // A failed or timed-out print reads as not registered: nothing to migrate.
    let Ok(print) = launchctl(&["print", &format!("gui/{uid_num}/{legacy}")]) else {
        return receipts;
    };
    let text = String::from_utf8_lossy(&print).to_string();
    let Some(path) = first_path_line(&text) else {
        // Not registered: nothing to migrate.
        return receipts;
    };
    // The registration is this HOME's own only when its plist path IS the
    // expected plist; anything else (another HOME's plist, an unreadable or
    // unknown path) stays and the receipt names where it points. The
    // foreign-vs-unknown split does not change the action, so one compare
    // covers both. This must NOT route through tick_ledger's foreign probe:
    // that one pins the watcher's plist filename, which would misread a
    // groom registration as foreign.
    if !paths_match(&path, expected_plist) {
        receipts.push(format!(
            "left the {legacy} registration in place (registered from {path}, \
             not this HOME's {what} plist); this HOME's {what} now runs under \
             a HOME-derived label"
        ));
        return receipts;
    }
    match launchctl(&["bootout", &format!("gui/{uid_num}/{legacy}")]) {
        Ok(_) => receipts.push(format!(
            "retired the legacy {legacy} registration from this HOME's plist; \
             the HOME-derived label now owns the {what}"
        )),
        _ => receipts.push(format!(
            "could not boot out the legacy {legacy} registration; \
             run `launchctl bootout gui/$(id -u)/{legacy}` by hand"
        )),
    }
    receipts
}

/// One bounded `launchctl` call through the spawn seam: a wedged launchctl
/// must not wedge the update that migrates the label. `Err` covers a non-zero
/// exit and the 5 s timeout alike.
fn launchctl(args: &[&str]) -> Result<Vec<u8>, crate::org_board::budget::RunFailure> {
    let cmd: Vec<String> = std::iter::once("launchctl")
        .chain(args.iter().copied())
        .map(str::to_string)
        .collect();
    crate::org_board::budget::run_with_timeout(
        &cmd,
        Path::new("."),
        std::time::Duration::from_secs(5),
    )
}

/// The registered plist path from `launchctl print` output: the first
/// `path = ` line (stdout/stderr path lines are the job's logs, not the
/// plist).
fn first_path_line(print_stdout: &str) -> Option<String> {
    print_stdout.lines().find_map(|line| {
        line.trim()
            .strip_prefix("path = ")
            .map(|p| p.trim().to_string())
    })
}

/// Canonical-equality read of two paths; a nonexistent candidate never
/// matches (the tick_ledger foreign probe shares this rule).
fn paths_match(cand: &str, expected: &Path) -> bool {
    let cand = Path::new(cand);
    match (std::fs::canonicalize(cand), std::fs::canonicalize(expected)) {
        (Ok(c), Ok(e)) => c == e,
        _ => false,
    }
}

/// True when `service_name` (the `XPC_SERVICE_NAME` launchd sets) names one
/// of fno's own launchd jobs. A process born there lives in that job's
/// bootstrap context: replace the job and the orphan loses DNS and keychain.
pub fn is_fno_job_name(service_name: &str) -> bool {
    service_name.starts_with("sh.fno.")
}

/// True when this process runs inside an fno launchd job.
pub fn inside_fno_launchd_job() -> bool {
    std::env::var("XPC_SERVICE_NAME").is_ok_and(|name| is_fno_job_name(&name))
}

/// True when a `launchctl managername` answer names a session with no GUI
/// bootstrap. A daemon born in `Background`, `System` or `LoginWindow` has no
/// configd or keychain reach, so its sessions lose DNS. An empty answer is
/// unknown, never a refusal.
pub fn is_non_aqua_manager(manager_name: &str) -> bool {
    let name = manager_name.trim();
    !name.is_empty() && name != "Aqua"
}

/// The launchd session this process runs in, when it is not the desktop's.
/// Off macOS nothing usually answers `launchctl`, and a failed probe reads as
/// unknown, never as outside.
pub fn outside_desktop_session() -> Option<String> {
    let out = launchctl(&["managername"]).ok()?;
    let manager = String::from_utf8_lossy(&out).trim().to_string();
    is_non_aqua_manager(&manager).then_some(manager)
}

/// Why the claude supervisor must not be born in this process, or `None`.
/// Two cases: inside an fno launchd job, and in any session that is not the
/// user's Aqua GUI session (a pane keeper reached over ssh, for one).
pub fn supervisor_birth_refusal() -> Option<String> {
    const CURE: &str = "From a GUI terminal, run `claude daemon stop --any`, \
         then start any `claude --bg` command; the restart recipe is the \
         `claude supervisor` entry in docs/fleet-faq.md.";
    if inside_fno_launchd_job() {
        return Some(format!(
            "this process runs inside an fno launchd job, and a supervisor born \
             here dies to DNS and keychain when the job is replaced. {CURE}"
        ));
    }
    // The refusal keys to the manager answer, not the compile target: a
    // `launchctl` that answers a non-Aqua session names a birth this binary
    // must not mediate, wherever it runs.
    outside_desktop_session().map(|manager| {
        format!(
            "this process runs in the launchd {manager} session, not Aqua, and a \
             supervisor born here can lose DNS, gh, ps and the keychain for its \
             whole life and for every session it hosts. {CURE}"
        )
    })
}

/// The `pid = ` value from `launchctl print` output.
fn job_pid(print_stdout: &str) -> Option<u32> {
    print_stdout.lines().find_map(|line| {
        line.trim()
            .strip_prefix("pid = ")
            .and_then(|p| p.trim().parse().ok())
    })
}

/// A warning naming the live children of a launchd job, or `None`. Call it
/// BEFORE `bootout`: the children outlive the job and keep running without
/// its bootstrap context.
pub fn live_children_warning(target: &str) -> Option<String> {
    let print = launchctl(&["print", target]).ok()?;
    let pid = job_pid(&String::from_utf8_lossy(&print))?;
    let out = std::process::Command::new("pgrep")
        .args(["-lP", &pid.to_string()])
        .output_bounded(LOCAL_SECS)
        .ok()?;
    let kids = String::from_utf8_lossy(&out.stdout)
        .trim()
        .replace('\n', ", ");
    (!kids.is_empty()).then(|| {
        format!(
            "{target} has live children ({kids}); they outlive the replaced job \
             without its launchd context and lose DNS and keychain. Restart them \
             from a GUI session"
        )
    })
}

fn uid() -> Option<u32> {
    // SAFETY: getuid reads a per-process kernel value; it cannot fail or race.
    Some(unsafe { libc::getuid() })
}

#[cfg(test)]
#[path = "launchd_labels_tests.rs"]
mod tests;
