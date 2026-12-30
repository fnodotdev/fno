//! `fno update`, native: reinstall the fno CLI
//! from its source path. Port of the deleted `cli/src/fno/update.py`.
//!
//! Every step is a child process whose exit code is read (the Python leg
//! execvp-ed the installer and never returned; a binary that does not run
//! from the tool venv has no such constraint). Steps run in order; the
//! final exit is 0 only when no step failed, and the last line names the
//! failed step (ruling d-f2bd8d86: a failed record or refresh may no longer
//! exit 0).
//!
//! `cargo install` runs under a 90 minute bound and dies with this process
//! (`bounded_install`); uv and pip run to completion unbounded, exactly as the
//! exec did. Probe-shaped calls carry the Python timeouts.

use crate::pid::Pid;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::digest_overlay::fno_agent_bin;
use crate::install::agent_link;
use crate::model_catalog::state_dir;
use crate::self_identity::{
    resolve_self_identity, resolve_session_harness_ambient, OwnedDisposition,
};

/// The deployed pair: the `fno-agent` client and the `fno` image, two
/// crates, two bins. They MUST stay a coherent same-build set in every
/// install location; a mixed-version pair is the worse bug, so update
/// syncs both or none per location.
pub(crate) const PAIR_STEMS: [&str; 2] = ["fno-agent", "fno"];

const GUARD_MSG: &str = "[fno update] refused: target-state.md shows status: IN_PROGRESS. Updating mid-loop risks binary skew across subprocesses. Pass --force to override.";

/// Fail-closed text when the native source-pin authority cannot answer: the
/// legacy classifier must NOT reopen the unsafe cache path.
const SOURCE_PIN_UNAVAILABLE: &str = "the deployed fno-agent could not answer source-pin (missing, pre-source-pin, or malformed); re-run the update with an explicit --source pointing at the canonical checkout, or rebuild the rust bins from it, so a stale helper cannot reopen the unsafe cache path";

const UPDATE_USAGE: &str = "Usage: fno update [--check] [--dry-run|-N] [--force|-F] [--source PATH] [--rust|--no-rust] [--published [REV]] [--no-restart] [--adopt DIR]

A release install updates from the newest GitHub release; a wheel install moves to the binary install in ~/.fno/install/bin first. A source install rebuilds the Rust binaries from the checkout. `--adopt DIR` swaps an already-downloaded unpacked release into ~/.fno/install/bin (postinstall's staging door; no uv required). `--no-restart` leaves the running daemon on its old build, for a caller that restarts it itself. One install mode per machine: an update refuses a machine whose fno binaries live under more than one install root (the census lines name each, PATH winner included), and a release never installs over a proven-newer build (the installed-rev marker orders them; --force overrides both guards). `fno update` is the same command.";

const UPDATE_CLAIM_KEY: &str = "update:fno";
const UPDATE_BUDGET_SECS: u64 = 60;

/// CI publishes a main-binaries build about this many minutes after a rev
/// lands (measured 2026-11-12: ~30 min per build). The "not published yet"
/// lines quote a remaining-time estimate built from the rev's commit time.
const PUBLISH_WINDOW_MINS: u64 = 30;

pub(crate) fn exe_suffix() -> &'static str {
    if cfg!(windows) {
        ".exe"
    } else {
        ""
    }
}

pub(crate) fn pair_names() -> Vec<String> {
    PAIR_STEMS
        .iter()
        .map(|s| format!("{s}{}", exe_suffix()))
        .collect()
}

/// The first pair member's installed file name.
fn first_pair_name() -> String {
    pair_names()
        .into_iter()
        .next()
        .expect("pair roster carries the client")
}

fn install_dir() -> PathBuf {
    state_dir().join("install")
}

fn cache_file() -> PathBuf {
    install_dir().join("source-path")
}

fn installed_rev_file() -> PathBuf {
    install_dir().join("installed-rev")
}

/// The retired `installed-rust-rev` marker's path. Nothing has written it for
/// several releases (the staleness verdict keys on the binary's self-reported
/// crates/ rev instead), so every surviving copy reads stale forever; each
/// deploy removes it so the state root stops carrying a lying file.
fn retired_rust_marker_file() -> PathBuf {
    install_dir().join("installed-rust-rev")
}

fn companion_file() -> PathBuf {
    install_dir().join("source-pin.json")
}

/// The lexically-claimed argv: `update ...`. `Some(rest)` runs natively;
/// `None` forwards.
pub fn classify(args: &[std::ffi::OsString]) -> Option<Vec<std::ffi::OsString>> {
    let (root, rest) = args.split_first()?;
    (root == "update").then(|| rest.to_vec())
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Flags {
    pub(crate) source: Option<PathBuf>,
    pub(crate) dry_run: bool,
    pub(crate) force: bool,
    pub(crate) rust: bool,
    pub(crate) no_rust: bool,
    pub(crate) check: bool,
    pub(crate) published: bool,
    /// `--published <rev>`: that exact published build, older included.
    pub(crate) published_rev: Option<String>,
    /// Leave the daemon on its old build: the caller restarts it.
    pub(crate) no_restart: bool,
    /// `--adopt <dir>`: the unpacked release dir postinstall.sh staged; the
    /// Rust side owns proof, swap, links, marker and uv retire.
    pub(crate) adopt: Option<PathBuf>,
}

pub(crate) fn parse_args(rest: &[std::ffi::OsString]) -> Result<Flags, String> {
    let mut f = Flags::default();
    let mut it = rest.iter().peekable();
    while let Some(tok) = it.next() {
        let t = tok
            .to_str()
            .ok_or_else(|| "non-UTF-8 argument".to_string())?;
        match t {
            "--source" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--source requires a value".to_string())?;
                f.source = Some(PathBuf::from(v));
            }
            "--dry-run" | "-N" => f.dry_run = true,
            "--force" | "-F" => f.force = true,
            "--rust" => f.rust = true,
            "--no-rust" => f.no_rust = true,
            "--check" => f.check = true,
            "--no-restart" => f.no_restart = true,
            "--published" => {
                f.published = true;
                if let Some(rev) = it
                    .next_if(|v| v.to_str().is_some_and(|s| !s.starts_with('-')))
                    .and_then(|v| v.to_str())
                {
                    f.published_rev = Some(rev.to_string());
                }
            }
            "--adopt" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--adopt requires a value".to_string())?;
                f.adopt = Some(PathBuf::from(v));
            }
            other => return Err(format!("unknown flag: {other}")),
        }
    }
    Ok(f)
}

/// A capture-file tag unique per call: pid, wall clock and a process-wide
/// counter. Concurrent calls never share a path, and a recycled pid never
/// lands on a file an earlier process leaked.
pub(crate) fn capture_tag(prefix: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{prefix}-{}-{wall}-{n}", std::process::id())
}

/// Create a capture file that must not already exist: O_EXCL fails on a
/// planted file or symlink in a shared temp dir instead of following it.
pub(crate) fn create_exclusive(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// One bounded blocking subprocess: stdout+stderr to private temp files (a
/// pipe read blocks on EOF past the child; the files never do), stdin from a
/// temp file when fed, a try_wait/kill bound. The server.rs `config_get`
/// shape (attention_api.rs): a dark probe answers "cannot answer", never a
/// hang.
fn run_bounded(
    bin: &Path,
    args: &[String],
    bound: Duration,
    input: Option<&str>,
) -> Result<(i32, String, String), String> {
    let tag = capture_tag("fno-doctor-update");
    let tmp = |suffix: &str| std::env::temp_dir().join(format!("{tag}.{suffix}"));
    let out_path = tmp("out");
    let err_path = tmp("err");
    let in_path = tmp("in");
    let keep = |p: &Path| {
        let _ = std::fs::remove_file(p);
    };
    let mut command = fno_proto::git::tool_in(bin, args, ".");
    command
        .stdout(create_exclusive(&out_path).map_err(|e| format!("{}: {e}", out_path.display()))?);
    command
        .stderr(create_exclusive(&err_path).map_err(|e| format!("{}: {e}", err_path.display()))?);
    if input.is_some() {
        create_exclusive(&in_path)
            .and_then(|mut f| f.write_all(input.unwrap_or_default().as_bytes()))
            .map_err(|e| format!("{}: {e}", in_path.display()))?;
        let f = std::fs::File::open(&in_path).map_err(|e| format!("{}: {e}", in_path.display()))?;
        command.stdin(Stdio::from(f));
    } else {
        command.stdin(Stdio::null());
    }
    let mut child = crate::process_admission::std_spawn(&mut command)
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    let deadline = Instant::now() + bound;
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break Err("timed out".to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => break Err(e.to_string()),
        }
    };
    let out = std::fs::read_to_string(&out_path).unwrap_or_default();
    let err = std::fs::read_to_string(&err_path).unwrap_or_default();
    keep(&out_path);
    keep(&err_path);
    if input.is_some() {
        keep(&in_path);
    }
    let code = outcome
        .map(|s| s.code().unwrap_or(1))
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    Ok((code, out, err))
}

/// Unbounded foreground run for installer-shaped children (cargo, uv, pip):
/// inherit stdio so progress streams, return the exit code. The Python exec
/// had no timeout either.
pub(crate) fn run_inherit(bin: &Path, args: &[String]) -> i32 {
    let status = command_for(bin, args);
    match status {
        Ok(mut cmd) => match cmd.status() {
            Ok(s) => s.code().unwrap_or(1),
            Err(_) => 1,
        },
        Err(_) => 1,
    }
}

/// The compile fallback. `cargo install` skips the checkout's
/// `.cargo/config.toml`, so the admission wrapper it names never ran and an
/// update compiled outside the build:cargo slot. RUSTC_WRAPPER puts it back.
/// The build-dir env is self-sufficient for the same reason: a daemon
/// started from a foreign repo no longer exports CARGO_BUILD_BUILD_DIR, so
/// an unset child env gets the `fno config build-dir` value here and the
/// install's intermediates keep landing on the fleet base.
fn run_cargo_install(source: &Path, args: &[String]) -> i32 {
    let mut cmd = crate::process_admission::std_command("cargo");
    cmd.args(args);
    if std::env::var_os("CARGO_BUILD_BUILD_DIR").is_none() {
        cmd.env(
            "CARGO_BUILD_BUILD_DIR",
            crate::config_cli::leaves::cargo_build_dir_value(),
        );
    }
    if std::env::var_os("RUSTC_WRAPPER").is_none() {
        let wrapper = source
            .parent()
            .map(|root| root.join("scripts/lib/cargo-rustc-wrapper.sh"))
            .filter(|w| w.is_file());
        if let Some(wrapper) = wrapper {
            cmd.env("RUSTC_WRAPPER", wrapper);
        }
    }
    run_cargo_bounded(&mut cmd)
}

/// Run the install under the bound; a kill names who holds the build locks.
#[cfg(unix)]
fn run_cargo_bounded(cmd: &mut Command) -> i32 {
    use crate::install::bounded_install::{
        lock_holder_report, run_group_bounded, Ended, CARGO_INSTALL_BOUND,
    };
    match run_group_bounded(cmd, CARGO_INSTALL_BOUND) {
        Ok(ended) => {
            for line in lock_holder_report(&ended) {
                eprintln!("fno update: {line}");
            }
            // Told to stop: the update ends here, not at its next step.
            if let Ended::Interrupted(sig) = ended {
                std::process::exit(128 + sig);
            }
            ended.code()
        }
        Err(_) => 1,
    }
}

#[cfg(not(unix))]
fn run_cargo_bounded(cmd: &mut Command) -> i32 {
    cmd.status().map(|s| s.code().unwrap_or(1)).unwrap_or(1)
}

/// Install the CI-built tarball for `crates_rev` into `bin_dir`. Err names
/// why there is none, for the compile fallback's line.
fn deploy_prebuilt(crates_rev: &str, bin_dir: &Path, dry_run: bool) -> Result<(), String> {
    use crate::update_prebuilt as pre;
    let platform = pre::platform().ok_or("CI builds no binary for this platform")?;
    let url = pre::asset_url(crates_rev, platform);
    if dry_run {
        println!("Would download: {url} (cargo install only when it is absent)");
        return Ok(());
    }
    println!("fno update: downloading the CI build: {url}");
    let unpacked = pre::fetch(crates_rev, &install_dir())?;
    let swapped = pre::swap_into(&unpacked, bin_dir);
    if let Some(staging) = unpacked.parent() {
        let _ = std::fs::remove_dir_all(staging);
    }
    swapped?;
    println!(
        "fno update: installed the CI build for crates rev {} into {}",
        &crates_rev[..crates_rev.len().min(12)],
        bin_dir.display()
    );
    Ok(())
}

/// The remaining-time clause for a rev CI has not published yet: minutes
/// left in the usual main-binaries window, or how far past it the rev is.
/// An estimate from the rev's commit time, never a promise.
fn publish_eta(repo: &Path, rev: &str) -> Option<String> {
    let secs = git_in(repo, &["log", "-1", "--format=%ct", rev])?
        .parse::<u64>()
        .ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    let age_mins = now.saturating_sub(secs) / 60;
    Some(publish_eta_line(age_mins))
}

/// The parenthesised form the update's publish lines quote the ETA in.
fn eta_suffix(eta: &Option<String>) -> String {
    eta.as_ref().map(|t| format!(" ({t})")).unwrap_or_default()
}

pub(crate) fn publish_eta_line(age_mins: u64) -> String {
    if age_mins >= PUBLISH_WINDOW_MINS {
        return format!(
            "main-binaries is {}m past its ~{PUBLISH_WINDOW_MINS}m build window; check the run",
            age_mins - PUBLISH_WINDOW_MINS
        );
    }
    format!(
        "main-binaries should publish in ~{}m (commit {}m old, ~{PUBLISH_WINDOW_MINS}m per build)",
        PUBLISH_WINDOW_MINS - age_mins,
        age_mins
    )
}

/// The release-path arm when CI has not published the source's crates rev
/// yet: install the newest tarball CI DID publish, never compile. The bins
/// then trail the source honestly: the update's rev marker is left
/// unwritten, so the staleness stays visible and the next update retries
/// once CI publishes. A build git proves older than the installed one never
/// installs: on 2026-10-22 the arm moved bins at e1fb4bc5ca back to
/// 688197448d (the newest published build had fallen behind the installed
/// one) and the restart chain seated the daemon on the older build. Only a
/// real deploy defect pushes to `failed`.
fn install_newest_published_arm(
    subtree: Option<&str>,
    repo: &Path,
    install_root: &Path,
    installed_rev: &str,
    dry_run: bool,
    failed: &mut Vec<String>,
) -> String {
    let want12: String = subtree
        .map(|s| s.chars().take(12).collect())
        .unwrap_or_default();
    if dry_run {
        println!(
            "fno update: would install the newest published build (the source rev {want12} has no tarball yet); never compiles"
        );
        return "dry-run".into();
    }
    let wait = |why: String| -> String {
        eprintln!(
            "fno update: {why}; the bins stay as installed; the next update retries; NOT compiling"
        );
        "waiting-ci".into()
    };
    let platform = match crate::update_prebuilt::platform() {
        Some(p) => p,
        None => {
            return wait("CI builds no binary for this platform".to_string());
        }
    };
    let newest_rev = match crate::update_prebuilt::newest_published(platform) {
        Ok(Some(rev)) => rev,
        Ok(None) => {
            return wait(format!("no published build for {platform} at all"));
        }
        Err(why) => {
            return wait(format!("cannot list the published builds ({why})"));
        }
    };
    let got12: String = newest_rev.chars().take(12).collect();
    let eta = subtree.and_then(|rev| publish_eta(repo, rev));
    if !installed_rev.is_empty() {
        if installed_rev == newest_rev {
            println!(
                "fno update: the newest published build ({got12}) is already installed; waiting for CI to publish {want12}{}; NOT compiling",
                eta_suffix(&eta)
            );
            return "newest-published-current".into();
        }
        // A downgrade refused beats a downgrade explained: only a build git
        // proves NOT older installs, and an unreadable ordering refuses to
        // guess. The next update retries, and CI publishing the source rev
        // ends the wait through the normal arm.
        match published_is_older(repo, &newest_rev, installed_rev) {
            Some(true) => {
                let inst12: String = installed_rev.chars().take(12).collect();
                return wait(format!(
                    "the installed build ({inst12}) is newer than the newest published ({got12}); refusing to downgrade; waiting for CI to publish {want12}"
                ));
            }
            Some(false) => {}
            None => {
                return wait(
                    "cannot prove the newest published build is not older than the installed one; refusing to guess"
                        .to_string(),
                );
            }
        }
    }
    println!(
        "fno update: the source rev {want12} has no published tarball yet{}; installing the newest published build {got12}; never compiles",
        eta_suffix(&eta)
    );
    let bin_dir = install_root.join("bin");
    let deploy = |rev: &str| -> Result<(), String> {
        let unpacked = crate::update_prebuilt::fetch(rev, &install_dir())?;
        let swapped = crate::update_prebuilt::swap_into(&unpacked, &bin_dir);
        if let Some(staging) = unpacked.parent() {
            let _ = std::fs::remove_dir_all(staging);
        }
        swapped
    };
    if let Err(why) = deploy(&newest_rev) {
        return wait(format!(
            "the newest published build failed to deploy ({why})"
        ));
    }
    crate::codesign::sign_placed(&bin_dir, false);
    if let Err(e) = sync_rust_bins(&bin_dir, false) {
        eprintln!("{e}");
        failed.push("pair sync".into());
        return "failed".into();
    }
    chained_restart_if_drifted(&bin_dir.join(first_pair_name()), false);
    println!(
        "fno update: installed the newest published build (rev {got12}); the source rev {want12} is not published yet{}; the next update retries once CI publishes; NOT compiling",
        eta_suffix(&eta)
    );
    "installed-newest-published".into()
}

/// The newest commit on `repo`'s first-parent line whose crates/ rev is
/// `published`: every commit from that crates/ change up to the next one
/// shares the published bins, so the newest of them is the last green rev.
/// Candidates are HEAD, then the commit before each crates/ change.
pub(crate) fn last_green_rev(repo: &Path, published: &str) -> Result<String, String> {
    let off_line = || {
        format!(
            "the newest published build {} is not on this checkout's first-parent line within the last 50 crates/ changes",
            &published[..published.len().min(12)]
        )
    };
    // One ancestry read refuses an off-line build before the walk's 50 reads.
    if published_is_older(repo, published, "HEAD") != Some(true) {
        return Err(off_line());
    }
    let changes = git_in(
        repo,
        &[
            "rev-list",
            "--first-parent",
            "--max-count=50",
            "HEAD",
            "--",
            "crates/",
        ],
    )
    .unwrap_or_default();
    let candidates =
        std::iter::once("HEAD".to_string()).chain(changes.lines().map(|c| format!("{c}^1")));
    for candidate in candidates {
        let crates = git_in(
            repo,
            &["log", "-1", "--format=%H", &candidate, "--", "crates/"],
        );
        if crates.as_deref() == Some(published) {
            return git_in(repo, &["rev-parse", &candidate])
                .ok_or_else(|| format!("cannot resolve {candidate}"));
        }
    }
    Err(off_line())
}

/// `--published`: Some((rev, crates_rev)) when the source's crates/ rev has
/// no published build yet, None when it has one (a plain update then
/// installs it). Local dev only: it needs a git checkout and the bin-cache
/// tarballs, never the release channel. A `pin` names one exact rev instead:
/// it installs when its crates/ rev is published, older than the tip or not.
fn resolve_last_green(
    source: &Path,
    pin: Option<&str>,
) -> Result<Option<(String, String)>, String> {
    let repo = git_in(source, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .ok_or("--published needs a git source checkout (local dev only)")?;
    let platform =
        crate::update_prebuilt::platform().ok_or("CI builds no binary for this platform")?;
    if let Some(pin) = pin {
        let rev = git_in(
            &repo,
            &["rev-parse", "--verify", &format!("{pin}^{{commit}}")],
        )
        .ok_or_else(|| format!("{pin} names no commit in this checkout"))?;
        let crates = git_in(&repo, &["log", "-1", "--format=%H", &rev, "--", "crates/"])
            .ok_or_else(|| format!("{pin} has no crates/ history"))?;
        crate::update_prebuilt::probe_published(&crates, platform).map_err(|why| {
            format!(
                "{pin} has no published build (crates {}): {why}",
                &crates[..crates.len().min(12)]
            )
        })?;
        if source_rev(source).as_deref() == Some(rev.as_str()) {
            return Ok(None);
        }
        return Ok(Some((rev, crates)));
    }
    let published = crate::update_prebuilt::newest_published(platform)
        .map_err(|why| format!("cannot list the published builds ({why})"))?
        .ok_or_else(|| format!("no published build for {platform} at all"))?;
    if rust_subtree_rev(source).as_deref() == Some(published.as_str()) {
        return Ok(None);
    }
    let rev = last_green_rev(&repo, &published)?;
    Ok(Some((rev, published)))
}

/// Where the plugin stage copies from. Its scripts call commands of the
/// binary, so both carry one crates/ rev: the source when this run `proved`
/// the binary current with it, else a checkout of the newest commit that has
/// the crates/ rev of `binary`, the commit the installed binary reports.
pub(crate) fn plugin_source(
    source: &Path,
    proved: bool,
    binary: &str,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if proved {
        return Ok(source.to_path_buf());
    }
    let repo = git_in(source, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .ok_or("the source is not a git checkout")?;
    let crates_of = |rev: &str| git_in(&repo, &["log", "-1", "--format=%H", rev, "--", "crates/"]);
    let carried = crates_of(binary).ok_or("the source checkout does not hold that commit")?;
    if crates_of("HEAD").as_deref() == Some(carried.as_str()) {
        return Ok(source.to_path_buf());
    }
    Ok(stage_last_green(source, &last_green_rev(&repo, &carried)?)?)
}

/// Where `source` sits inside the last green checkout.
fn last_green_source(source: &Path) -> PathBuf {
    let prefix = git_in(source, &["rev-parse", "--show-prefix"]).unwrap_or_default();
    fno_agent::paths::last_green_dir().join(prefix)
}

/// Check `rev` out, detached, in the update's own worktree under the install
/// dir, and return the source path inside it. The developer's checkout never
/// moves backward.
fn stage_last_green(source: &Path, rev: &str) -> Result<PathBuf, String> {
    let repo = git_in(source, &["rev-parse", "--show-toplevel"])
        .ok_or("--published needs a git source checkout")?;
    let dir = fno_agent::paths::last_green_dir();
    let dir_s = dir.to_string_lossy().into_owned();
    let git = |cwd: &str, args: &[&str]| {
        let mut argv: Vec<String> = ["-C", cwd, "-c", "core.hooksPath=/dev/null"]
            .iter()
            .map(|a| a.to_string())
            .collect();
        argv.extend(args.iter().map(|a| a.to_string()));
        match run_bounded(Path::new("git"), &argv, Duration::from_secs(120), None) {
            Ok((0, _, _)) => Ok(()),
            Ok((code, _, err)) => Err(format!("git {} exited {code}: {}", args[0], err.trim())),
            Err(e) => Err(format!("git {}: {e}", args[0])),
        }
    };
    let reused = dir.join(".git").exists()
        && git(&dir_s, &["checkout", "--quiet", "--detach", "--force", rev]).is_ok();
    if !reused {
        let _ = std::fs::remove_dir_all(&dir);
        let _ = git(&repo, &["worktree", "prune"]);
        git(
            &repo,
            &[
                "worktree", "add", "--quiet", "--detach", "--force", &dir_s, rev,
            ],
        )?;
    }
    Ok(last_green_source(source))
}

const GIT_LOCAL_SECS: u64 = 30;

fn command_for(bin: &Path, args: &[String]) -> std::io::Result<Command> {
    let mut cmd = crate::process_admission::std_command(bin);
    cmd.args(args);
    Ok(cmd)
}

/// `git <args>` in `dir`; stdout trimmed, None on any failure.
fn git_in(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = fno_proto::git::git_at(dir);
    cmd.args(args);
    let out = crate::process_admission::output_bounded(&mut cmd, GIT_LOCAL_SECS).ok()?;
    let rev = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && !rev.is_empty() {
        Some(rev)
    } else {
        None
    }
}

fn source_rev(source: &Path) -> Option<String> {
    git_in(source, &["rev-parse", "HEAD"])
}

/// True when `rev` sits on the origin's main line, i.e. a rev CI's
/// main-binaries workflow builds. None when git cannot answer (no
/// resolvable origin ref): the caller must then refuse to compile rather
/// than guess.
pub(crate) fn rev_on_origin_main(repo: &Path, rev: &str) -> Option<bool> {
    for name in ["origin/main", "origin/HEAD"] {
        let mut cmd = fno_proto::git::git_at(repo);
        cmd.args(["merge-base", "--is-ancestor", rev, name]);
        let out = crate::process_admission::output_bounded(&mut cmd, GIT_LOCAL_SECS).ok()?;
        match out.status.code() {
            Some(0) => return Some(true),
            Some(1) => return Some(false),
            _ => {}
        }
    }
    None
}

/// The last commit that touched crates/ (not HEAD: Python-only commits never
/// flag the rust bins stale).
fn rust_subtree_rev(source: &Path) -> Option<String> {
    git_in(
        source.parent()?,
        &["log", "-1", "--format=%H", "--", "crates/"],
    )
}

/// Some(true) when `newest` is an ancestor of `installed`: deploying it
/// would move the bins backwards. Some(false) when git proves it would not
/// (installed is the ancestor, or the two diverge). None when git cannot
/// answer, so the caller refuses to guess.
pub(crate) fn published_is_older(repo: &Path, newest: &str, installed: &str) -> Option<bool> {
    let mut cmd = fno_proto::git::git_at(repo);
    cmd.args(["merge-base", "--is-ancestor", newest, installed]);
    let out = crate::process_admission::output_bounded(&mut cmd, GIT_LOCAL_SECS).ok()?;
    match out.status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// The bin names the fno-agent crate defines, read from its Cargo.toml
/// `[[bin]]` entries. None when the file is unreadable or the scan finds no
/// entries: the caller then degrades to the pair-only freshness gate rather
/// than wedge an update on a parse it cannot trust.
pub(crate) fn crate_bin_names(crate_dir: &Path) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(crate_dir.join("Cargo.toml")).ok()?;
    let mut in_bin = false;
    let mut names = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("[[bin]]") {
            in_bin = true;
            continue;
        }
        if trimmed.starts_with('[') {
            in_bin = false;
            continue;
        }
        if in_bin {
            if let Some(rest) = trimmed.strip_prefix("name") {
                if let Some(value) = rest.trim_start().strip_prefix('=') {
                    let name = value.trim().trim_matches('"');
                    if !name.is_empty() {
                        names.push(name.to_string());
                    }
                }
            }
        }
    }
    (!names.is_empty()).then_some(names)
}

/// The names from `names` whose binary is absent from `bin_dir`.
pub(crate) fn missing_inventory_bins(names: &[String], bin_dir: &Path) -> Vec<String> {
    names
        .iter()
        .filter(|n| !bin_dir.join(format!("{n}{}", exe_suffix())).is_file())
        .cloned()
        .collect()
}

pub(crate) fn read_marker(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Atomic marker write: temp file in the marker's own directory, then
/// rename, so a concurrent `fno doctor` read never sees a torn value.
pub(crate) fn write_marker(path: &Path, rev: &str) -> std::io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("marker path has no parent directory"))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&tmp, format!("{rev}\n"))?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// The cargo-installed fno-agent binary, or None. Deliberately the cargo
/// install location, NOT the resolver: a bundled-wheel binary refreshes via
/// pip, not cargo.
pub(crate) fn cargo_installed_bin() -> Option<PathBuf> {
    cargo_bin(&format!("fno-agent{}", exe_suffix()))
}

/// The cargo-installed mux front door (`fno`), same `$CARGO_HOME/bin`.
fn cargo_installed_mux() -> Option<PathBuf> {
    cargo_bin(&format!("fno{}", exe_suffix()))
}

fn cargo_bin(name: &str) -> Option<PathBuf> {
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cargo"));
    let candidate = home.join("bin").join(name);
    candidate.is_file().then_some(candidate)
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// `which`-style PATH lookup.
fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// One native `fno-agent source-pin` invocation; None = cannot answer.
fn source_pin_call(sub: &str, extra: &[String], input: Option<&str>) -> Result<Value, String> {
    let mut args = vec!["source-pin".to_string(), sub.to_string()];
    args.extend(extra.iter().cloned());
    let (code, out, err) = run_bounded(&fno_agent_bin(), &args, Duration::from_secs(30), input)?;
    if code != 0 {
        let head: String = err.trim().chars().take(200).collect();
        if head.is_empty() {
            return Err(format!(
                "fno-agent source-pin {sub} exited {code} with no stderr"
            ));
        }
        return Err(head);
    }
    let data: Value = serde_json::from_str(out.trim())
        .map_err(|e| format!("fno-agent source-pin {sub} reply is not JSON: {e}"))?;
    if data.is_object() {
        Ok(data)
    } else {
        Err(format!("fno-agent source-pin {sub} reply is not an object"))
    }
}

/// The `source-pin hold` reply.
#[derive(serde::Deserialize)]
pub(crate) struct HoldAnswer {
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) line: String,
}

/// What an install hold does to this run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HoldGate {
    Run,
    /// A person's run: print the line, then update.
    Warn(String),
    Refuse(String),
}

/// A person updates through a hold, or through a read that failed. Nobody else
/// does: the daemon, an agent and a script stop at both.
pub(crate) fn hold_gate(answer: &HoldAnswer, person: bool) -> HoldGate {
    let line = match answer.state.as_str() {
        "clear" => return HoldGate::Run,
        "held" => answer.line.clone(),
        _ => format!("the install hold could not be read: {}", answer.line),
    };
    if person {
        HoldGate::Warn(line)
    } else {
        HoldGate::Refuse(line)
    }
}

/// Read the install hold and print it. True when this run stops here.
fn stopped_by_hold(dry_run: bool) -> bool {
    let unread = |line: String| HoldAnswer {
        state: "unreadable".to_string(),
        line,
    };
    let answer = match source_pin_call("hold", &[], None) {
        Ok(reply) => serde_json::from_value(reply).unwrap_or_else(|e| unread(e.to_string())),
        Err(cause) => unread(cause),
    };
    // An agent can hold a terminal too, so any sign of a session counts first.
    let registry = crate::ui::agents_view::registry_path();
    let env = |name: &str| std::env::var(name).ok();
    let caller = resolve_self_identity(&env, None, None, &registry);
    let person = caller.disposition == OwnedDisposition::Empty
        && resolve_session_harness_ambient().is_none()
        && std::io::stdin().is_terminal();
    match hold_gate(&answer, person) {
        HoldGate::Run => false,
        HoldGate::Warn(line) => {
            eprintln!("fno update: {line}");
            eprintln!("fno update: a person started this run, so it continues.");
            false
        }
        HoldGate::Refuse(line) => {
            eprintln!("fno update: refused: {line}");
            eprintln!("fno update: nothing was installed. A person can still run `fno update` in a terminal.");
            !dry_run
        }
    }
}

/// The machine-global events journal: the store every `update-journal`
/// envelope lands in and `--check` reads back. Same resolution Python's
/// `paths.state_dir() / "events.jsonl"` applied.
fn events_journal() -> PathBuf {
    crate::model_catalog::state_dir().join("events.jsonl")
}

/// One `fno-agent update-journal` door call: best-effort, 60s bounded, a
/// wedged door warns through its own stderr and never blocks the step's
/// verdict. Fields ride as `--flag value` pairs (`-` for `_`).
fn journal_call(type_name: &str, fields: &[(&str, String)], mail_from: Option<&str>) {
    let mut args = vec![
        "update-journal".to_string(),
        "--events".to_string(),
        events_journal().to_string_lossy().into_owned(),
        "--type".to_string(),
        type_name.to_string(),
    ];
    for (flag, value) in fields {
        args.push(format!("--{}", flag.replace('_', "-")));
        args.push(value.clone());
    }
    if let Some(from) = mail_from {
        args.push("--mail-from".into());
        args.push(from.to_string());
    }
    let _ = run_bounded(&fno_agent_bin(), &args, Duration::from_secs(60), None);
}

/// The newest `fno_update_*` row in the machine's event store, or None. The
/// window is strict: corrupt and typeless rows stay out (`of_types` would
/// admit them), so a stray row committed after the last update event can
/// never read as the outcome. With no row (or no store yet) --check reads
/// None, as it does behind an empty journal today.
pub(crate) fn last_update_event() -> Option<Value> {
    let rows = crate::event_store::query_events(
        &events_journal(),
        &crate::event_store::EventQuery {
            types: [
                "fno_update_started",
                "fno_update_built",
                "fno_update_installed",
                "fno_update_failed",
            ]
            .iter()
            .map(|t| (*t).to_string())
            .collect(),
            ..Default::default()
        },
    )
    .ok()?;
    let row = rows.last()?;
    serde_json::from_str::<Value>(&row.line).ok()
}

/// One native resolution: path, eligibility evidence, allow/refuse, warning.
/// The Err carries the machine cause (missing binary, timeout, exit, malformed
/// reply) so no caller prints "failed" without a reason.
fn resolve_source_pin(override_path: Option<&Path>) -> Result<Value, String> {
    let mut extra: Vec<String> = Vec::new();
    if let Some(o) = override_path {
        extra.push("--override".into());
        extra.push(o.to_string_lossy().into_owned());
    }
    if let Some(env_source) = std::env::var_os("FNO_SOURCE") {
        extra.push("--env-source".into());
        extra.push(PathBuf::from(env_source).to_string_lossy().into_owned());
    }
    extra.push("--cache".into());
    extra.push(cache_file().to_string_lossy().into_owned());
    // Search order matters: plugin install first (most users), then dev clone.
    for c in [
        home_dir()
            .join(".claude")
            .join("plugins")
            .join("fno")
            .join("cli"),
        home_dir().join("code").join("me").join("fno").join("cli"),
    ] {
        extra.push("--candidate".into());
        extra.push(c.to_string_lossy().into_owned());
    }
    let pin = source_pin_call("resolve", &extra, None)?;
    ensure_resolve_dialect(&pin)?;
    Ok(pin)
}

/// The resolve dialect gate: a reply without a schema marker comes from a
/// helper that predates the running front's dialect. On a post-Python-
/// deletion repo its refuse remedies cannot work (its validator still
/// requires the deleted cli/pyproject.toml), so fail closed and let
/// SOURCE_PIN_UNAVAILABLE name the rebuild remedy instead.
fn ensure_resolve_dialect(pin: &Value) -> Result<(), String> {
    if pin.get("schema").is_some() {
        return Ok(());
    }
    Err(
        "resolve reply carries no schema marker: the deployed fno-agent predates the running front's resolve dialect; rebuild the rust bins from the checkout and re-run".to_string(),
    )
}

/// Locate the fno CLI source directory via the native source-pin authority.
/// A refused-but-resolved pin still returns its path: `fno doctor` probes the
/// resolved checkout regardless of the update gate; the update enforces the
/// refusal itself.
fn discover_source(override_path: Option<&Path>) -> Result<PathBuf, String> {
    let pin = resolve_source_pin(override_path)
        .map_err(|e| format!("{SOURCE_PIN_UNAVAILABLE} (cause: {e})"))?;
    match pin
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
    {
        Some(p) => Ok(PathBuf::from(p)),
        None => Err(pin
            .get("refusal")
            .and_then(Value::as_str)
            .unwrap_or("source checkout not resolvable")
            .to_string()),
    }
}

/// Record both pins natively (companion + legacy path file). A failed record
/// is a failed step, never a warning; the caller owns the verdict.
fn record_source_pin(pin: &Value) -> Result<(), String> {
    if pin.get("path").and_then(Value::as_str).is_none() {
        return Ok(());
    }
    let mut pin = pin.clone();
    if let Some(obj) = pin.as_object_mut() {
        obj.insert(
            "binary_homes".to_string(),
            binary_homes_record(&install_census()),
        );
    }
    let body = serde_json::to_string(&pin).map_err(|e| e.to_string())?;
    let extra = vec![
        "--cache".into(),
        cache_file().to_string_lossy().into_owned(),
        "--companion".into(),
        companion_file().to_string_lossy().into_owned(),
    ];
    match source_pin_call("record", &extra, Some(&body)) {
        Ok(_) => Ok(()),
        Err(cause) => Err(format!(
            "source-pin record failed; the previous pin stands ({cause})"
        )),
    }
}

/// True when target-state.md in the current repo shows status: IN_PROGRESS.
/// Lenient on a missing or malformed file; an unreadable one hides an active
/// loop, so it fails safe as IN_PROGRESS.
pub(crate) fn target_in_progress() -> bool {
    let repo_root = match repo_root() {
        Some(r) => r,
        None => return false,
    };
    let state_path = repo_root.join(".fno").join("target-state.md");
    let content = match std::fs::read_to_string(&state_path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(e) => {
            eprintln!(
                "fno update: target-state.md at {} could not be read ({e}); assuming IN_PROGRESS for safety",
                state_path.display()
            );
            return true;
        }
    };
    // YAML front-matter between the first two `---` lines.
    let parts: Vec<&str> = content.splitn(3, "---").collect();
    if parts.len() < 3 {
        return false;
    }
    parts[1].contains("status: IN_PROGRESS")
}

/// `FNO_REPO_ROOT` env, else `git rev-parse --show-toplevel` from the cwd.
fn repo_root() -> Option<PathBuf> {
    if let Some(r) = std::env::var_os("FNO_REPO_ROOT") {
        if !r.is_empty() {
            return Some(PathBuf::from(r));
        }
    }
    git_in(
        &std::env::current_dir().ok()?,
        &["rev-parse", "--show-toplevel"],
    )
    .map(PathBuf::from)
}

/// The one refusal for a bindir whose probe cannot run at all: the probe
/// lives inside the deployed binary, so a poisoned client path cannot repair
/// anything, including itself. Name the path and the three-command repair.
fn install_exec_dead(verdict_bin: &Path, prefix: &str) -> String {
    let p = verdict_bin.display();
    format!(
        "{prefix}: ERROR: install-exec-dead {p}; repair with: cp {p} {p}.fix && mv {p}.fix {p} && chmod 755 {p}"
    )
}

/// One call to the native component verdict; None when it cannot answer -
/// never fresh.
#[allow(clippy::too_many_arguments)]
fn component_verdict(
    source: &Path,
    subtree: &str,
    bindir: &Path,
    verdict_bin: &Path,
    attempted: bool,
    include_mux: Option<bool>,
) -> Option<Value> {
    let mut args: Vec<String> = [
        "component-verdict".to_string(),
        "--bindir".into(),
        bindir.to_string_lossy().into_owned(),
        "--expected".into(),
        subtree.to_string(),
        "--agents-dir".into(),
        source
            .parent()?
            .join("crates")
            .join("fno-agent")
            .to_string_lossy()
            .into_owned(),
    ]
    .to_vec();
    let mux_dir_exists = source
        .parent()
        .map(|p| p.join("crates").join("fno").is_dir())
        .unwrap_or(false);
    if include_mux.unwrap_or(mux_dir_exists) {
        args.push("--include-mux".into());
    }
    if attempted {
        args.push("--attempted".into());
    }
    let Ok((code, out, err)) = run_bounded(verdict_bin, &args, Duration::from_secs(90), None)
    else {
        return None;
    };
    if code != 0 {
        let head: String = err.trim().chars().take(200).collect();
        eprintln!("component-verdict failed: {head}");
        return None;
    }
    let report: Value = serde_json::from_str(out.trim()).ok()?;
    if report.get("components").and_then(Value::as_array).is_some() {
        Some(report)
    } else {
        None
    }
}

/// Non-fresh rows with their native one-liner. A None report carries no rows
/// here: the verdict-would-not-run refusal names the path at the call site
/// (`install_exec_dead`), because a generic "unavailable" line fails nothing.
pub(crate) fn component_lines(report: Option<&Value>, prefix: &str) -> Vec<String> {
    report
        .and_then(|r| r.get("components").and_then(Value::as_array))
        .map(|rows| {
            rows.iter()
                .filter(|c| {
                    !matches!(
                        c.get("status").and_then(Value::as_str),
                        Some("fresh") | Some("updated")
                    ) && c.get("line").and_then(Value::as_str).is_some()
                })
                .map(|c| {
                    format!(
                        "{prefix}: {}",
                        c.get("line").and_then(Value::as_str).unwrap_or_default()
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The 12-char display form of a build rev, shared by the side-by-side
/// lines. A plain fn, not a closure: elision names the returned lifetime
/// here, where a closure's inferred type cannot.
pub(crate) fn short_rev(rev: &str) -> &str {
    &rev[..rev.len().min(12)]
}

/// The component name and self-reported build rev of every cargo row whose
/// probe answered.
pub(crate) fn component_build_revs(components: Option<&Value>) -> Vec<(String, String)> {
    let Some(rows) = components
        .and_then(|c| c.get("components"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|c| {
            Some((
                c.get("component")?.as_str()?.to_string(),
                c.get("observed_rev")?.as_str()?.to_string(),
            ))
        })
        .collect()
}

/// The mixed-build line, or None when no mix is provable: fewer than two
/// cargo rows answered, or every reported build rev matches. Binary vs
/// binary only; a row behind the source pin is the stale verdict's finding
/// (`component_lines`), while two installed builds that disagree with each
/// other cannot talk straight no matter which rev is current.
pub(crate) fn mixed_component_line(components: Option<&Value>) -> Option<String> {
    let revs = component_build_revs(components);
    let (_, first) = revs.first()?;
    let (_, other) = revs.iter().find(|(_, rev)| rev != first)?;
    let at = |rev: &str| -> String {
        revs.iter()
            .filter(|(_, r)| r == rev)
            .map(|(n, _)| n.as_str())
            .collect::<Vec<_>>()
            .join(" and ")
    };
    Some(format!(
        "mixed component builds: {} at {} vs {} at {}",
        at(first),
        short_rev(first),
        at(other),
        short_rev(other)
    ))
}

/// The one side-by-side line for the update modal: every build rev the check
/// compared, each under its label. None when nothing answered and no pin was
/// read, so a dark machine adds no empty row.
pub(crate) fn revisions_summary(
    build_revs: &[(String, String)],
    pin: Option<&str>,
) -> Option<String> {
    if build_revs.is_empty() && pin.is_none() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if !build_revs.is_empty() {
        let named: Vec<String> = build_revs
            .iter()
            .map(|(n, r)| format!("{n} {}", short_rev(r)))
            .collect();
        parts.push(format!("build revs: {}", named.join(", ")));
    }
    if let Some(pin) = pin {
        parts.push(format!("crates/ pin {}", short_rev(pin)));
    }
    Some(parts.join("; "))
}

/// Deduped install-location dirs that already host >=1 of the pair bins.
/// NEVER seeds a new location (locked decision 4). Candidates: the uv tool
/// venv bin, the release-install root's bin/, and every PATH dir. The
/// release root reaches PATH only through the front door's symlink, and its
/// bin/ carries the client and a front-door copy of its own, so listing it
/// keeps those copies coherent. The cargo dir may appear via PATH; the
/// caller skips it.
fn pair_install_dirs() -> Vec<PathBuf> {
    let names = pair_names();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(d) = uv_tool_dir() {
        candidates.push(d);
    }
    candidates.push(install_dir().join("bin"));
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        candidates.push(dir);
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for d in dedup_paths(candidates) {
        let Ok(rd) = d.canonicalize() else {
            continue;
        };
        let hosts = names.iter().any(|n| rd.join(n).is_file());
        if rd.is_dir() && hosts {
            dirs.push(rd);
        }
    }
    dirs
}

/// Order-preserving dedup of path candidates.
fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut out: Vec<PathBuf> = Vec::new();
    for p in paths {
        if !seen.contains(&p) {
            seen.push(p.clone());
            out.push(p);
        }
    }
    out
}

/// The version half of a `<bin> version --json` reply, parsed once at the
/// probe boundary. Only what the census names is read.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct BinVersion {
    pub package: String,
    pub git_rev: String,
}

impl BinVersion {
    /// `0.4.5 @ 6da9a06030..`, or `0.4.5` when the build carries no rev.
    fn label(&self) -> String {
        if self.git_rev == "unknown" || self.git_rev.is_empty() {
            self.package.clone()
        } else {
            format!("{} @ {}", self.package, short_rev(&self.git_rev))
        }
    }
}

/// One install root or link wiring that hosts fno binaries, from the census.
#[derive(Debug)]
pub(crate) struct InstallSite {
    pub path: PathBuf,
    /// cargo | release | source | wheel | wiring | stray, best-effort from
    /// location, channel marker, and symlink target. The paths are named
    /// regardless, so a mislabeled mode never misleads a cleanup.
    pub mode: &'static str,
    /// The front door and pair members this site hosts.
    pub hosts: Vec<String>,
    /// The front door's link target when this site carries links, not bytes.
    pub symlink: Option<PathBuf>,
    /// The `version --json` label of the site's fno-agent (or front door).
    pub identity: Option<String>,
    /// True when PATH resolves the front door here before anywhere else.
    pub path_winner: bool,
}

/// Best-effort mode for one site: location, channel marker, link target.
/// `channel_marker` is the `install/channel` text ("binary" after a release
/// install); the source updater never writes it.
pub(crate) fn site_mode(
    dir: &Path,
    symlink: Option<&Path>,
    channel_marker: Option<&str>,
) -> &'static str {
    if let Some(target) = symlink {
        if let Some(parent) = target.parent() {
            if parent != dir {
                return "wiring";
            }
        }
    }
    if dir == cargo_bin_dir() {
        return "cargo";
    }
    if matches!(uv_tool_dir(), Some(d) if d == dir) {
        return "wheel";
    }
    if dir == install_dir().join("bin") {
        return match channel_marker {
            Some("binary") => "release",
            _ => "source",
        };
    }
    "stray"
}

/// The census of every directory on this machine that hosts the front door
/// or any pair member: uv tool dir, the release/source install bin, the
/// cargo bin, and every PATH dir. A site whose front door is a symlink into
/// another site keeps its mode `wiring` and never counts as an independent
/// install root; a copied binary in a stray PATH dir does. This is the
/// inventory the mixed-machine guard and the shadow naming both read.
pub(crate) fn install_census() -> Vec<InstallSite> {
    let names = pair_names();
    let front = format!("fno{}", exe_suffix());
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(d) = uv_tool_dir() {
        candidates.push(d);
    }
    candidates.push(install_dir().join("bin"));
    candidates.push(cargo_bin_dir());
    candidates.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let mut dirs: Vec<PathBuf> = Vec::new();
    for d in dedup_paths(candidates) {
        let Ok(rd) = d.canonicalize() else {
            continue;
        };
        if rd.is_dir() && (names.iter().any(|n| rd.join(n).is_file()) || rd.join(&front).is_file())
        {
            if !dirs.contains(&rd) {
                dirs.push(rd);
            }
        }
    }
    let marker = crate::release_install::channel_marker();
    let winner = on_path(&front)
        .and_then(|w| w.canonicalize().ok())
        .and_then(|w| w.parent().map(Path::to_path_buf));
    dirs.iter()
        .map(|dir| {
            let front_path = dir.join(&front);
            let symlink = std::fs::symlink_metadata(&front_path)
                .ok()
                .filter(|m| m.file_type().is_symlink())
                .and_then(|_| std::fs::read_link(&front_path).ok());
            let probe_bin = names
                .first()
                .map(|n| dir.join(n))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| front_path.clone());
            let identity = probe_identity(&probe_bin);
            let mode = site_mode(dir, symlink.as_deref(), marker.as_deref());
            let mut hosts: Vec<String> = names
                .iter()
                .filter(|n| dir.join(n).is_file())
                .cloned()
                .collect();
            if front_path.is_file() {
                hosts.push(front.clone());
            }
            InstallSite {
                path: dir.clone(),
                mode,
                hosts,
                symlink: symlink.clone(),
                identity,
                path_winner: winner.as_deref() == Some(dir),
            }
        })
        .collect()
}

/// The binary-homes record (plan change 10): the census's install roots
/// plus the data class home, written into the source-pin companion so the
/// class map and `fno doctor` read one place. The sites serialize as the
/// census sees them; an empty census records an empty list, never a guess.
pub(crate) fn binary_homes_record(sites: &[InstallSite]) -> serde_json::Value {
    let homes: Vec<serde_json::Value> = sites
        .iter()
        .map(|s| {
            serde_json::json!({
                "path": s.path.to_string_lossy(),
                "mode": s.mode,
                "hosts": s.hosts,
                "path_winner": s.path_winner,
            })
        })
        .collect();
    serde_json::json!({
        "data_home": crate::config_cli::leaves::data_dir_value()
            .to_string_lossy()
            .into_owned(),
        "sites": homes,
    })
}

/// One bounded `version --json` probe; None when the binary cannot answer.
fn probe_identity(bin: &Path) -> Option<String> {
    let (_, out, _) = run_bounded(
        bin,
        &["version".into(), "--json".into()],
        Duration::from_secs(10),
        None,
    )
    .ok()?;
    let v: BinVersion = serde_json::from_str(out.trim()).ok()?;
    Some(v.label())
}

/// The cargo bin dir: `$CARGO_HOME/bin` or `~/.cargo/bin`.
fn cargo_bin_dir() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cargo"))
        .join("bin")
}

/// One line per census site: mode, hosted names, identity, PATH standing.
pub(crate) fn census_lines(sites: &[InstallSite]) -> Vec<String> {
    sites
        .iter()
        .map(|s| {
            let mut parts = vec![
                s.path.to_string_lossy().into_owned(),
                format!("({})", s.mode),
                format!("hosts {}", s.hosts.join(", ")),
            ];
            if let Some(id) = &s.identity {
                parts.push(id.clone());
            }
            if s.path_winner {
                parts.push("PATH winner".into());
            }
            if let Some(target) = &s.symlink {
                parts.push(format!("-> {}", target.display()));
            }
            parts.join(" ")
        })
        .collect()
}

/// The mixed-machine refusal line: Some when more than one site is an
/// independent install root (anything but `wiring`). A single root, or a
/// root plus its own link wiring, admits the update.
pub(crate) fn mixed_install_roots(sites: &[InstallSite]) -> Option<String> {
    let roots: Vec<&InstallSite> = sites.iter().filter(|s| s.mode != "wiring").collect();
    if roots.len() <= 1 {
        return None;
    }
    let named: Vec<String> = roots
        .iter()
        .map(|s| format!("{} ({})", s.path.display(), s.mode))
        .collect();
    let winner = roots.iter().find(|s| s.path_winner);
    let mut line = format!(
        "multiple install roots host fno binaries: {}; one install mode per machine",
        named.join(" vs ")
    );
    if let Some(w) = winner {
        line.push_str(&format!("; PATH resolves to {}", w.path.display()));
    }
    Some(line)
}

/// The rev the updater last installed into this machine's bin set, from the
/// source path's marker. None = no source install on record.
pub(crate) fn installed_rev_marker() -> Option<String> {
    read_marker(&installed_rev_file())
}

/// Best-effort retirement of the source install's rev marker: a release
/// install owns the machine's bin set once it lands, and a stale source rev
/// would downgrade-guard every later release update against a build that is
/// no longer installed. Failure keeps the marker, so the next update still
/// guards on real evidence.
pub(crate) fn retire_installed_rev_marker() {
    let _ = std::fs::remove_file(installed_rev_file());
}

/// A git checkout the ordering probes can run in: the resolved source when
/// one resolves. None on a machine with no reachable checkout.
pub(crate) fn resolvable_repo() -> Option<PathBuf> {
    let src = discover_source(None).ok()?;
    src.is_dir().then_some(src)
}

/// The commit a release tag names in `repo`, or None when the tag is not
/// fetched locally (never a network fetch: an unknown tag cannot prove
/// ordering and the caller refuses to guess).
pub(crate) fn tag_commit(repo: &Path, tag: &str) -> Option<String> {
    git_in(repo, &["rev-list", "-n", "1", tag])
}

/// Byte comparison, the `filecmp.cmp(shallow=False)` port.
fn file_eq(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Propagate the freshly-built rust bins (the pair) from `cargo_bin_dir`
/// into every OTHER live install location that already hosts them, so the
/// client and the `fno` image stay a coherent same-build set wherever the
/// resolver might pick one up (locked decisions 3-4). A symlink member is the release install's
/// PATH wiring and is never replaced: its target directory is itself a live
/// host and receives the fresh bytes directly. The one link that follows its
/// source is `fno-agent` to the `fno` beside it. A pair member a hosting dir
/// lacks is filled; a front door the dir never had is never seeded.
/// Per-location atomicity: each bin copied to a temp name then renamed, so
/// running processes keep their inode and the next spawn gets the new bin.
/// A location that cannot take its set FAILS the step, naming the location
/// and the bins already copied: a mixed-version pair is the worse bug,
/// never left silently half-copied.
fn sync_rust_bins(cargo_bin_dir: &Path, dry_run: bool) -> Result<(), String> {
    let names = pair_names();
    let complete = names.iter().all(|n| cargo_bin_dir.join(n).is_file());
    if !complete {
        return Ok(());
    }
    if !dry_run {
        if let Err(e) = agent_link::join_same_build(cargo_bin_dir) {
            eprintln!("fno update: WARNING: fno-agent stays a second copy: {e}");
        }
    }
    // The pair gate above guarantees both members, front door included.
    let mut members = names.clone();
    agent_link::sort_for_landing(&mut members, cargo_bin_dir);
    let cargo_resolved = cargo_bin_dir
        .canonicalize()
        .unwrap_or_else(|_| cargo_bin_dir.to_path_buf());
    for dest in pair_install_dirs() {
        if dest == cargo_resolved {
            continue;
        }
        let stale: Vec<String> = members
            .iter()
            .filter(|n| {
                (n.as_str() == agent_link::AGENT)
                    .then(|| agent_link::kind_differs(cargo_bin_dir, &dest))
                    .flatten()
                    .unwrap_or_else(|| {
                        sync_member(&cargo_bin_dir.join(n), &dest.join(n), names.contains(n))
                    })
            })
            .cloned()
            .collect();
        if stale.is_empty() {
            continue;
        }
        if dry_run {
            println!(
                "Would sync leg -> {} ({})",
                dest.display(),
                stale.join(", ")
            );
            continue;
        }
        let mut copied: Vec<String> = Vec::new();
        for n in &stale {
            let t = dest.join(format!(".{n}.{}.tmp", std::process::id()));
            if let Err(e) = agent_link::stage(cargo_bin_dir, n, &t) {
                let _ = std::fs::remove_file(&t);
                return Err(format!(
                    "fno update: ERROR: rust bin sync FAILED at {} ({}). Copied {} before the failure; this location may now hold a MIXED-VERSION rust bin set. Fix the location and re-run `fno update` (or set FNO_AGENT_FRONT to a coherent bin dir).",
                    dest.display(),
                    e,
                    copied_label(&copied),
                ));
            }
            std::fs::rename(&t, dest.join(n))
                .map_err(|e| format!("rust bin rename failed at {}: {}", dest.display(), e))?;
            copied.push(n.clone());
        }
        println!(
            "fno update: synced rust bins ({}) -> {}",
            stale.join(", "),
            dest.display()
        );
    }
    if !dry_run {
        refresh_claude_rules();
    }
    Ok(())
}

/// Rewrite footnote's own auto-mode rules in the user's Claude settings when
/// an older wording is installed there: the rules now name `fno agent`. A
/// settings file that never took the rules is left alone.
fn refresh_claude_rules() {
    let path = crate::cli_hooks::user_claude_settings_path();
    let installed =
        std::fs::read_to_string(&path).is_ok_and(|text| text.contains("Footnote State Writes:"));
    if !installed || crate::cli_hooks::claude_auto_mode_allow_status(&path) != Ok(false) {
        return;
    }
    let result = crate::cli_hooks::install_claude_auto_mode_allow(&path);
    if result.changed {
        println!(
            "fno update: rewrote footnote's auto-mode rules in {}",
            path.display()
        );
    }
}

/// True when the member at `dest_member` needs the fresh bytes at `fresh`:
/// a differing real file, or (pair members only) a member the hosting dir
/// lacks. A symlink member never syncs; its target dir owns the real bytes.
pub(crate) fn sync_member(fresh: &Path, dest_member: &Path, pair: bool) -> bool {
    match std::fs::symlink_metadata(dest_member) {
        Ok(m) => !m.is_symlink() && dest_member.is_file() && !file_eq(fresh, dest_member),
        Err(_) => pair,
    }
}

fn copied_label(copied: &[String]) -> String {
    if copied.is_empty() {
        "none".to_string()
    } else {
        copied.join(", ")
    }
}

/// Compile crates/fno into `install_root` and link `fno-agent` to it. False
/// when the build or the link failed; the caller decides what that costs.
fn install_mux_front_door(
    source: &Path,
    install_root: &Path,
    dry_run: bool,
    guard_skip: bool,
) -> bool {
    let built = install_crate_bins(
        source,
        install_root,
        "fno",
        "mux front door",
        "fno",
        dry_run,
        guard_skip,
    );
    if !built {
        return false;
    }
    match agent_link::place(&install_root.join("bin")) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("fno update: WARNING: fno-agent was not linked to the new fno: {e}");
            false
        }
    }
}

/// The downgrade-guard decision for the component-refresh write. The
/// deliberate lanes (`guard_skip`) never ask; the probe and the source rev
/// answer for everyone else.
fn component_refresh_refusal(
    source: &Path,
    install_root: &Path,
    bin: &str,
    guard_skip: bool,
) -> Option<String> {
    if guard_skip {
        return None;
    }
    let installed = crate::install::downgrade_guard::probe_rev(&install_root.join("bin").join(bin));
    let candidate = source_rev(source).unwrap_or_else(|| "unknown".into());
    crate::install::downgrade_guard::refuse_downgrade(source, &installed, &candidate)
}

/// `cargo install --path crates/<crate_name> --bins` into `install_root`.
/// False when the crate is absent, on a dry run, or when the install fails.
fn install_crate_bins(
    source: &Path,
    install_root: &Path,
    crate_name: &str,
    what: &str,
    bin: &str,
    dry_run: bool,
    guard_skip: bool,
) -> bool {
    let Some(src_parent) = source.parent() else {
        return false;
    };
    let crate_dir = src_parent.join("crates").join(crate_name);
    if !crate_dir.is_dir() {
        return false;
    }
    let args: Vec<String> = [
        "install".to_string(),
        "--path".into(),
        crate_dir.to_string_lossy().into_owned(),
        "--bins".into(),
        "--root".into(),
        install_root.to_string_lossy().into_owned(),
    ]
    .to_vec();
    if dry_run {
        println!("Would run: cargo {}", args.join(" "));
        return false;
    }
    // The downgrade guard at the component-refresh write: a candidate that
    // does not descend from the bin being replaced is a downgrade or an
    // unrelated build. Bins that stamp no rev (the front door today) probe
    // unknown and pass through.
    if let Some(why) = component_refresh_refusal(source, &install_root, bin, guard_skip) {
        eprintln!("{why}");
        return false;
    }
    println!("fno update: refreshing {what}: cargo {}", args.join(" "));
    let code = run_cargo_install(source, &args);
    if code != 0 {
        eprintln!(
            "fno update: WARNING: {what} install failed (exit {code}); `{bin}` may be absent/stale; continuing"
        );
        return false;
    }
    println!("fno update: {what} refreshed (crates/{crate_name} -> `{bin}`)");
    true
}

/// Chain the crate's drift-gated daemon swap; the command is quiet on fresh or
/// down. A failed swap keeps its last stderr line for the closing verdict.
fn chained_restart_if_drifted(binary: &Path, dry_run: bool) {
    if NO_RESTART.get().is_some() {
        return;
    }
    let args: Vec<String> = ["restart".into(), "--if-drifted".into()].to_vec();
    if dry_run {
        println!("Would run: {} {}", binary.display(), args.join(" "));
        return;
    }
    if let Some(failure) = restart_failure(binary, &args, fno_agent::restart_run::RESTART_LIMIT) {
        RESTART_FAILURE.set(failure).ok();
    }
}

/// The `--adopt` door's restart: swap a daemon that runs an older build, and
/// return what the closing line adds when it could not.
pub(crate) fn restart_after_adopt(agent: &Path) -> String {
    let home = fno_agent::paths::AgentsHome::from_env();
    if let Some(hold) = fno_agent::hold_marker::read_hold(&home) {
        return adopt_restart_note(Some(&hold.reason), None, Ok(String::new()));
    }
    chained_restart_if_drifted(agent, false);
    let failure = RESTART_FAILURE.get();
    adopt_restart_note(None, failure, daemon_verdict(agent, failure))
}

/// Empty when the new daemon serves, or none runs.
pub(crate) fn adopt_restart_note(
    hold: Option<&str>,
    failure: Option<&RestartFailure>,
    verdict: Result<String, String>,
) -> String {
    if let Some(reason) = hold {
        return format!(
            " The daemon restart is held ({reason}). `fno restart --release` lifts the hold and starts the new daemon. Your agents keep running."
        );
    }
    let line = match verdict {
        Ok(_) if failure.is_none() => return String::new(),
        Ok(line) | Err(line) => line,
    };
    let run = if line.contains("run `fno restart`") {
        ""
    } else {
        " Run `fno restart`."
    };
    format!(" But {line}.{run} It restarts the daemon, and your agents keep running.")
}

/// Why the chained restart did not succeed.
pub(crate) struct RestartFailure {
    line: String,
    /// It never reported an end, so what it left behind is unknown.
    unfinished: bool,
}

/// Set for the whole run by `--no-restart`.
static NO_RESTART: std::sync::OnceLock<()> = std::sync::OnceLock::new();
static RESTART_FAILURE: std::sync::OnceLock<RestartFailure> = std::sync::OnceLock::new();

pub(crate) fn restart_failure(
    binary: &Path,
    args: &[String],
    limit: Duration,
) -> Option<RestartFailure> {
    match run_bounded(binary, args, limit, None) {
        Ok((0, _, _)) => None,
        Ok((code, _, err)) => {
            let cause = err
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            Some(RestartFailure {
                line: format!("the restart exited {code}: {}", cause.trim()),
                unfinished: false,
            })
        }
        Err(e) => Some(RestartFailure {
            line: format!("the restart did not finish ({e})"),
            unfinished: true,
        }),
    }
}

/// Bring the source checkout to its upstream before anything builds: fetch,
/// then fast-forward, or refuse naming how far behind it is. On 2026-10-07 an
/// update built a checkout 122 commits behind origin/main and called the old
/// bins fresh.
pub(crate) fn sync_source_checkout(source: &Path, dry_run: bool) -> Result<(), String> {
    // A packaged source is no git checkout: there is nothing to sync.
    let Some(repo) = git_in(source, &["rev-parse", "--show-toplevel"]).map(PathBuf::from) else {
        return Ok(());
    };
    let Some(upstream) = git_in(
        &repo,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    ) else {
        println!(
            "fno update: {} has no upstream branch; building its local HEAD as it stands",
            repo.display()
        );
        return Ok(());
    };
    let git = |args: &[&str], bound: u64| {
        let mut argv = vec!["-C".to_string(), repo.to_string_lossy().into_owned()];
        argv.extend(args.iter().map(|a| a.to_string()));
        run_bounded(Path::new("git"), &argv, Duration::from_secs(bound), None)
    };
    let first_line = |text: &str| {
        text.lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    if dry_run {
        println!(
            "Would run: git -C {} fetch, then merge --ff-only {upstream}",
            repo.display()
        );
        return Ok(());
    }
    // One retry: a fetch that fails once on a loaded host must not leave the
    // check reading a stale upstream ref and calling a diverged checkout fresh.
    let mut fetched = git(&["fetch", "--quiet"], 120);
    if !matches!(fetched, Ok((0, _, _))) {
        fetched = git(&["fetch", "--quiet"], 120);
    }
    match fetched {
        Ok((0, _, _)) => {}
        Ok((code, _, err)) => eprintln!(
            "fno update: git fetch exited {code} ({}); checking against the last fetched {upstream}",
            first_line(&err)
        ),
        Err(e) => eprintln!(
            "fno update: git fetch did not finish ({e}); checking against the last fetched {upstream}"
        ),
    }
    let Some(behind) =
        git_in(&repo, &["rev-list", "--count", "HEAD..@{u}"]).and_then(|n| n.parse::<u64>().ok())
    else {
        return Err(format!(
            "fno update: refused: cannot count how far {} is behind {upstream}.",
            repo.display()
        ));
    };
    if behind == 0 {
        return Ok(());
    }
    match git(&["merge", "--ff-only", "--quiet", "@{u}"], 120) {
        Ok((0, _, _)) => {
            println!(
                "fno update: fast-forwarded {} by {behind} commit(s) to {upstream}",
                repo.display()
            );
            Ok(())
        }
        Ok((_, out, err)) => Err(format!(
            "fno update: refused: {} is {behind} commit(s) behind {upstream} and cannot fast-forward ({}). Run `git -C {} pull --ff-only`, then re-run.",
            repo.display(),
            first_line(if err.trim().is_empty() { &out } else { &err }),
            repo.display()
        )),
        Err(e) => Err(format!(
            "fno update: refused: {} is {behind} commit(s) behind {upstream} and the fast-forward did not finish ({e}).",
            repo.display()
        )),
    }
}

/// The closing verdict: does the running daemon run the build on disk? Ok
/// when it does or when none runs (the next command runs the build on disk).
/// The restart swaps the daemon before its later legs, so a current daemon
/// never proves that the restart finished.
pub(crate) fn daemon_verdict(
    bin: &Path,
    failure: Option<&RestartFailure>,
) -> Result<String, String> {
    let rev = run_bounded(
        bin,
        &["version".into(), "--json".into()],
        Duration::from_secs(30),
        None,
    )
    .ok()
    .and_then(|(_, out, _)| serde_json::from_str::<Value>(out.trim()).ok())
    .and_then(|v| {
        v.get("git_rev")
            .and_then(Value::as_str)
            .map(|r| r.chars().take(12).collect::<String>())
    })
    .unwrap_or_else(|| "unknown".into());
    let restart_failure = failure.map(|f| format!("; {}", f.line)).unwrap_or_default();
    let current = |line: String| match failure {
        Some(f) if f.unfinished => Err(format!("{line}{restart_failure}; run `fno restart`")),
        _ => Ok(format!("{line}{restart_failure}")),
    };
    match run_bounded(
        bin,
        &["status".into(), "--json".into()],
        Duration::from_secs(30),
        None,
    ) {
        Ok((0, out, _)) => {
            let status: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
            let pid = status
                .pointer("/daemon/pid")
                .and_then(Value::as_u64)
                .map_or("?".to_string(), |p| p.to_string());
            match status.get("drift").and_then(Value::as_str) {
                Some("fresh") => {
                    current(format!("daemon pid {pid} runs the build on disk ({rev})"))
                }
                Some("drifted") => Err(format!(
                    "daemon pid {pid} still runs an older build, not {rev}{restart_failure}; run `fno restart`"
                )),
                _ => Err(format!(
                    "could not confirm which build daemon pid {pid} runs{restart_failure}; run `fno restart`"
                )),
            }
        }
        Ok((13, _, _)) => current(format!(
            "no daemon running; the next fno-agent command runs the build on disk ({rev})"
        )),
        Ok((code, _, err)) => Err(format!(
            "the daemon status read exited {code} ({}){restart_failure}",
            err.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
        )),
        Err(e) => Err(format!(
            "the daemon status read did not finish ({e}){restart_failure}"
        )),
    }
}

/// Live mux sessions on a wire below the compatibility floor: the `stale`
/// field `fno mux ls --json` computes from each server's .ver sidecar. A
/// pre-sidecar server has no .ver and reads as stale, so the check works
/// across the upgrade that introduces it. Best-effort: any failure yields
/// an empty vec.
fn stale_mux_servers() -> Vec<String> {
    let fno_bin = cargo_installed_mux().or_else(|| on_path("fno"));
    let Some(fno_bin) = fno_bin else {
        return Vec::new();
    };
    let args: Vec<String> = ["mux".into(), "ls".into(), "--json".into()].to_vec();
    let Ok((code, out, _err)) = run_bounded(&fno_bin, &args, Duration::from_secs(5), None) else {
        return Vec::new();
    };
    if code != 0 {
        return Vec::new();
    }
    let rows: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
    match rows.as_array() {
        Some(arr) => stale_sessions_from_rows(arr),
        None => Vec::new(),
    }
}

/// The `stale` verdict fold: only LIVE rows on a wire below the floor. A
/// pre-sidecar server has no .ver and reads as stale, so the check works
/// across the upgrade that introduces it.
pub(crate) fn stale_sessions_from_rows(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .filter_map(|r| {
            let live = r.get("state").and_then(Value::as_str) == Some("live");
            let stale = r.get("stale").and_then(Value::as_bool).unwrap_or(false);
            let session = r.get("session").and_then(Value::as_str);
            if live && stale {
                session.map(str::to_string)
            } else {
                None
            }
        })
        .collect()
}

/// Refresh the cargo-installed fno-agent rust bins if stale. One line of
/// feedback per path. `failed` collects the step names that failed; the
/// caller turns any non-empty vec into exit 1.
fn refresh_rust_bins(
    source: &Path,
    rust_flag: bool,
    dry_run: bool,
    failed: &mut Vec<String>,
    guard_skip: bool,
) -> String {
    let Some(src_parent) = source.parent() else {
        println!("fno update: no crates/fno-agent directory found; skipping rust leg");
        return "skipped-no-crate".into();
    };
    let crate_dir = src_parent.join("crates").join("fno-agent");
    if !crate_dir.is_dir() {
        println!("fno update: no crates/fno-agent directory found; skipping rust leg");
        return "skipped-no-crate".into();
    }
    let installed_bin = cargo_installed_bin();
    if installed_bin.is_none() && !rust_flag {
        println!(
            "fno update: no cargo-installed fno-agent binary; skipping rust leg (pass --rust to install)"
        );
        return "skipped-no-binary".into();
    }
    let subtree = rust_subtree_rev(source);
    if subtree.is_none() && !rust_flag {
        println!("fno update: could not determine crates/ subtree rev; skipping rust leg");
        return "skipped-no-rev".into();
    }
    // Freshness is proven by the binaries themselves via one native probe:
    // an absent, stale or unanswerable component falls through to cargo.
    let pre = if !rust_flag {
        installed_bin.as_ref().and_then(|bin| {
            let subtree = subtree.clone()?;
            component_verdict(
                source,
                &subtree,
                bin.parent().unwrap_or(bin),
                bin,
                false,
                Some(true),
            )
        })
    } else {
        None
    };
    let pre_rows = component_rows(pre.as_ref());
    let installed_rev = pre_rows
        .get("fno-agent")
        .and_then(|c| c.get("observed_rev"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // Freshness is per-binary; the inventory is per-install. A bin the
    // source crate defines but this install lacks (a machine whose last
    // deploy predates the bin, or whose swap list dropped it) is a missing
    // component, not a fresh install: the deploy path fills it from the
    // tarball.
    let mut inventory_missing: Vec<String> = Vec::new();
    if let (Some(bin), Some(names)) = (installed_bin.as_deref(), crate_bin_names(&crate_dir)) {
        if let Some(dir) = bin.parent() {
            inventory_missing = missing_inventory_bins(&names, dir);
        }
    }
    let pair_fresh = installed_bin.is_some()
        && subtree.is_some()
        && pair_names().iter().all(|n| {
            pre_rows
                .get(n.trim_end_matches(exe_suffix()))
                .map(|c| {
                    matches!(
                        c.get("status").and_then(Value::as_str),
                        Some("fresh") | Some("updated")
                    )
                })
                .unwrap_or(false)
        });
    if pair_fresh && !inventory_missing.is_empty() {
        println!(
            "fno update: the pair is fresh, but the install lacks {} (the source crate defines them); deploying the CI build to fill the inventory",
            inventory_missing.join(", ")
        );
    }
    let all_fresh = pair_fresh && inventory_missing.is_empty();
    if all_fresh {
        let mux_fresh = pre_rows
            .get("fno")
            .map(|c| {
                matches!(
                    c.get("status").and_then(Value::as_str),
                    Some("fresh") | Some("updated")
                )
            })
            .unwrap_or(false);
        return refresh_fresh_path(
            source,
            subtree.as_deref(),
            installed_bin.as_deref().unwrap(),
            &installed_rev,
            mux_fresh,
            dry_run,
            failed,
            guard_skip,
        );
    }
    let install_root = match &installed_bin {
        Some(b) => b
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| cargo_default_home()),
        None => cargo_default_home(),
    };
    // The downgrade guard: this door never installs a candidate that does
    // not descend from what is installed. A writer outside the door once
    // put an older, unrelated build back over a fresher install and a merge
    // ran on it; --force and --published name the deliberate lanes and skip
    // the guard.
    if !guard_skip && !dry_run {
        // No resolvable subtree is an unknown candidate, not a failed read:
        // AC3's arm proceeds and the local compile below carries it. Only a
        // failed or killed git read refuses.
        let candidate = subtree.as_deref().unwrap_or("unknown");
        if let Some(why) =
            crate::install::downgrade_guard::refuse_downgrade(src_parent, &installed_rev, candidate)
        {
            eprintln!("{why}");
            failed.push("rust bins refresh (downgrade refused)".into());
            return "failed".into();
        }
    }
    if !dry_run {
        if let Some(why) = path_winner_refusal(&install_root.join("bin")) {
            eprintln!("{why}");
            failed.push("rust bins refresh (install root shadowed)".into());
            return "failed".into();
        }
    }
    // CI already built this crates/ rev on its main merge: download it. A
    // local compile ran 2 hours at load 297, so it is the fallback only.
    let prebuilt = match subtree.as_deref() {
        Some(st) => deploy_prebuilt(st, &install_root.join("bin"), dry_run),
        None => Err("the crates/ rev is unknown".to_string()),
    };
    if let Err(why) = &prebuilt {
        println!("fno update: no CI build to install ({why})");
    }
    if dry_run && prebuilt.is_ok() {
        return "dry-run".into();
    }
    if prebuilt.is_err() {
        let on_main = subtree
            .as_deref()
            .and_then(|st| rev_on_origin_main(src_parent, st));
        // Release/agent path: the rev is merged, so CI builds it and the
        // missing tarball is publish lag, never a compile trigger (a
        // post-merge reconcile once burned 7+ minutes on cargo build at
        // load 311). Take the newest published build or wait, named.
        if on_main == Some(true) {
            return install_newest_published_arm(
                subtree.as_deref(),
                src_parent,
                &install_root,
                &installed_rev,
                dry_run,
                failed,
            );
        }
        if on_main.is_none() {
            eprintln!(
                "fno update: cannot prove the crates rev is CI-built (origin line unreadable); NOT compiling; the bins stay as installed; force a local build by hand with `bash <src>/scripts/install/bootstrap.sh --from-source <src>`"
            );
            render_component_evidence(source, subtree.as_deref(), &install_root);
            return "skipped-no-origin".into();
        }
        // Dev rev (not merged): CI never built it, compile stays the path.
        if which_cargo().is_none() {
            eprintln!(
                "fno update: WARNING: rust bins need refresh but cargo is not on PATH; skipping"
            );
            render_component_evidence(source, subtree.as_deref(), &install_root);
            return "skipped-no-cargo".into();
        }
        // One compile: `fno-agent` is a link to the front door.
        let built = install_mux_front_door(source, &install_root, dry_run, guard_skip);
        if dry_run {
            return "dry-run".into();
        }
        if !built {
            eprintln!("fno update: WARNING: rust bins NOT refreshed; continuing with the install");
            render_component_evidence(source, subtree.as_deref(), &install_root);
            failed.push("rust bins refresh".into());
            return "failed".into();
        }
    }
    // Post-deploy verify: cargo can exit 0 yet deploy stale bytes, so the
    // pair is re-probed natively; the client must prove current first.
    let bin_dir = install_root.join("bin");
    let verdict_bin = bin_dir.join(first_pair_name());
    let verdict_bin = if verdict_bin.is_file() {
        verdict_bin
    } else {
        installed_bin.clone().unwrap_or_else(|| verdict_bin)
    };
    let post_report = match &subtree {
        Some(st) if verdict_bin.is_file() => {
            component_verdict(source, st, &bin_dir, &verdict_bin, true, None)
        }
        _ => None,
    };
    if subtree.is_some() && post_report.is_none() {
        eprintln!("{}", install_exec_dead(&verdict_bin, "fno update"));
        failed.push("rust bins post-deploy verify".into());
        return "failed".into();
    }
    let client_fresh = post_report
        .as_ref()
        .and_then(|r| row_status(r, "fno-agent"))
        .map(|s| matches!(s.as_str(), "fresh" | "updated"))
        .unwrap_or(false);
    if subtree.is_some() && !client_fresh {
        for line in component_lines(post_report.as_ref(), "fno update") {
            eprintln!("{line}");
        }
        eprintln!(
            "fno update: ERROR: post-deploy verify FAILED - the deployed fno-agent did not prove current (details above). NOT continuing."
        );
        failed.push("rust bins post-deploy verify".into());
        return "failed".into();
    }
    crate::codesign::sign_placed(&bin_dir, false);
    if let Err(e) = sync_rust_bins(&bin_dir, false) {
        eprintln!("{e}");
        failed.push("pair sync".into());
        return "failed".into();
    }
    chained_restart_if_drifted(&verdict_bin, false);
    // Final proof: re-probe as finally deployed; an attempted build alone is
    // never freshness.
    let final_report = match &subtree {
        Some(st) if verdict_bin.is_file() => {
            component_verdict(source, st, &bin_dir, &verdict_bin, true, None)
        }
        _ => None,
    };
    if subtree.is_some() && final_report.is_none() {
        eprintln!("{}", install_exec_dead(&verdict_bin, "fno update"));
        failed.push("rust bins post-deploy verify".into());
        return "failed".into();
    }
    let post_converged = final_report
        .as_ref()
        .map(|r| r.get("converged").and_then(Value::as_bool).unwrap_or(false))
        .unwrap_or(false);
    if !post_converged {
        for line in component_lines(final_report.as_ref(), "fno update") {
            eprintln!("{line}");
        }
    }
    let outcome = match &subtree {
        None => {
            println!("fno update: rust bins refreshed (marker not written: rev undeterminable)");
            "refreshed-no-marker"
        }
        Some(st) => {
            println!(
                "fno update: rust bins refreshed (rev {})",
                &st[..st.len().min(12)]
            );
            "refreshed"
        }
    };
    // Best-effort mux advisory: a long-running server keeps speaking the OLD
    // proto after this refresh.
    for sess in stale_mux_servers() {
        eprintln!(
            "fno update: note: mux server '{sess}' speaks an OLD wire version (a new client can't attach it); run 'fno restart' to heal pane-less servers, or use 'fno restart --mux' to force-kill and end live panes"
        );
    }
    if outcome == "refreshed" && !post_converged {
        return "partial".into();
    }
    outcome.into()
}

/// The fresh-path arm: the pre-verdict proved the pair current; refresh a
/// stale/absent mux front door, confirm convergence, sync, restart-chain.
fn refresh_fresh_path(
    source: &Path,
    subtree: Option<&str>,
    installed_bin: &Path,
    installed_rev: &str,
    mux_fresh: bool,
    dry_run: bool,
    failed: &mut Vec<String>,
    guard_skip: bool,
) -> String {
    println!(
        "fno update: rust bins fresh (rev {} from binary); skipping cargo install",
        &installed_rev[..installed_rev.len().min(12)]
    );
    if !mux_fresh {
        let root = installed_bin
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(cargo_default_home);
        // The tarball's pair is built from the same crates/ rev as the
        // fresh one, so replacing it is safe.
        let prebuilt = match subtree {
            Some(st) => deploy_prebuilt(st, &root.join("bin"), dry_run),
            None => Err("the crates/ rev is unknown".to_string()),
        };
        if let Err(why) = prebuilt {
            println!("fno update: no CI build to install ({why}); compiling the front door");
            install_mux_front_door(source, &root, dry_run, guard_skip);
        }
    }
    let report = component_verdict(
        source,
        subtree.unwrap_or_default(),
        installed_bin.parent().unwrap_or(installed_bin),
        installed_bin,
        !dry_run,
        None,
    );
    if report.is_none() {
        eprintln!("{}", install_exec_dead(installed_bin, "fno update"));
        failed.push("rust bins verdict".into());
        return "failed".into();
    }
    let converged = report
        .as_ref()
        .map(|r| r.get("converged").and_then(Value::as_bool).unwrap_or(false))
        .unwrap_or(false);
    if !converged {
        for line in component_lines(report.as_ref(), "fno update") {
            println!("{line}");
        }
    }
    if !mux_fresh {
        crate::codesign::sign_placed(installed_bin.parent().unwrap_or(installed_bin), dry_run);
    }
    if let Err(e) = sync_rust_bins(installed_bin.parent().unwrap_or(installed_bin), dry_run) {
        eprintln!("{e}");
        failed.push("pair sync".into());
        return "failed".into();
    }
    chained_restart_if_drifted(installed_bin, dry_run);
    if converged {
        "fresh".into()
    } else {
        "partial".into()
    }
}

/// The `status` of one named component row, or None.
pub(crate) fn row_status(report: &Value, component: &str) -> Option<String> {
    report
        .get("components")
        .and_then(Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .find(|c| c.get("component").and_then(Value::as_str) == Some(component))
                .and_then(|c| c.get("status").and_then(Value::as_str))
                .map(str::to_string)
        })
}

/// Map a verdict report to component name -> row, for row lookups.
pub(crate) fn component_rows(report: Option<&Value>) -> std::collections::HashMap<String, Value> {
    let mut map = std::collections::HashMap::new();
    if let Some(rows) = report
        .and_then(|r| r.get("components"))
        .and_then(Value::as_array)
    {
        for c in rows {
            if let Some(name) = c.get("component").and_then(Value::as_str) {
                map.insert(name.to_string(), c.clone());
            }
        }
    }
    map
}

/// The install-claim probe: every fno-agent the machine actually picks up
/// must self-report the deployed rev. PATH first, then the cargo bin - the
/// anchors doctor reads. Each refusal names the path, both revs, and the
/// env the update ran under, so a shadowed root is named in its own
/// failure.
fn machine_install_claim_refusals(expected: &str) -> Vec<String> {
    let mut probes: Vec<PathBuf> = Vec::new();
    let mut note = |p: PathBuf| {
        let canon = p.canonicalize().unwrap_or_else(|_| p.clone());
        if !probes.iter().any(|q| q == &canon) {
            probes.push(canon);
        }
    };
    if let Some(p) = on_path(&format!("fno-agent{}", exe_suffix())) {
        note(p);
    }
    if let Some(p) = cargo_installed_bin() {
        note(p);
    }
    claim_refusals_with(&probes, expected, &|bin| {
        crate::install::downgrade_guard::probe_rev(bin)
    })
}

/// The probe core, parameterized on the rev reader so a test can inject
/// answers; the live reader shells `version --json` through the admission
/// seam. An unreadable answer is a refusal, never a pass: the claim fails
/// closed.
pub(crate) fn claim_refusals_with(
    probes: &[PathBuf],
    expected: &str,
    probe: &dyn Fn(&Path) -> String,
) -> Vec<String> {
    let env_note = format!(
        " (CARGO_HOME {:?}, HOME {:?})",
        std::env::var_os("CARGO_HOME").unwrap_or_default(),
        std::env::var_os("HOME").unwrap_or_default()
    );
    let mut refusals = Vec::new();
    for probe_path in probes {
        let carried = probe(probe_path);
        if carried == "unknown" {
            refusals.push(format!(
                "fno update: the machine-visible fno-agent at {} did not answer a rev probe; refusing to claim the install{env_note}",
                probe_path.display()
            ));
        } else if carried != expected {
            refusals.push(format!(
                "fno update: the machine-visible fno-agent at {} carries {}, the source builds {}; the install did not reach the machine's bin set{env_note}",
                probe_path.display(),
                short_rev(&carried),
                short_rev(expected)
            ));
        }
    }
    refusals
}

/// Refuse before deploying when the machine's PATH-winning fno-agent lives
/// in a directory this run's deploy would never write: the bytes would land
/// in a scoped root and only the post-deploy claim would notice.
fn path_winner_refusal(install_bin: &Path) -> Option<String> {
    let winner = on_path(&format!("fno-agent{}", exe_suffix()))?
        .canonicalize()
        .ok()?;
    let mut reached = pair_install_dirs();
    reached.push(
        install_bin
            .canonicalize()
            .unwrap_or_else(|_| install_bin.to_path_buf()),
    );
    unreached_path_winner(&winner, install_bin, &reached)
}

/// The refusal text when `winner`'s directory is not among `reached`, else
/// None. Pure so a test can feed both arms.
pub(crate) fn unreached_path_winner(
    winner: &Path,
    install_bin: &Path,
    reached: &[PathBuf],
) -> Option<String> {
    let dir = winner.parent()?;
    if reached.iter().any(|r| r == dir) {
        return None;
    }
    Some(format!(
        "fno update: the machine's PATH fno-agent is {}, but this run would deploy to {}, which does not reach {}; refusing before deploying (CARGO_HOME {:?}, HOME {:?}). Re-run with CARGO_HOME and HOME unscoped, or from the shell whose PATH you use",
        winner.display(),
        install_bin.display(),
        dir.display(),
        std::env::var_os("CARGO_HOME").unwrap_or_default(),
        std::env::var_os("HOME").unwrap_or_default()
    ))
}

fn cargo_default_home() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cargo"))
}

fn which_cargo() -> Option<PathBuf> {
    on_path(if cfg!(windows) { "cargo.exe" } else { "cargo" })
}

/// Name what did not converge; the update still proceeds.
fn render_component_evidence(source: &Path, subtree: Option<&str>, install_root: &Path) {
    let Some(subtree) = subtree else {
        return;
    };
    let bin_dir = install_root.join("bin");
    let verdict_bin = cargo_installed_bin().unwrap_or_else(|| bin_dir.join(first_pair_name()));
    let report = component_verdict(source, subtree, &bin_dir, &verdict_bin, false, None);
    if report.is_none() {
        eprintln!("{}", install_exec_dead(&verdict_bin, "fno update"));
        return;
    }
    for line in component_lines(report.as_ref(), "fno update") {
        eprintln!("{line}");
    }
}

/// Best-effort commands chained after a successful install, each command
/// self-gating. The plugin-stage restage rides last: live sessions exec
/// hooks straight from the stage, so a restage IS the deploy; the codex
/// refresh follows the restage when its channel marker says dev. Returns
/// whether the codex refresh ran (the update then runs the janitor itself,
/// outside its budget).
/// One named stretch of an update's wall time, for the over-budget WARN line.
pub(crate) struct PhaseTime {
    pub(crate) name: &'static str,
    pub(crate) took: Duration,
}

/// The over-budget readout: named phases slowest first, then `other` for
/// whatever the named phases did not cover (resolve, git sync, journal).
pub(crate) fn phase_breakdown(phases: &[PhaseTime], total: Duration) -> String {
    let mut rows: Vec<&PhaseTime> = phases.iter().filter(|p| p.took.as_millis() > 0).collect();
    rows.sort_by(|a, b| b.took.cmp(&a.took));
    let named: f64 = rows.iter().map(|p| p.took.as_secs_f64()).sum();
    let other = total.as_secs_f64() - named;
    let mut parts: Vec<String> = rows
        .iter()
        .map(|p| format!("{} {:.1}s", p.name, p.took.as_secs_f64()))
        .collect();
    if other > 0.05 {
        parts.push(format!("other {other:.1}s"));
    }
    if parts.is_empty() {
        parts.push(format!("total {:.1}s", total.as_secs_f64()));
    }
    parts.join(", ")
}

fn post_install_steps(
    resolved: &Path,
    proved: bool,
    failed: &mut Vec<String>,
    phases: &mut Vec<PhaseTime>,
) -> bool {
    let started = Instant::now();
    let args: Vec<String> = vec!["pr-watch".into(), "refresh".into()];
    let code = run_inherit(&fno_agent_bin(), &args);
    phases.push(PhaseTime {
        name: "pr watch refresh",
        took: started.elapsed(),
    });
    if code != 0 {
        eprintln!("fno update: WARNING: post-install `pr watch refresh` exited {code}; continuing");
        failed.push("post-install pr watch refresh".into());
    }
    // groom lives in fno-agent only, and a wheel or Homebrew install puts
    // fno-agent beside fno rather than under cargo home.
    let started = Instant::now();
    let args: Vec<String> = vec!["backlog".into(), "groom".into(), "--refresh-agent".into()];
    let code = run_inherit(&fno_agent_bin(), &args);
    phases.push(PhaseTime {
        name: "groom agent refresh",
        took: started.elapsed(),
    });
    if code != 0 {
        eprintln!(
            "fno update: WARNING: post-install `groom agent refresh` exited {code}; continuing"
        );
        failed.push("post-install groom agent refresh".into());
    }
    // fno never replaces gh: a shim an older install left on PATH goes.
    for line in crate::gh_proxy::remove_shims() {
        println!("fno update: {line}");
    }
    let binary = crate::install::downgrade_guard::probe_rev(&fno_agent_bin());
    let plugin = plugin_source(resolved, proved, &binary);
    match &plugin {
        Ok(from) if from != resolved => println!(
            "fno update: the binary ({}) trails the source; staging the plugin from its own build at {}",
            short_rev(&binary),
            from.display()
        ),
        Ok(_) => {}
        Err(why) => eprintln!(
            "fno update: WARNING: kept the plugin at {}: the binary is at {}, and no plugin source matches it ({why})",
            short_rev(fno_agent::plugin_install::staged_rev().as_deref().unwrap_or("unknown")),
            short_rev(&binary)
        ),
    }
    restage_plugin(plugin.ok().as_deref(), failed, phases)
}

/// The plugin-stage restage, plus the codex refresh: a forced converge on the
/// dev channel, or a move of the release channel's pin. The stage holds skills,
/// hooks and scripts, none of them
/// compiled. Returns whether the codex refresh ran; that refresh used to
/// chain the reclaim inline (plugin-install chains it after every full
/// install), and the update passes --no-reclaim and runs the janitor after
/// its budget fold instead. No `source` keeps every staged copy as it is.
fn restage_plugin(
    source: Option<&Path>,
    failed: &mut Vec<String>,
    phases: &mut Vec<PhaseTime>,
) -> bool {
    let agents_bin = fno_agent_bin();
    if let Some(source) = source {
        let started = Instant::now();
        let args: Vec<String> = [
            "plugin-install".into(),
            "--restage".into(),
            "--source".into(),
            source.to_string_lossy().into_owned(),
        ]
        .to_vec();
        let code = run_inherit(&agents_bin, &args);
        phases.push(PhaseTime {
            name: "plugin restage",
            took: started.elapsed(),
        });
        if code != 0 {
            eprintln!("fno update: WARNING: post-install plugin restage exited {code}; continuing");
            failed.push("post-install plugin restage".into());
        }
    }
    // It copies once and answers "already ran" after that.
    let code = run_inherit(&agents_bin, &["state".into(), "trust-copy".into()]);
    if code != 0 {
        eprintln!("fno update: WARNING: the trust store copy exited {code}; continuing");
        failed.push("trust store copy".into());
    }
    let started = Instant::now();
    if let Some(code) = move_codex_release_pin(&agents_bin) {
        phases.push(PhaseTime {
            name: "codex release pin",
            took: started.elapsed(),
        });
        if code != 0 {
            failed.push("post-install codex release pin".into());
        }
    }
    // A restage keeps the version; codex re-copies its plugin cache only on a
    // forced converge, so the dev-channel marker gates the refresh.
    let codex_source = source.filter(|_| codex_channel().as_deref() == Some("dev"));
    if let Some(source) = codex_source {
        let started = Instant::now();
        let args: Vec<String> = [
            "plugin-install".into(),
            "codex".into(),
            "--force".into(),
            "--no-reclaim".into(),
            "--source".into(),
            source.to_string_lossy().into_owned(),
        ]
        .to_vec();
        let code = run_inherit(&agents_bin, &args);
        phases.push(PhaseTime {
            name: "codex refresh",
            took: started.elapsed(),
        });
        if code != 0 {
            eprintln!("fno update: WARNING: post-install codex refresh exited {code}; continuing");
            failed.push("post-install codex refresh".into());
        }
    }
    codex_source.is_some()
}

/// Move the Codex release channel's pin to the release `agents_bin` ships, and
/// return its exit code. Codex syncs no release copy by itself, so only an
/// update moves it. None on any other channel.
pub(crate) fn move_codex_release_pin(agents_bin: &Path) -> Option<i32> {
    if codex_channel().as_deref() != Some("release") {
        return None;
    }
    let args: Vec<String> = ["plugin-install".into(), "codex".into(), "--release".into()].to_vec();
    let code = run_inherit(agents_bin, &args);
    if code != 0 {
        eprintln!("fno update: WARNING: post-install codex release pin exited {code}; continuing");
    }
    Some(code)
}

/// The channel in `$CODEX_HOME/footnote/plugin-channel.json` (env, else
/// ~/.codex). None when unreadable: no refresh then.
fn codex_channel() -> Option<String> {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".codex"));
    let text = std::fs::read_to_string(home.join("footnote").join("plugin-channel.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.get("channel")?.as_str().map(str::to_string)
}

/// The uv tool dir, or None. Resolved the way uv resolves it (UV_TOOL_DIR,
/// then the XDG data dir) and never by exec'ing uv: the census runs behind
/// everyday commands, and the no-python strace gate fails an attempted exec
/// of uv even when uv is absent (ENOENT is still a Python leg).
fn uv_tool_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("UV_TOOL_DIR") {
        let p = PathBuf::from(d);
        return (!p.as_os_str().is_empty()).then_some(p);
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().join(".local").join("share"));
    Some(data.join("uv")).filter(|p| p.is_dir())
}

/// Acquire the machine-global update claim. Held means another session is
/// updating fno right now: the loser's update either already landed (the
/// marker reads this run's rev) or is under way, so it JOINS that run and
/// exits with its result. It never starts a second install.
fn acquire_update_claim(rev: Option<&str>) -> Result<(), i32> {
    let args = update_claim_acquire_args(std::process::id());
    match run_bounded(&fno_agent_bin(), &args, Duration::from_secs(60), None) {
        Ok((0, _, _)) => Ok(()),
        Ok((1, out, _err)) => {
            let held: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
            let peer = held
                .get("holder")
                .and_then(Value::as_str)
                .unwrap_or("another session");
            let marker = read_marker(&installed_rev_file());
            if let Some(rev) = rev {
                if marker.as_deref() == Some(rev) {
                    println!(
                        "fno update: revision {rev} already landed by another session; nothing to do."
                    );
                    return Err(0);
                }
            }
            let Some(pid) = update_holder_pid(peer) else {
                println!(
                    "fno update: another session is updating fno right now (claim held by {peer}); skipping. Re-run once it finishes."
                );
                return Err(0);
            };
            Err(join_running_update(pid))
        }
        Ok((code, _out, err)) => {
            eprintln!("{}", claim_helper_exit_message(code, &err));
            Err(1)
        }
        Err(e) => {
            eprintln!("fno update: the update:fno claim helper did not complete: {e}");
            Err(1)
        }
    }
}

/// The diagnostic for an acquire that finished with an unhandled exit code:
/// the code and the helper's own stderr, in the same shape the source-pin
/// caller prints its cause. The catch-all this replaces folded every refusal
/// into "the claim file is corrupt", which sent the operator hunting a
/// corrupt lock that was never corrupt.
fn claim_helper_exit_message(code: i32, stderr: &str) -> String {
    let head: String = stderr.trim().chars().take(200).collect();
    if head.is_empty() {
        // retired-ok: a failure message naming the helper that failed, not a runnable command
        return format!("fno update: the update:fno claim helper exited {code}");
    }
    // retired-ok: same failure message, carrying the helper's own stderr
    format!("fno update: the update:fno claim helper exited {code}\ncause: {head}")
}

/// The acquire argv for the update claim held by process `pid`. The claim's
/// liveness pid is the update itself, stamped `holder-process`: left unset,
/// acquire anchors it to the calling harness session, and a killed or
/// finished update then held the claim for as long as that session lived.
pub(crate) fn update_claim_acquire_args(pid: u32) -> Vec<String> {
    [
        "claim",
        "acquire",
        UPDATE_CLAIM_KEY,
        "--holder",
        &format!("fno-update-pid{pid}"),
        "--pid",
        &pid.to_string(),
        "--pid-provenance",
        "holder-process",
        "--reason",
        "machine-global install guard (tool env + cargo bins)",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// The pid in an update claim holder (`fno-update-pid<N>`), or None for any
/// other holder.
pub(crate) fn update_holder_pid(holder: &str) -> Option<u32> {
    holder.strip_prefix("fno-update-pid")?.parse().ok()
}

/// Wait for the update that holds the claim, then exit with its result. A
/// second update used to refuse, or before that, wait 52 minutes on cargo's
/// build-dir lock and never say for whom.
fn join_running_update(pid: u32) -> i32 {
    const JOIN_BOUND: Duration = Duration::from_secs(30 * 60);
    let deadline = Instant::now() + JOIN_BOUND;
    // The probe reads liveness without a signal; EPERM still means alive.
    let alive = || Pid::new(pid).is_some_and(|p| p.exists());
    // A dead holder ran nothing this joiner can wait on: the journal's last
    // row belongs to some earlier update, so it proves nothing about now.
    if !alive() {
        eprintln!(
            "fno update: the update claim names pid {pid}, which is gone; the stale claim frees on its TTL. Re-run then."
        );
        return 1;
    }
    println!("fno update: joining the running update (pid {pid}); waiting for it to finish");
    while alive() {
        if Instant::now() >= deadline {
            eprintln!(
                "fno update: the update (pid {pid}) is still running after 30 minutes; stopped waiting"
            );
            return 1;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let outcome = last_update_event()
        .and_then(|e| e.get("type").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    if outcome == "fno_update_installed" {
        println!("fno update: the update (pid {pid}) installed; nothing left to do.");
        0
    } else {
        eprintln!(
            "fno update: the update (pid {pid}) ended without an install ({}); re-run to retry.",
            if outcome.is_empty() {
                "no journal row"
            } else {
                outcome.as_str()
            }
        );
        1
    }
}

/// Release the machine-global claim on exit; best-effort, the stale-reclaim
/// heals a missed release.
fn release_update_claim() {
    let holder = format!("fno-update-pid{}", std::process::id());
    let args: Vec<String> = [
        "claim".into(),
        "release".into(),
        UPDATE_CLAIM_KEY.into(),
        "--holder".into(),
        holder,
    ]
    .to_vec();
    if let Ok((code, _out, err)) =
        run_bounded(&fno_agent_bin(), &args, Duration::from_secs(60), None)
    {
        if code != 0 {
            eprintln!("fno update: claim release exited {code}: {}", err.trim());
        }
    }
}

/// A release install has no source to rebuild from: the pin resolved nothing
/// and no source update ever wrote the installed-rev marker. A mistyped
/// `--source` answers `invalid_override` and stays a refusal.
pub(crate) fn is_release_install(pin: &Value, installed_rev: Option<&str>) -> bool {
    pin.get("eligibility").and_then(Value::as_str) == Some("no_source") && installed_rev.is_none()
}

/// The bridge hook `main` calls before any door: a wheel install that has
/// not yet moved runs the move here and execs the binary front door with
/// this argv. Lives on the update surface module so the bin target reaches
/// a pub(crate) helper through the pub API.
pub fn first_run_move(args: &[std::ffi::OsString]) {
    crate::release_install::first_run_move(args);
}

/// The floor gate `main` runs after the bridge hook: see release_install.
pub fn floor_refusal(args: &[std::ffi::OsString]) -> Option<String> {
    crate::release_install::floor_refusal(args)
}

/// The install channel comes from the receipt (the running exe beside its uv
/// receipt), never from the cwd. A wheel or binary install run inside any
/// footnote checkout follows the release path even when the pin resolved that
/// checkout: the 2026-11-06 repro saw such a run fast-forward the checkout
/// the shell sat in, replace the wheel's links, and leave fno-agent missing.
/// Deliberate input (`--source`, `$FNO_SOURCE`) and a source-channel exe keep
/// the source path, so only the cwd-derived pin origin yields.
pub(crate) fn receipt_channel_wins(
    channel: &crate::release_install::InstallChannel,
    pin_origin: Option<&str>,
) -> bool {
    matches!(
        channel,
        crate::release_install::InstallChannel::Wheel { .. }
            | crate::release_install::InstallChannel::Binary
    ) && pin_origin == Some("checkout")
}

/// Whether `run` takes the release path for this install: the receipt channel
/// wins over the cwd pin, or a release install has no source and no marker.
/// An unknown channel never takes it: `run` refuses a no-source install of that
/// kind and keeps the source path for the rest.
fn pin_origin(pin: Option<&Value>) -> Option<&str> {
    pin.and_then(|p| p.get("origin")).and_then(Value::as_str)
}

pub(crate) fn release_world(
    channel: &crate::release_install::InstallChannel,
    pin: Option<&Value>,
    installed_rev: Option<&str>,
) -> bool {
    if matches!(channel, crate::release_install::InstallChannel::Other) {
        return false;
    }
    receipt_channel_wins(channel, pin_origin(pin))
        || pin.is_some_and(|p| is_release_install(p, installed_rev))
}

fn channel_label(channel: &crate::release_install::InstallChannel) -> &'static str {
    match channel {
        crate::release_install::InstallChannel::Wheel { .. } => "wheel",
        crate::release_install::InstallChannel::Binary => "binary",
        crate::release_install::InstallChannel::Other => "other",
    }
}

/// The one guidance line for a release install. It names the release command
/// and no pending source install, a wire bump, or a checkout's distance.
pub(crate) fn release_guidance(running: &str, shells: u64, shells_known: bool) -> String {
    let shells_label = if shells_known {
        format!("{shells} live shell(s)")
    } else {
        "an unknown number of live shells".to_string()
    };
    format!("release install {running} - `fno update` installs the newest release; the check does not touch {shells_label}")
}

/// Run the command for one argv tail (`update ...` minus the leading
/// word). Returns the process exit code.
pub fn run(rest: &[std::ffi::OsString]) -> i32 {
    let started = Instant::now();
    if rest.iter().any(|a| a == "--help" || a == "-h") {
        println!("{UPDATE_USAGE}");
        return 0;
    }
    let flags = match parse_args(rest) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("fno update: {e}");
            return 2;
        }
    };
    if flags.no_restart {
        NO_RESTART.set(()).ok();
    }
    if let Some(dir) = flags.adopt.as_ref() {
        if flags.check
            || flags.source.is_some()
            || flags.published
            || flags.rust
            || flags.no_rust
            || flags.force
            || flags.dry_run
            || flags.no_restart
        {
            eprintln!("fno update: --adopt takes no other flag");
            return 2;
        }
        return crate::release_install::adopt_release(dir);
    }
    if flags.check {
        if flags.dry_run || flags.rust || flags.force {
            eprintln!("--check cannot be combined with --dry-run, --rust, or --force");
            return 2;
        }
        return run_check(flags.source.as_deref());
    }
    if flags.rust && flags.no_rust {
        eprintln!("fno update: --rust and --no-rust are mutually exclusive");
        return 2;
    }
    if flags.published && (flags.no_rust || flags.check) {
        eprintln!("fno update: --published moves both halves to one rev; it cannot combine with --no-rust or --check");
        return 2;
    }
    // One install mode per machine: the census refuses a machine whose fno
    // binaries live under more than one install root. That mixed shape is
    // how a release update clobbered a newer source build (a stale channel
    // marker kept answering "binary" long after the machine moved to a
    // source install). A wiring-only site (symlinks into one root) never
    // trips it. --check stays read-only and reports through the payload;
    // --force updates anyway.
    if !flags.force {
        let sites = install_census();
        if let Some(line) = mixed_install_roots(&sites) {
            eprintln!("fno update: FAILED: {line}");
            for site_line in census_lines(&sites) {
                eprintln!("  {site_line}");
            }
            eprintln!(
                "keep the PATH winner's root, remove or relink the rest, then re-run; --force updates anyway"
            );
            return 1;
        }
    }
    if target_in_progress() && !flags.force {
        eprintln!("{GUARD_MSG}");
        return 1;
    }
    if stopped_by_hold(flags.dry_run) {
        return 1;
    }
    let pin = match resolve_source_pin(flags.source.as_deref()) {
        Ok(pin) => pin,
        Err(cause) => {
            eprintln!("{SOURCE_PIN_UNAVAILABLE}");
            eprintln!("cause: {cause}");
            return 1;
        }
    };
    let channel = crate::release_install::current_channel();
    if receipt_channel_wins(&channel, pin_origin(Some(&pin))) {
        return crate::release_install::update(&channel, flags.dry_run, flags.force);
    }
    if is_release_install(&pin, read_marker(&installed_rev_file()).as_deref()) {
        return match &channel {
            crate::release_install::InstallChannel::Other => {
                eprintln!("fno update: FAILED: this fno is neither a release install nor a source checkout. Install the release with: curl -fsSL https://fno.sh | sh");
                1
            }
            _ => crate::release_install::update(&channel, flags.dry_run, flags.force),
        };
    }
    if pin.get("decision").and_then(Value::as_str) == Some("refuse") {
        eprintln!(
            "{}",
            pin.get("refusal")
                .and_then(Value::as_str)
                .unwrap_or("source checkout refused")
        );
        return 1;
    }
    if let Some(warning) = pin.get("warning").and_then(Value::as_str) {
        eprintln!("{warning}");
    }
    let Some(path_str) = pin.get("path").and_then(Value::as_str) else {
        eprintln!("{SOURCE_PIN_UNAVAILABLE}");
        return 1;
    };
    let mut resolved = PathBuf::from(path_str);
    println!("Reinstalling fno from {}", resolved.display());

    let mut failed: Vec<String> = Vec::new();
    let mut phases: Vec<PhaseTime> = Vec::new();
    let mut rev = source_rev(&resolved);

    if flags.dry_run {
        let _ = sync_source_checkout(&resolved, true);
        let mut last_green_crates: Option<String> = None;
        if flags.published {
            match resolve_last_green(&resolved, flags.published_rev.as_deref()) {
                Ok(Some((r, crates))) => {
                    let dir = last_green_source(&resolved);
                    println!(
                        "Would check out the last green rev {} (crates {}) at {}",
                        &r[..r.len().min(12)],
                        &crates[..crates.len().min(12)],
                        dir.display()
                    );
                    resolved = dir;
                    last_green_crates = Some(crates);
                }
                Ok(None) => {
                    println!("--published: the source rev is published; a plain update installs it")
                }
                Err(why) => {
                    eprintln!("fno update: --published refused: {why}");
                    return 1;
                }
            }
        }
        // The rust leg still prints its plan here (a dry run states
        // everything an update would do); it EXECUTES only below, under the
        // claim. A dry run writes NOTHING. The last green checkout does not
        // exist yet, so its plan is the tarball it would deploy.
        if let Some(crates) = &last_green_crates {
            let _ = deploy_prebuilt(crates, &install_dir(), true);
        } else if !flags.no_rust {
            refresh_rust_bins(&resolved, flags.rust, true, &mut failed, true);
        }
        println!(
            "Would run: fno-agent pr-watch refresh, then restage the plugin from {}, or from the binary's own build when the binary trails it",
            resolved.display()
        );
        return 0;
    }

    // Machine-global mutations start here (the cargo bins), so this is where
    // the machine-scoped guard belongs.
    if let Err(code) = acquire_update_claim(rev.as_deref()) {
        return code;
    }
    // Under the claim: a second update must never move the tree that the
    // claim holder's cargo is building from.
    if let Err(refusal) = sync_source_checkout(&resolved, false) {
        release_update_claim();
        eprintln!("{refusal}");
        return 1;
    }
    rev = source_rev(&resolved);

    // --published swaps the source for a detached checkout of the newest rev
    // CI published, so the rust bins and the plugin stage both
    // come from that one rev. The pinned source checkout stays as it is.
    let mut last_green: Option<String> = None;
    if flags.published {
        let pin = flags.published_rev.as_deref();
        let staged = resolve_last_green(&resolved, pin).and_then(|found| match found {
            None => Ok(None),
            Some((r, crates)) => stage_last_green(&resolved, &r).map(|dir| Some((r, crates, dir))),
        });
        match staged {
            Ok(None) => println!(
                "fno update: --published: the source already sits on a published rev; installing it as usual"
            ),
            Ok(Some((r, crates, dir))) => {
                let why = if pin.is_some() {
                    "the pinned published build"
                } else {
                    "the source tip has no published build yet"
                };
                println!(
                    "fno update: --published: installing rev {} (crates {}) from {}; {why}",
                    &r[..r.len().min(12)],
                    &crates[..crates.len().min(12)],
                    dir.display()
                );
                if let Some(installed) = read_marker(&installed_rev_file()) {
                    if installed != r && published_is_older(&dir, &r, &installed) == Some(true) {
                        println!(
                            "fno update: --published: moved back from the installed rev {}",
                            &installed[..installed.len().min(12)]
                        );
                    }
                }
                resolved = dir;
                rev = Some(r.clone());
                last_green = Some(r);
            }
            Err(why) => {
                release_update_claim();
                eprintln!("fno update: --published refused: {why}");
                return 1;
            }
        }
    }

    // The lifecycle journal opens here, matching the deleted Python leg:
    // started after the claim, built on the rust leg's own verdict,
    // installed or failed at the end. The install-build mark rides every
    // cargo child from here on, so the test-run doors admit the update's
    // own builds past the tests hold and the worker slots.
    let old_rev = read_marker(&installed_rev_file());
    let started_fields: Vec<(&str, String)> = {
        let mut f: Vec<(&str, String)> = Vec::new();
        if let Some(r) = &rev {
            f.push(("new_rev", r.clone()));
        }
        if let Some(o) = &old_rev {
            f.push(("old_rev", o.clone()));
        }
        f.push(("source_path", resolved.to_string_lossy().into_owned()));
        f
    };
    journal_call("started", &started_fields, None);
    std::env::set_var("FNO_INSTALL_BUILD", "1");

    let mut rust_outcome: Option<String> = None;
    let mut claim_refusals: Vec<String> = Vec::new();
    if !flags.no_rust {
        let rust_started = Instant::now();
        rust_outcome = Some(refresh_rust_bins(
            &resolved,
            flags.rust,
            false,
            &mut failed,
            flags.force || flags.published,
        ));
        phases.push(PhaseTime {
            name: "rust bins",
            took: rust_started.elapsed(),
        });
        // These outcomes left the rust bins uninstalled: the leg named its
        // reason on stderr, and the update must not pass as healthy on top
        // of it. "fresh" proved the bins current; these three installed
        // nothing.
        if matches!(
            rust_outcome.as_deref(),
            Some("waiting-ci") | Some("skipped-no-origin") | Some("skipped-no-cargo")
        ) {
            failed.push(format!(
                "rust bins installed nothing ({})",
                rust_outcome.as_deref().unwrap_or_default()
            ));
        }
        // These three leave the bins at a rev other than the source's. An
        // "installed <source rev>" row and mail would name a build the
        // binaries do not carry, so the update fails and names the rev the
        // client reports.
        if let Some(o @ ("installed-newest-published" | "newest-published-current" | "partial")) =
            rust_outcome.as_deref()
        {
            let carried = cargo_installed_bin()
                .map(|b| crate::install::downgrade_guard::probe_rev(&b))
                .unwrap_or_else(|| "unknown".into());
            failed.push(format!(
                "rust bins trail the source ({o}): fno-agent carries {}, source is {}",
                carried.get(..12).unwrap_or(&carried),
                rev.as_deref()
                    .map_or("unknown", |r| r.get(..12).unwrap_or(r))
            ));
        }
        // The install claim probes what the machine actually picks up -
        // PATH first, then the cargo bin, the anchors doctor reads - not
        // the bindir the leg verified. A deploy into a shadowed or scoped
        // root proves fresh there while the machine's real bins never
        // move; the claim fails here instead of mailing an install the
        // machine does not carry. 2026-11-21: four `installed` mails in
        // one day while the PATH binary stayed on the morning build and
        // the marker froze at the previous rev.
        if matches!(
            rust_outcome.as_deref(),
            Some("refreshed") | Some("fresh") | Some("refreshed-no-marker")
        ) && failed.is_empty()
        {
            if let Some(st) = rust_subtree_rev(&resolved) {
                claim_refusals = machine_install_claim_refusals(&st);
                failed.extend(claim_refusals.iter().cloned());
            }
        }
        let built_fields: Vec<(&str, String)> = {
            let mut f: Vec<(&str, String)> = Vec::new();
            if let Some(r) = rust_subtree_rev(&resolved) {
                f.push(("rust_rev", r));
            }
            f.push((
                "outcome",
                if failed.is_empty() { "ok" } else { "failed" }.to_string(),
            ));
            f
        };
        journal_call("built", &built_fields, None);
    }

    // The marker records the rev the binaries now carry, so `fno
    // doctor` can detect installed-vs-source skew. Written only once
    // every binary install proved out: a rust leg that failed, did not
    // converge, or was skipped mid-refresh leaves the marker at the old
    // rev, so the skew stays visible and the next update re-runs.
    let rust_bins_proved = match rust_outcome.as_deref() {
        None => true,
        Some(outcome) => matches!(
            outcome,
            "refreshed"
                | "fresh"
                | "refreshed-no-marker"
                | "skipped-no-crate"
                | "skipped-no-binary"
                | "skipped-no-rev"
        ),
    };
    if rust_bins_proved && !claim_refusals.is_empty() {
        // The claim probe named its refusal through `failed` above; the
        // marker stays at the old rev so the skew stays visible and the
        // next update retries.
        eprintln!("fno update: marker not written: the machine-visible install claim was refused");
    } else if rust_bins_proved {
        if let Some(rev) = &rev {
            if let Err(e) = write_marker(&installed_rev_file(), rev) {
                eprintln!("fno update: WARNING: marker write failed: {e}");
            }
        }
    } else {
        eprintln!(
            "fno update: marker not written: rust bins did not prove current ({})",
            rust_outcome.as_deref().unwrap_or_default()
        );
    }
    // Retire the stale `installed-rust-rev` marker: nothing has written
    // or read it for verdicts in releases (the verdict keys on the
    // binary's self-report), so every surviving copy reads stale
    // forever. Best-effort: its absence is the point, not its removal.
    let _ = std::fs::remove_file(retired_rust_marker_file());
    // A failed pin record is a failed step, never a warning.
    if let Err(e) = record_source_pin(&pin) {
        eprintln!("fno update: ERROR: {e}");
        failed.push("source-pin record".into());
    }
    // The codex dev refresh passes --no-reclaim; the janitor runs after the
    // budget fold below, so a big reclaim never counts against the update.
    let proved = matches!(
        rust_outcome.as_deref(),
        Some("refreshed" | "fresh" | "refreshed-no-marker")
    );
    let codex_refresh_ran = post_install_steps(&resolved, proved, &mut failed, &mut phases);

    release_update_claim();

    // A daemon still on its old build is what `--no-restart` asked for.
    let verdict = if flags.no_restart {
        Ok("the daemon restart is left to the caller".to_string())
    } else {
        daemon_verdict(&fno_agent_bin(), RESTART_FAILURE.get())
    };

    // The journal records the install; the daemon verdict only sets the exit.
    let code = if failed.is_empty() {
        let installed_fields: Vec<(&str, String)> = {
            let mut f: Vec<(&str, String)> = Vec::new();
            // The journal row and the `installed` mail name the build the
            // binaries self-report: the crates rev, which trails HEAD past a
            // docs-only commit. The marker stays on HEAD because every skew
            // read compares it against HEAD.
            let carried = if matches!(
                rust_outcome.as_deref(),
                Some("refreshed" | "fresh" | "refreshed-no-marker")
            ) {
                rust_subtree_rev(&resolved).or_else(|| rev.clone())
            } else {
                rev.clone()
            };
            if let Some(r) = carried {
                f.push(("new_rev", r));
            }
            if let Some(o) = &old_rev {
                f.push(("old_rev", o.clone()));
            }
            f
        };
        let front_door = std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        journal_call("installed", &installed_fields, front_door.as_deref());
        0
    } else {
        let mut fields: Vec<(&str, String)> = vec![
            ("rc", "1".to_string()),
            ("reason", failed.join("; ")),
            ("stage", "install".to_string()),
        ];
        if let Some(r) = &rev {
            fields.push(("new_rev", r.clone()));
        }
        journal_call("failed", &fields, None);
        1
    };
    // An update finishes in 60 seconds (user order 2026-10-09). User order
    // 2026-11-12 retires the exit: an overrun prints a WARN naming where the
    // time went and never fails the exit when every install step succeeded.
    // The failed-step list stays the only exit-1 voice, so `fno update &&
    // fno restart` still restarts after a slow-but-healthy install.
    let took = started.elapsed();
    if took.as_secs() > UPDATE_BUDGET_SECS {
        eprintln!(
            "fno update: WARNING: took {}s against the {}s budget: {}",
            took.as_secs(),
            UPDATE_BUDGET_SECS,
            phase_breakdown(&phases, took)
        );
    }
    // The janitor runs after the budget fold: a big reclaim (6.3 GB measured)
    // is the janitor's time, not the update's. Best-effort, bounded: its
    // failure never fails the update (the inline chain ignored it too), and
    // the receipt lives in <state>/state/reclaim/last-run.json.
    if codex_refresh_ran {
        for line in run_janitor() {
            println!("{line}");
        }
    }
    // One summary line, always last: the daemon verdict, then any failed step.
    // A skipped rust leg installed nothing, so the line says so.
    let skipped = match rust_outcome.as_deref() {
        Some(o) if o.starts_with("skipped-") => format!("; rust bins skipped ({o})"),
        _ => String::new(),
    };
    match &verdict {
        Ok(line) if failed.is_empty() => match &last_green {
            Some(r) => println!(
                "fno update: done; last green rev {}; {line}{skipped}.",
                &r[..r.len().min(12)]
            ),
            None => println!("fno update: done; {line}{skipped}."),
        },
        Err(line) if failed.is_empty() => eprintln!("fno update: FAILED: installed, but {line}."),
        Ok(line) | Err(line) => {
            eprintln!("fno update: FAILED step(s): {}; {line}.", failed.join(", "))
        }
    }
    if verdict.is_err() || !failed.is_empty() {
        1
    } else {
        code
    }
}

/// The cleanup at the end of an update. Its output stays out of the update's,
/// except the lines about work it left for a person.
pub(crate) fn run_janitor() -> Vec<String> {
    let args: Vec<String> = std::iter::once("reclaim")
        .chain(fno_agent::reclaim::AFTER_INSTALL)
        .map(String::from)
        .collect();
    let ran = run_bounded(&fno_agent_bin(), &args, Duration::from_secs(600), None);
    let out = ran.map(|(_, out, _)| out).unwrap_or_default();
    out.lines()
        .filter(|line| line.starts_with(fno_agent::reclaim::WAITS))
        .map(str::to_string)
        .collect()
}

/// `fno update --check`: readiness as JSON on stdout, exit 0. The
/// single resolver: the TUI (client/update_menu.rs) renders this payload and
/// computes nothing itself. Every input degrades independently, so a broken
/// environment still gets an honest guidance line.
pub fn run_check(source: Option<&Path>) -> i32 {
    let payload = update_readiness(source);
    match serde_json::to_string(&payload) {
        Ok(s) => {
            println!("{s}");
            0
        }
        Err(_) => 1,
    }
}

/// `PROTO_VERSION` from the source checkout's crates/fno-proto/src/lib.rs, one
/// read. None on any read/parse failure: the readiness resolver treats that
/// as a degraded input, never a bogus wire.
fn read_source_wire(source: &Path) -> Option<u32> {
    let proto = source
        .parent()?
        .join("crates")
        .join("fno-proto")
        .join("src")
        .join("lib.rs");
    let text = std::fs::read_to_string(proto).ok()?;
    let line = text
        .lines()
        .find(|l| l.starts_with("pub const PROTO_VERSION: u32 = "))?;
    let digits: String = line
        .trim_start_matches("pub const PROTO_VERSION: u32 = ")
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// Live (`state == "live"`) rows from `fno mux ls --json`, or None on any
/// failure, so the caller can tell "no live servers" from "could not ask".
fn live_mux_rows() -> Option<Vec<Value>> {
    let fno_bin = cargo_installed_mux().or_else(|| on_path("fno"))?;
    let args: Vec<String> = ["mux".into(), "ls".into(), "--json".into()].to_vec();
    let Ok((code, out, _err)) = run_bounded(&fno_bin, &args, Duration::from_secs(5), None) else {
        return None;
    };
    if code != 0 {
        return None;
    }
    let rows: Value = serde_json::from_str(out.trim()).ok()?;
    let arr = rows.as_array()?;
    Some(
        arr.iter()
            .filter(|r| r.get("state").and_then(Value::as_str) == Some("live"))
            .cloned()
            .collect(),
    )
}

/// Up to ten commit subjects between `installed_rev` and source HEAD.
fn changelog_subjects(installed_rev: &str, source: &Path) -> Vec<String> {
    git_in(
        source,
        &[
            "log",
            "--no-merges",
            "--format=%s",
            &format!("{installed_rev}..HEAD"),
        ],
    )
    .map(|out| {
        out.lines()
            .filter(|l| !l.trim().is_empty())
            .take(10)
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default()
}

/// Merged PRs between the installed rev and source HEAD (first-parent
/// merges, the release-notes window); None falls back to the sha pair.
fn source_prs_ahead(installed_rev: &str, source: &Path) -> Option<u64> {
    git_in(
        source,
        &[
            "rev-list",
            "--count",
            "--first-parent",
            "--merges",
            &format!("{installed_rev}..HEAD"),
        ],
    )
    .and_then(|out| out.trim().parse().ok())
}

/// Release notes for the update modal, built by the native leg through the
/// command seam: one line per merged PR between `installed_rev` and source
/// HEAD. None on any failure; the payload never blocks on it.
fn release_notes_payload(installed_rev: &str, source: &Path) -> Option<Value> {
    let body = serde_json::json!({
        "installed_rev": installed_rev,
        "source": source.to_string_lossy(),
    });
    let args: Vec<String> = ["release-notes".into()].to_vec();
    let Ok((code, out, _err)) = run_bounded(
        &fno_agent_bin(),
        &args,
        Duration::from_secs(30),
        Some(&body.to_string()),
    ) else {
        return None;
    };
    if code != 0 {
        return None;
    }
    let v: Value = serde_json::from_str(out.trim()).ok()?;
    v.get("notes").filter(|n| !n.is_null()).cloned()
}

/// One row per long-lived process from `fno-agent census --json`; None when
/// the census itself could not run: a dark census is not an empty machine.
fn running_components() -> Option<Vec<Value>> {
    let args: Vec<String> = ["census".into(), "--json".into()].to_vec();
    let Ok((code, out, _err)) = run_bounded(&fno_agent_bin(), &args, Duration::from_secs(30), None)
    else {
        return None;
    };
    if code != 0 {
        return None;
    }
    let rows: Value = serde_json::from_str(out.trim()).ok()?;
    let arr = rows.as_array()?;
    Some(arr.iter().filter(|r| r.is_object()).cloned().collect())
}

fn wire_label(wires: &[u32]) -> String {
    if wires.is_empty() {
        "unknown".to_string()
    } else {
        wires
            .iter()
            .map(|w| format!("v{w}"))
            .collect::<Vec<_>>()
            .join("/")
    }
}

pub(crate) fn current_but_stale(rev_label: &str, stale: usize, restartable: usize) -> String {
    // The keeper count stays out: the update modal's stale section prints
    // it, and this line rendered it a second time in the same dialog.
    format!(
        "installed {rev_label} is current; {stale} running process(es) are older builds - restart cycles {restartable}",
    )
}

/// The one guidance line, computed rather than authored. Three branches - no
/// bump, bump, degraded - and no fourth. Every branch names a count and a
/// positive outcome; the degraded branch treats an unknown wire as a bump
/// and, when the shell count itself could not be read (a failed mux ls, not
/// just an unreadable wire), says "unknown" rather than a false zero: a
/// count fno never fetched is not evidence of an empty fleet. A degraded
/// input unrelated to the wire must not override a confidently known
/// not-ready state.
#[allow(clippy::too_many_arguments)]
fn build_guidance(
    update_ready: bool,
    revs_known: bool,
    source_rev: Option<&str>,
    wire_known: bool,
    wire_bump: bool,
    running_wires: &[u32],
    source_wire: Option<u32>,
    shells: u64,
    shells_ended: u64,
    shells_known: bool,
    degraded_reason: Option<&str>,
    stale_rows: &[Value],
) -> String {
    let rev_label = source_rev.unwrap_or("unknown");
    let rev_label = &rev_label[..rev_label.len().min(8)];
    let source_label = source_wire
        .map(|w| format!("v{w}"))
        .unwrap_or("unknown".into());
    let running_stale = stale_rows.len();
    let restartable = stale_rows
        .iter()
        .filter(|r| {
            matches!(
                r.get("on_restart").and_then(Value::as_str),
                Some(s) if s.starts_with("restarts") || s.starts_with("cycles")
            )
        })
        .count();
    // A degraded input never overrides a confidently known not-ready state:
    // if both revs were read and match, there is no update to warn about.
    if !update_ready && (revs_known || degraded_reason.is_none()) {
        if running_stale > 0 {
            return current_but_stale(rev_label, running_stale, restartable);
        }
        return format!(
            "up to date at {rev_label} - no update pending, {shells} shell(s) unaffected"
        );
    }
    if let Some(reason) = degraded_reason {
        let shells_label = if shells_known {
            format!("{shells} live shell(s)")
        } else {
            "an unknown number of live shells".to_string()
        };
        let wire_label = if wire_known {
            if wire_bump {
                format!("WIRE BUMP {} -> {source_label}", wire_label(running_wires))
            } else {
                "wire unchanged".to_string()
            }
        } else {
            "wire status unknown, treated as a wire bump".to_string()
        };
        return format!("update check degraded ({reason}) - {wire_label}; {shells_label} at risk");
    }
    if wire_bump {
        return format!(
            "update ready {rev_label} - WIRE BUMP {} -> {source_label} - `fno update && fno restart --mux` ends {shells_ended} shell(s)",
            wire_label(running_wires)
        );
    }
    format!(
        "update ready {rev_label} - wire unchanged ({source_label}) - detach, `fno update`, reattach; {shells} shell(s) survive"
    )
}

/// Compute the readiness payload: whether an install is waiting, whether it
/// would break the mux wire, and the one guidance line an operator sees.
pub(crate) fn update_readiness(source: Option<&Path>) -> Value {
    let mut degraded: Vec<String> = Vec::new();
    let installed_rev = read_marker(&installed_rev_file());
    let pin_result = resolve_source_pin(source);
    let channel = crate::release_install::current_channel();
    // A release install answers for the release path, the one `run` takes.
    // Source-pin rows (rev marker, checkout, PROTO) do not describe it.
    let release = release_world(&channel, pin_result.as_ref().ok(), installed_rev.as_deref());
    if installed_rev.is_none() && !release {
        degraded.push("installed rev marker missing".into());
    }
    let resolved_source = discover_source(source).ok();
    if resolved_source.is_none() && !release {
        degraded.push("source checkout not resolvable".into());
    }
    let pin = match pin_result {
        Ok(pin) => Some(pin),
        Err(cause) => {
            if !release {
                degraded.push(format!("source pin unresolved ({cause})"));
            }
            None
        }
    };
    let gate_refused = pin.as_ref().is_some_and(|p| {
        p.get("path").and_then(Value::as_str).is_some()
            && p.get("decision").and_then(Value::as_str) == Some("refuse")
    });
    let mut src_rev: Option<String> = None;
    if let Some(src) = &resolved_source {
        src_rev = source_rev(src);
        if src_rev.is_none() && !release {
            degraded.push("source rev unreadable".into());
        }
    }
    let update_ready = if gate_refused || release {
        false
    } else {
        installed_rev.is_some() && src_rev.is_some() && installed_rev != src_rev
    };
    let source_wire = if release {
        None
    } else {
        resolved_source.as_ref().and_then(|s| read_source_wire(s))
    };
    if resolved_source.is_some() && source_wire.is_none() && !release {
        degraded.push("source PROTO_VERSION unreadable".into());
    }
    let live = live_mux_rows();
    let shells_known = live.is_some();
    if live.is_none() {
        degraded.push("fno mux ls --json failed".into());
    }
    let live_rows: Vec<Value> = live.unwrap_or_default();
    // Attachability is decided by the SERVER's gate, not the source consts:
    // a pre-floor generation refuses a wire inside [floor, source_wire). The
    // binary's own stale verdict knows that gate; consume it. A live server
    // NEWER than the source is a bump in its own right: installing the
    // source is a downgrade.
    let wire_bump = match source_wire {
        None => true,
        Some(sw) => live_rows
            .iter()
            .any(|r| match r.get("wire_version").and_then(Value::as_i64) {
                None => true,
                Some(w) => match r.get("stale").and_then(Value::as_bool) {
                    Some(s) => s || w > sw as i64,
                    None => w != sw as i64,
                },
            }),
    };
    let shells: u64 = live_rows
        .iter()
        .filter_map(|r| r.get("panes").and_then(Value::as_i64))
        .map(|p| p.max(0) as u64)
        .sum();
    let sessions = live_rows.len() as u64;
    let mut running_wires: Vec<u32> = live_rows
        .iter()
        .filter_map(|r| r.get("wire_version").and_then(Value::as_i64))
        .filter_map(|w| u32::try_from(w).ok())
        .collect();
    running_wires.sort_unstable();
    running_wires.dedup();
    let shells_ended: u64 = if wire_bump && !release { shells } else { 0 };
    let mut changelog: Vec<String> = Vec::new();
    let mut release_notes: Option<Value> = None;
    let mut prs_ahead: Option<u64> = None;
    if let (Some(installed), Some(src), Some(rev), false) = (
        installed_rev.as_deref(),
        resolved_source.as_ref(),
        src_rev.as_deref(),
        release,
    ) {
        changelog = changelog_subjects(installed, src);
        release_notes = release_notes_payload(installed, src);
        prs_ahead = source_prs_ahead(installed, src);
        let _ = rev;
    }
    let census = running_components();
    if census.is_none() {
        degraded.push("running-process census unavailable".into());
    }
    let census_rows: Vec<Value> = census.unwrap_or_default();
    // Census rows: the stale ones become `running`.
    let running_rows: Vec<Value> = census_rows
        .iter()
        .filter(|r| r.get("verdict").and_then(Value::as_str) == Some("stale"))
        .cloned()
        .collect();
    let degraded_reason = if degraded.is_empty() {
        None
    } else {
        Some(degraded.join("; "))
    };
    let install_sites = install_census();
    let mixed_install = mixed_install_roots(&install_sites);
    let guidance = match &pin {
        _ if release => release_guidance(env!("CARGO_PKG_VERSION"), shells, shells_known),
        Some(p)
            if gate_refused
                || (p.get("guidance").and_then(Value::as_str).is_some() && !update_ready) =>
        {
            p.get("guidance")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    format!(
                        "update blocked: {}",
                        p.get("refusal")
                            .and_then(Value::as_str)
                            .unwrap_or("the resolved source failed the source-pin gate")
                    )
                })
        }
        _ if mixed_install.is_some() => {
            // The census names the mixed roots and the PATH winner; the
            // payload's install_sites rows carry the identities, so the
            // guidance stays one line.
            format!(
                "{}; keep the PATH winner's root, remove or relink the install roots",
                mixed_install
                    .as_deref()
                    .unwrap_or("multiple install roots host fno binaries")
            )
        }
        _ if installed_rev.is_none() && resolved_source.is_none() => {
            // Release install (no source, no marker): name the one command
            // that upgrades it instead of inventing a wire bump.
            "no source checkout and no installed-rev marker; a release install refreshes with `fno update`".to_string()
        }
        _ => build_guidance(
            update_ready,
            installed_rev.is_some() && src_rev.is_some(),
            src_rev.as_deref(),
            shells_known && source_wire.is_some(),
            wire_bump,
            &running_wires,
            source_wire,
            shells,
            shells_ended,
            shells_known,
            degraded_reason.as_deref(),
            &running_rows,
        ),
    };
    let subtree = resolved_source.as_ref().and_then(|s| rust_subtree_rev(s));
    let components = match (&resolved_source, &subtree, cargo_installed_bin()) {
        _ if release => Value::Null,
        (Some(src), Some(st), Some(bin)) => component_verdict(
            src,
            st,
            bin.parent().unwrap_or(&bin),
            &bin,
            false,
            Some(true),
        )
        .unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let build_revs = component_build_revs(Some(&components));
    let mixed_line = mixed_component_line(Some(&components));
    let summary = revisions_summary(&build_revs, subtree.as_deref());
    let observed: serde_json::Map<String, Value> = build_revs
        .into_iter()
        .map(|(name, rev)| (name, Value::String(rev)))
        .collect();
    let revisions = serde_json::json!({
        // Every rev this check compared, named side by side: each installed
        // cargo binary's self-reported build rev, the installed-rev marker,
        // the crates/ rev the verdict pins on, and the source checkout's
        // HEAD. `mixed` is null when the verdict could not answer at all, so
        // a dark probe never reads as a clean bill.
        "observed": observed,
        "installed_rev": installed_rev,
        "rust_subtree_rev": subtree,
        "source_rev": src_rev,
        "mixed": if components.is_null() {
            Value::Null
        } else {
            serde_json::json!(mixed_line.is_some())
        },
        "mixed_detail": mixed_line,
        "summary": summary,
    });
    let probes = serde_json::json!({
        "installed_rev": installed_rev,
        "rust_subtree_rev": subtree,
        "source_rev": src_rev,
        "source": resolved_source.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "cargo_bin": cargo_installed_bin().is_some(),
        "cargo_bin_path": cargo_installed_bin().map(|p| p.to_string_lossy().into_owned()),
        "cargo_mux": cargo_installed_mux().is_some(),
        "cargo_mux_path": cargo_installed_mux().map(|p| p.to_string_lossy().into_owned()),
        "components": components,
        "running_components": if census_rows.is_empty() { Value::Null } else { Value::Array(census_rows.clone()) },
        "mux_server_stale": stale_mux_servers(),
    });
    serde_json::json!({
        "update_ready": update_ready,
        "channel": channel_label(&channel),
        "source_pin": pin.filter(|_| !release),
        "last_update_event": last_update_event(),
        "installed_rev": installed_rev,
        "installed_version": env!("CARGO_PKG_VERSION"),
        "source_prs_ahead": prs_ahead,
        "source_rev": src_rev,
        "wire": {
            "running": running_wires,
            "source": source_wire,
            "bump": if release { Value::Null } else { serde_json::json!(wire_bump) },
        },
        "revisions": revisions,
        "shells": if shells_known { serde_json::json!(shells) } else { Value::Null },
        "shells_ended": if shells_known && !release { serde_json::json!(shells_ended) } else { Value::Null },
        "sessions": if shells_known { serde_json::json!(sessions) } else { Value::Null },
        "changelog": changelog,
        "release_notes": release_notes,
        "guidance": guidance,
        "degraded": degraded_reason,
        "running": running_rows,
        "running_stale": running_rows.len(),
        "install_sites": install_sites
            .iter()
            .map(|s| {
                serde_json::json!({
                    "path": s.path.to_string_lossy(),
                    "mode": s.mode,
                    "hosts": s.hosts,
                    "identity": s.identity,
                    "symlink": s.symlink.as_ref().map(|p| p.to_string_lossy()),
                    "path_winner": s.path_winner,
                    "wiring": s.mode == "wiring",
                })
            })
            .collect::<Vec<_>>(),
        "mixed_install": mixed_install,
        "probes": probes,
    })
}

#[cfg(test)]
mod update_claim_diagnostics {
    use super::*;
    #[test]
    fn exit_message_names_the_code_and_the_helpers_stderr() {
        let msg = claim_helper_exit_message(2, "stub: acquire refused: over ceiling\n");
        assert!(msg.contains("exited 2"), "{msg}");
        assert!(msg.contains("acquire refused: over ceiling"), "{msg}");
    }

    #[test]
    fn empty_stderr_prints_no_cause_line() {
        let msg = claim_helper_exit_message(3, "  \n");
        assert!(msg.contains("exited 3"), "{msg}");
        assert!(!msg.contains("cause:"), "{msg}");
    }

    #[test]
    fn long_stderr_is_truncated_like_the_source_pin_cause() {
        let long = "x".repeat(500);
        let msg = claim_helper_exit_message(2, &long);
        let head = msg.lines().next_back().expect("cause line");
        // The head line is "cause: " plus at most 200 stderr chars.
        assert!(head.chars().count() <= 207, "{} ({})", head.len(), msg);
    }

    #[test]
    fn resolve_reply_without_schema_marker_fails_closed() {
        let stale = serde_json::json!({
            "decision": "refuse",
            "eligibility": "no_source",
            "refusal": "Could not locate the fno CLI source.",
        });
        let err = ensure_resolve_dialect(&stale).expect_err("a schema-less reply must refuse");
        assert!(err.contains("schema marker"), "{err}");
        let current = serde_json::json!({ "schema": 1, "decision": "allow" });
        assert!(ensure_resolve_dialect(&current).is_ok());
    }
}

#[cfg(test)]
mod install_census_contracts {
    use super::*;

    fn site(path: &str, mode: &'static str, winner: bool) -> InstallSite {
        InstallSite {
            path: PathBuf::from(path),
            mode,
            hosts: vec!["fno".into(), "fno-agent".into()],
            symlink: None,
            identity: Some("0.4.5 @ 6da9a0603..".into()),
            path_winner: winner,
        }
    }

    #[test]
    fn two_roots_refuse_and_name_both_plus_the_path_winner() {
        let sites = vec![
            site("/Users/t/.cargo/bin", "cargo", true),
            site("/Users/t/.fno/install/bin", "release", false),
        ];
        let line = mixed_install_roots(&sites).expect("two roots refuse");
        assert!(line.contains("/Users/t/.cargo/bin"), "{line}");
        assert!(line.contains("/Users/t/.fno/install/bin"), "{line}");
        assert!(line.contains("one install mode per machine"), "{line}");
        assert!(
            line.contains("PATH resolves to /Users/t/.cargo/bin"),
            "{line}"
        );
    }

    #[test]
    fn one_root_plus_wiring_admits() {
        let sites = vec![
            site("/Users/t/.fno/install/bin", "release", true),
            site("/Users/t/.local/bin", "wiring", false),
        ];
        assert!(mixed_install_roots(&sites).is_none());
    }

    #[test]
    fn site_mode_follows_marker_location_and_links() {
        let cargo = cargo_bin_dir(); // A location-based mode needs the real
                                     // cargo dir; the marker and link arms below use throwaway paths.
        assert_eq!(site_mode(&cargo, None, None), "cargo");
        let tmp = tempfile::tempdir().unwrap();
        let release = tmp.path().join("install/bin");
        assert_eq!(site_mode(&release, None, Some("binary")), "stray");
        // The real install bin needs the real state dir to match, so the
        // marker arm is covered via the release arm's flip side instead:
        // a wiring site is decided purely by the link target's parent.
        let links = tmp.path().join("links");
        let target = tmp.path().join("install/bin/fno");
        assert_eq!(
            site_mode(&links, Some(target.as_path()), Some("binary")),
            "wiring"
        );
    }
}

#[cfg(test)]
mod component_refresh_contracts {
    use super::*;

    /// A stub front door whose `version --json` stamps `rev`: probe_rev
    /// shells it, so the guard sees a real installed rev without building
    /// anything.
    fn stub_front_door(bin_dir: &Path, rev: &str) {
        std::fs::create_dir_all(bin_dir).expect("bin dir");
        crate::write_exec_stub(
            bin_dir,
            "fno",
            &format!("#!/bin/sh\necho '{{\"git_rev\":\"{rev}\"}}'\n"),
        );
    }

    /// One repo at a detached checkout of its OLDER commit: HEAD (the
    /// candidate the source rev read answers) sits behind `newer`, so a bin
    /// stamped `newer` is a downgrade-shaped install.
    fn downgrade_fixture(dir: &Path) -> (String, String) {
        let run = |args: &[&str]| {
            let mut cmd = crate::process_admission::std_command("git");
            cmd.args(args)
                .current_dir(dir)
                .stdout(std::process::Stdio::piped());
            let out = crate::process_admission::std_spawn(&mut cmd)
                .expect("git spawns")
                .wait_with_output()
                .expect("git output");
            assert!(out.status.success(), "git {args:?} failed");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let commit = |msg: &str| {
            let mut cmd = crate::process_admission::std_command("git");
            cmd.args(["commit", "--allow-empty", "-m", msg])
                .current_dir(dir)
                .stdout(std::process::Stdio::piped());
            for (k, v) in [
                ("GIT_AUTHOR_NAME", "t"),
                ("GIT_AUTHOR_EMAIL", "t@t"),
                ("GIT_COMMITTER_NAME", "t"),
                ("GIT_COMMITTER_EMAIL", "t@t"),
            ] {
                cmd.env(k, v);
            }
            let out = crate::process_admission::std_spawn(&mut cmd)
                .expect("git spawns")
                .wait_with_output()
                .expect("git output");
            assert!(out.status.success(), "commit failed");
        };
        run(&["init", "-q", "-b", "main"]);
        commit("c1");
        let base = run(&["rev-parse", "HEAD"]);
        commit("c2");
        let newer = run(&["rev-parse", "HEAD"]);
        run(&["checkout", "-q", "--detach", &base]);
        (base, newer)
    }

    #[test]
    fn the_deliberate_lanes_skip_the_component_refresh_refusal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_, newer) = downgrade_fixture(dir.path());
        stub_front_door(&dir.path().join("bin"), &newer);
        // Without the skip the shape refuses: installed newer, candidate base.
        let why = component_refresh_refusal(dir.path(), dir.path(), "fno", false).expect("refusal");
        assert!(why.contains("is not an ancestor"), "{why}");
        // The deliberate lanes never ask.
        assert!(component_refresh_refusal(dir.path(), dir.path(), "fno", true).is_none());
    }
}
