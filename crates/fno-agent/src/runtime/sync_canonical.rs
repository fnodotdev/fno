//! `sync-canonical`: the post-merge canonical sync, its catch-up sweep, and
//! its staleness alarm in one native command. One JSON payload on stdin
//! (`{"action":"sync"|"catchup"|"staleness","cwd":...,"pr":N?,"fetch":bool?}`),
//! one JSON answer on stdout: always `exit`, `stdout` lines, `stderr` lines;
//! `catchup` adds `outcome`/`pr_number`/`swept`/`detail`/`stale`; `staleness`
//! adds `state`/`markerless`/`behind`/`detail`. The Python module
//! `cli/src/fno/pr/_sync_canonical.py` is the transport around this command.
//!
//! Ported from `_sync_canonical.py` with receipt strings kept verbatim (tests
//! and operators grep them). The merged-PR list reads the REST endpoint, not
//! the GraphQL-backed `gh pr list --json`: the quota broker refuses GraphQL
//! reads at low budget, and that refusal must read as `unknown`, never as
//! health.
//!
//! Burst handling: a merge that loses the single-flight race writes a
//! pending marker, and the running winner re-pulls once at the end - one chain
//! per burst, canonical left at the newest head, the buildable delta left to
//! the next catch-up sweep. The chain's own cargo install holds the
//! `test:priority` claim so the deploy does not queue behind worker test
//! builds, and every chain run appends one line to
//! `.fno/post-merge-sync-receipt.jsonl`.

use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

// Long enough to cover a slow sync (build + restart), short enough that a
// crashed holder's lock recovers within one coffee break.
const CLAIM_TTL_MS: i64 = 30 * 60 * 1000;
// Bounds every gh probe: this runs inside the reconcile sweep and the doctor
// report, and a hung gh must not wedge them.
const PROBE_TIMEOUT_SECS: u64 = 30;
// Backstop for a genuinely stuck sync_command; generous (pull + update +
// restart can be slow) and well inside the 30m claim TTL.
const SYNC_COMMAND_TIMEOUT_SECS: u64 = 600;
// gh page size. The window filter is what actually bounds the sweep; this
// only caps the wire network payload for a very busy week.
const CATCHUP_GH_LIMIT: usize = 50;
// Cap captured output echoed in a failure receipt: a pull/update/build can
// spew megabytes, and the receipt is a diagnostic line, not a log sink.
const CAPTURE_TAIL_CHARS: usize = 2000;
// Canonical-wide, NOT per-SHA: the claim's job is that two `fno agent
// restart`s never overlap in one checkout. Exactly-once-per-SHA is the
// marker's job.
const FLIGHT_KEY: &str = "post-merge-sync";
// Where a race loser records its merge so the running winner re-pulls it once
// at the end instead of the burst waiting for the next catch-up sweep.
const PENDING_SUBDIR: &str = "post-merge-sync-pending";
// TTL for the sync's own `test:priority` hold, same shape the priority door
// documents (`worktree:<checkout>` holder, pid-unavailable, 30m).
const PRIORITY_LANE_TTL_MS: i64 = 30 * 60 * 1000;
// Bounds the end-of-run re-pull: a git pull over the network, not the whole
// chain (which the sync_command timeout covers).
const RE_PULL_TIMEOUT_SECS: u64 = 120;
// How long the chain waits for CI to publish the merged crates rev. A build
// lands 20 to 25 minutes after its merge; the bound keeps a run of crates
// merges from starving the pull. Past it the chain runs without its update
// leg, and doctor update holds python until the build lands.
const BUILD_WAIT_MAX_MINS: i64 = 60;
// The first-wait stamp, beside the markers: one file per checkout, so the
// bound counts from the oldest merge still waiting, not the newest.
const BUILD_WAIT_FILE: &str = "post-merge-sync-build-wait";
// The release the update leg downloads from. update_prebuilt.rs in the fno
// crate reads the same asset name, platform names and env override.
const DEFAULT_RELEASE_REPO: &str = "fnodotdev/fno";

type GhRun = Rc<dyn Fn(&[String], &Path) -> Result<String, GhErr>>;
type GitOrigin = Rc<dyn Fn(&Path) -> Option<String>>;
type ShellRun = Rc<dyn Fn(&str, &Path) -> ShellOutcome>;
type GitPull = Rc<dyn Fn(&Path) -> Result<String, String>>;
type Check = Rc<dyn Fn(&Value) -> Value>;
type Now = Rc<dyn Fn() -> DateTime<Utc>>;
type BuildProbe = Rc<dyn Fn(&Path, &str) -> Build>;

/// The seams the ported logic runs through; `real()` wires the live
/// implementations. No trait hierarchy, seven boxed closures.
pub(crate) struct Deps {
    pub gh: GhRun,
    pub git_origin: GitOrigin,
    pub shell: ShellRun,
    pub git_pull: GitPull,
    pub check: Check,
    pub now: Now,
    pub build: BuildProbe,
}

/// Whether CI has published the binaries for a merge's crates/ rev.
pub(crate) enum Build {
    Published,
    /// Not up yet; carries the crates rev the chain waits on.
    Pending(String),
    /// The probe could not answer; carries why.
    Unknown(String),
}

pub(crate) enum GhErr {
    /// gh is not on PATH (spawn failure); the skip exit-0 contract.
    Missing,
    /// gh ran and failed; the detail names the exit and the stderr tail so a
    /// failure never reports under a misleading cause.
    Failed(String),
}

pub(crate) struct ShellOutcome {
    code: i32,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

struct PostMergeCfg {
    sync_command: String,
    sync_paths: Vec<String>,
    auto_run: bool,
    catchup_window_days: i64,
    sync_stale_hours: f64,
}

#[derive(Clone)]
struct Markerless {
    number: u64,
    sha: String,
    merged_at: String,
}

struct Staleness {
    state: String,
    markerless: Vec<Markerless>,
    behind: Option<u64>,
    detail: String,
}

/// Read the `[post_merge]` config table, or the defaults when absent.
fn read_config(cwd: &Path) -> PostMergeCfg {
    let table = crate::agents_config::config_table_merged(cwd, &["post_merge"]);
    let get = |k: &str| table.as_ref().and_then(|t| t.get(k));
    PostMergeCfg {
        sync_command: get("sync_command")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        sync_paths: get("sync_paths")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        auto_run: get("auto_run").and_then(|v| v.as_bool()).unwrap_or(false),
        catchup_window_days: get("catchup_window_days")
            .and_then(|v| v.as_integer())
            .unwrap_or(3),
        sync_stale_hours: get("sync_stale_hours")
            .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
            .unwrap_or(24.0),
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn is_update_leg(t: &str) -> bool {
    t == "fno update"
        || t.starts_with("fno update ")
        || t == "fno doctor update"
        || t.starts_with("fno doctor update ")
}

/// A sync_command leg that compiles, or an update leg while CI has not
/// published the merged rev: such a leg can only fall back to a local
/// compile, so it is dropped by name. Once the build is published, the
/// update leg downloads it and stays.
fn is_compile_leg(leg: &str, published: bool) -> bool {
    let t = leg.trim();
    (!published && is_update_leg(t)) || t == "cargo install" || t.starts_with("cargo install ")
}

/// Split an `&&` chain, drop the compile legs, rejoin the rest. Returns the
/// runnable remainder (possibly empty) and what was dropped, so the caller
/// names each loss.
fn strip_compile_legs(cmd: &str, published: bool) -> (String, Vec<String>) {
    let mut kept: Vec<String> = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    for leg in cmd.split("&&") {
        if is_compile_leg(leg, published) {
            dropped.push(leg.trim().to_string());
        } else {
            kept.push(leg.trim().to_string());
        }
    }
    (kept.join(" && "), dropped)
}

fn synced_marker(canonical: &Path, sha: &str) -> PathBuf {
    canonical.join(".fno").join("post-merge-synced").join(sha)
}

fn sha12(sha: &str) -> String {
    sha.chars().take(12).collect()
}

fn tail(text: &str) -> String {
    // A char boundary can sit inside the last window, so walk back to one
    // rather than panic on a multi-byte char split.
    let mut start = text.len().saturating_sub(CAPTURE_TAIL_CHARS);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    if start > 0 {
        format!("...{}", &text[start..])
    } else {
        text.to_string()
    }
}

// The glob matcher moved to the fno crate (crates/fno/src/glob.rs) so the
// rule triggers match on the same fnmatch everywhere; the wave.rs callers
// keep this path.
pub(crate) use crate::glob::fnmatch;

fn write_marker(marker: &Path, stderr: &mut Vec<String>) {
    // Best-effort: the sync already ran, so a marker failure only makes the
    // next sweep re-run (safe direction). A failure is signalled so the
    // operator can see WHY the sync re-runs each sweep rather than it
    // looking like normal.
    if let Some(dir) = marker.parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            push_marker_err(e, stderr);
            return;
        }
    }
    if let Err(e) = std::fs::File::create(marker) {
        push_marker_err(e, stderr);
    }
}

fn push_marker_err(e: std::io::Error, stderr: &mut Vec<String>) {
    stderr.push(format!(
        "post-merge sync: marker write failed ({e}); will re-run next sweep"
    ));
}

fn pending_dir(canonical: &Path) -> PathBuf {
    canonical.join(".fno").join(PENDING_SUBDIR)
}

/// The race loser's dirty mark: one file per unsynced merge SHA. Best-effort
/// the same way `write_marker` is - the cost of a lost mark is one burst the
/// next catch-up sweep still covers.
fn write_pending(canonical: &Path, sha: &str, stderr: &mut Vec<String>) {
    let dir = pending_dir(canonical);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        stderr.push(format!(
            "post-merge sync: pending marker write failed ({e}); the running sync will not re-pull"
        ));
        return;
    }
    if let Err(e) = std::fs::File::create(dir.join(sha)) {
        stderr.push(format!(
            "post-merge sync: pending marker write failed ({e}); the running sync will not re-pull"
        ));
    }
}

/// The winner's end-of-run re-pull: one `git pull --ff-only` when losers
/// marked merges during this run, then the marks clear. A failed re-pull
/// keeps them (the next sweep retries); the pending merges' synced markers
/// stay UNWRITTEN either way, so a buildable merge still gets its full chain
/// from the next catch-up sweep - the re-pull only converges HEAD.
fn drain_pending(
    deps: &Deps,
    canonical: &Path,
    stdout: &mut Vec<String>,
    stderr: &mut Vec<String>,
) -> u64 {
    let dir = pending_dir(canonical);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut shas: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        // Only merge-SHA-shaped names count: a stray file in the dir (Finder
        // drops .DS_Store) is neither a merge nor ours to delete.
        .filter(|name| name.len() == 40 && name.chars().all(|c| c.is_ascii_hexdigit()))
        .collect();
    if shas.is_empty() {
        return 0;
    }
    shas.sort();
    let count = shas.len() as u64;
    match (deps.git_pull)(canonical) {
        Ok(head) => {
            for sha in &shas {
                let _ = std::fs::remove_file(dir.join(sha));
            }
            let head_note = if head.is_empty() {
                String::new()
            } else {
                format!(", head {}", sha12(&head))
            };
            stdout.push(format!(
                "post-merge sync: re-pulled {count} pending merge(s){head_note}"
            ));
            count
        }
        Err(detail) => {
            stderr.push(format!(
                "post-merge sync: re-pull failed ({detail}); {count} pending marker(s) kept, next sweep retries"
            ));
            0
        }
    }
}

/// One JSON line per chain run: the durable receipt for a DETACHED sync whose
/// stdout nobody reads. Best-effort; a write failure is signalled, never
/// fatal - the exit line on the caller's stderr already names the outcome.
fn append_receipt(
    deps: &Deps,
    canonical: &Path,
    pr: u64,
    sha: &str,
    exit: i32,
    timed_out: bool,
    re_pulled: u64,
    failure_tail: Option<&str>,
    stderr: &mut Vec<String>,
) {
    use std::io::Write;
    let ts = (deps.now)().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut receipt = json!({
        "ts": ts,
        "pr": pr,
        "sha": sha12(sha),
        "exit": exit,
        "timed_out": timed_out,
        "re_pulled": re_pulled,
    });
    // A failed chain keeps its folded stderr tail: the capture dir is deleted
    // after the run, so the receipt is the only place the reason survives.
    if let Some(text) = failure_tail.filter(|t| !t.trim().is_empty()) {
        receipt["stderr_tail"] = json!(tail(&crate::client::fold_repeated_lines(text)));
    }
    let line = receipt.to_string();
    let path = canonical.join(".fno").join("post-merge-sync-receipt.jsonl");
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        f.write_all(line.as_bytes())?;
        f.write_all(b"\n")
    };
    if let Err(e) = write() {
        stderr.push(format!("post-merge sync: receipt write failed ({e})"));
    }
}

pub(crate) fn parse_iso(raw: &str) -> Option<DateTime<Utc>> {
    let s = raw.trim();
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&Utc))
        // An offset-less stamp would silently drop a merge from the sweep,
        // the exact lie the markerless read exists to catch; read it as UTC
        // the way the Python parser did.
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|n| n.and_utc())
        })
}

fn fmt_ts(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|| "no expiry".to_string())
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn remote_slug(url: &str) -> Option<String> {
    // Handles both `git@github.com:owner/repo.git` and
    // `https://github.com/owner/repo(.git)`.
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?:github\.com[:/])([^/]+)/(.+?)(?:\.git)?/?$"#).unwrap())
        .captures(url)
        .map(|m| format!("{}/{}", &m[1], &m[2]))
}

fn slug_from_pr_url(url: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"github\.com/([^/]+)/([^/]+)/pull/\d+").unwrap())
        .captures(url)
        .map(|m| format!("{}/{}", &m[1], &m[2]))
}

// ---------------------------------------------------------------------------
// Real deps
// ---------------------------------------------------------------------------

fn real_gh(args: &[String], cwd: &Path) -> Result<String, GhErr> {
    let mut cmd = std::process::Command::new("gh");
    cmd.args(args).current_dir(cwd);
    match crate::bounded_cmd::output_with_timeout(cmd, PROBE_TIMEOUT_SECS) {
        None => Err(GhErr::Missing),
        Some(out) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        Some(out) => {
            let code = out.status.code().unwrap_or(-1);
            Err(GhErr::Failed(format!(
                "exit {code}: {}",
                tail(String::from_utf8_lossy(&out.stderr).trim())
            )))
        }
    }
}

fn real_git_origin(canonical: &Path) -> Option<String> {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(canonical)
        .args(["remote", "get-url", "origin"]);
    let out = crate::bounded_cmd::output_with_timeout(cmd, PROBE_TIMEOUT_SECS)?;
    if !out.status.success() {
        return None;
    }
    remote_slug(String::from_utf8_lossy(&out.stdout).trim())
}

/// The winner's end-of-run re-pull: `--ff-only` so it can never diverge the
/// canonical the way a raced chain did. Ok carries the post-pull HEAD for the
/// receipt; an unreadable head keeps the receipt pull-counted but headless
/// (the pull itself landed - that is the part the marker chain cares about).
fn real_git_pull(canonical: &Path) -> Result<String, String> {
    let mut pull = std::process::Command::new("git");
    pull.arg("-C").arg(canonical).args(["pull", "--ff-only"]);
    let out = match crate::bounded_cmd::output_with_timeout(pull, RE_PULL_TIMEOUT_SECS) {
        Some(out) => out,
        None => return Err("git not found or unreadable".to_string()),
    };
    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        return Err(format!(
            "git pull --ff-only exit {code}: {}",
            tail(String::from_utf8_lossy(&out.stderr).trim())
        ));
    }
    let mut rev = std::process::Command::new("git");
    rev.arg("-C").arg(canonical).args(["rev-parse", "HEAD"]);
    match crate::bounded_cmd::output_with_timeout(rev, PROBE_TIMEOUT_SECS) {
        Some(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()),
        _ => Ok(String::new()),
    }
}

// The chain's liveness anchor, beside the markers. The single-flight claim
// names the syncing process, so a chain still queued on cargo admission
// after that process dies (the reconcile sweep's own timeout kill) reads
// stale and the next reconcile starts a second chain - 13 chains ran at
// once under load ~200. The gate refuses while this file names a live
// process instead; create-time equality keeps a recycled pid from posing
// as the old chain.
const CHAIN_ANCHOR: &str = "post-merge-sync-chain.json";

fn chain_anchor_path(canonical: &Path) -> PathBuf {
    canonical.join(".fno").join(CHAIN_ANCHOR)
}

fn write_chain_anchor(canonical: &Path, pid: u32) {
    let created = match crate::claims::probe_pid(pid as i32) {
        crate::claims::PidProbe::Created(ms) => Some(ms),
        _ => None,
    };
    let path = chain_anchor_path(canonical);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(
        &path,
        json!({"pid": pid, "created_ms": created}).to_string(),
    );
}

fn clear_chain_anchor(canonical: &Path, pid: u32) {
    let path = chain_anchor_path(canonical);
    let still_ours = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(raw.trim()).ok())
        .and_then(|row| row.get("pid").and_then(|v| v.as_u64()))
        .is_some_and(|recorded| recorded == pid as u64);
    if still_ours {
        let _ = std::fs::remove_file(&path);
    }
}

/// Some(pid) while the anchored chain process still runs; None when the
/// anchor is gone, unreadable, or names a dead or recycled pid.
fn chain_alive(canonical: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(chain_anchor_path(canonical)).ok()?;
    let row: Value = serde_json::from_str(raw.trim()).ok()?;
    let pid = row.get("pid").and_then(|v| v.as_i64())? as i32;
    let born = row.get("created_ms").and_then(|v| v.as_i64());
    match crate::claims::probe_pid(pid) {
        crate::claims::PidProbe::Created(ms) => match born {
            Some(b) if b == ms => Some(pid as u32),
            // Birth unrecorded: count a same-pid process alive. Refusing to
            // sync is the safe direction; a false dead re-fires the burst.
            None => Some(pid as u32),
            Some(_) => None,
        },
        // The holder refuses inspection: treat as alive rather than race it.
        crate::claims::PidProbe::Refused => Some(pid as u32),
        crate::claims::PidProbe::Absent => None,
    }
}

fn real_shell(command: &str, cwd: &Path) -> ShellOutcome {
    // Output goes to temp FILES, never pipes: a sync_command ending in
    // `fno agent restart` detaches a daemon that inherits the child's
    // stdout/stderr and never closes them, and with pipes the parent blocks
    // on the EOF that live daemon never sends. A plain file has no
    // EOF-reader, so wait() returns as soon as the shell child exits; a
    // detached grandchild merely keeps appending to a file we have already
    // read.
    let dir = std::env::temp_dir().join(format!("fno-sync-{}-{}", std::process::id(), nanos()));
    if std::fs::create_dir_all(&dir).is_err() {
        return ShellOutcome {
            code: 127,
            stdout: String::new(),
            stderr: format!(
                "post-merge sync: cannot create capture dir {}",
                dir.display()
            ),
            timed_out: false,
        };
    }
    let out_path = dir.join("stdout");
    let err_path = dir.join("stderr");
    let outcome = (|| -> std::io::Result<ShellOutcome> {
        use std::os::unix::process::CommandExt;
        let outf = std::fs::File::create(&out_path)?;
        let errf = std::fs::File::create(&err_path)?;
        let mut child = std::process::Command::new("bash")
            .arg("-lc")
            .arg(command)
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .stdout(outf)
            .stderr(errf)
            // The chain runs as its own process group, so the timeout kill
            // can take the cargo/npm grandchildren with bash; a bare
            // child.kill() left them queued as orphans.
            .process_group(0)
            .spawn()?;
        write_chain_anchor(cwd, child.id());
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(SYNC_COMMAND_TIMEOUT_SECS);
        let mut timed_out = false;
        let status = loop {
            match child.try_wait()? {
                Some(s) => break s,
                None if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                None => {
                    // Group kill: grandchildren share bash's process group,
                    // so a timed-out chain leaves no queued orphan behind.
                    crate::bounded_spawn::kill_process_group(&mut child);
                    let s = child.wait()?;
                    timed_out = true;
                    break s;
                }
            }
        };
        clear_chain_anchor(cwd, child.id());
        Ok(ShellOutcome {
            // A killed child reads as a signal (no code); the timed-out path
            // reports the 124 the receipt contract names.
            code: if timed_out {
                124
            } else {
                status.code().unwrap_or(-1)
            },
            stdout: read_tail_text(&out_path),
            stderr: read_tail_text(&err_path),
            timed_out,
        })
    })();
    let _ = std::fs::remove_dir_all(&dir);
    outcome.unwrap_or_else(|e| ShellOutcome {
        code: 127,
        stdout: String::new(),
        stderr: format!("post-merge sync: failed to run bash -lc: {e}"),
        timed_out: false,
    })
}

// Read only the tail off disk (bounded memory): a sync_command can emit for
// the full timeout window, and loading the whole capture would balloon the
// caller's memory for a receipt that discards all but the tail.
fn read_tail_text(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let max_bytes = CAPTURE_TAIL_CHARS * 4; // UTF-8 worst case covers the char budget
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let seek_back = (size as i64).min(max_bytes as i64);
    if f.seek(SeekFrom::End(-seek_back)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

impl Deps {
    pub(crate) fn real() -> Deps {
        Deps {
            gh: Rc::new(real_gh),
            git_origin: Rc::new(real_git_origin),
            shell: Rc::new(real_shell),
            git_pull: Rc::new(real_git_pull),
            check: Rc::new(|payload| crate::canonical_check::build_answer(payload)),
            now: Rc::new(chrono::Utc::now),
            build: Rc::new(real_build),
        }
    }
}

/// This host's CI matrix name, or None where CI builds no tarball.
fn bin_platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("macos-arm64"),
        ("macos", "x86_64") => Some("macos-x64"),
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        _ => None,
    }
}

/// The crates/ rev the sync's pull lands on: the fetched upstream head,
/// falling back to the merge sha when the canonical tracks no upstream.
/// main-binaries.yml builds only the newest main head and cancels older
/// runs, so the merge's own rev may never publish while a later one does.
fn pull_crates_rev(canonical: &Path, sha: &str) -> Option<String> {
    ["@{upstream}", sha].into_iter().find_map(|at| {
        let mut log = std::process::Command::new("git");
        log.arg("-C")
            .arg(canonical)
            .args(["log", "-1", "--format=%H", at, "--", "crates/"]);
        let out = crate::bounded_cmd::output_with_timeout(log, PROBE_TIMEOUT_SECS)?;
        let rev = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !rev.is_empty()).then_some(rev)
    })
}

/// Fetch origin, read the crates/ rev the pull lands on (the key
/// main-binaries.yml publishes under), then ask the download URL for its
/// digest. The download URL, not the REST listing: the listing is the read
/// that answered 403 on 2026-10-14.
fn real_build(canonical: &Path, sha: &str) -> Build {
    let mut fetch = std::process::Command::new("git");
    fetch
        .arg("-C")
        .arg(canonical)
        .args(["fetch", "--quiet", "origin"]);
    match crate::bounded_cmd::output_with_timeout(fetch, RE_PULL_TIMEOUT_SECS) {
        Some(out) if out.status.success() => {}
        _ => return Build::Unknown("git fetch origin failed".to_string()),
    }
    let Some(rev) = pull_crates_rev(canonical, sha) else {
        return Build::Unknown(format!("no crates/ rev readable at {}", sha12(sha)));
    };
    rev_published(&rev)
}

/// Whether CI published the binaries keyed by this crates/ rev.
pub(crate) fn rev_published(rev: &str) -> Build {
    let Some(platform) = bin_platform() else {
        return Build::Unknown("CI builds no binary for this platform".to_string());
    };
    let repo =
        std::env::var("FNO_RELEASE_REPO").unwrap_or_else(|_| DEFAULT_RELEASE_REPO.to_string());
    let url = format!(
        "https://github.com/{repo}/releases/download/bin-cache/fno-bin-{rev}-{platform}.tar.gz.sha256"
    );
    // A GET of the small digest, read by status code: a HEAD through the
    // asset redirect is not reliable, and curl's exit code for an HTTP error
    // differs across versions.
    let mut curl = std::process::Command::new("curl");
    curl.args([
        "-sL",
        "--max-time",
        "20",
        "-o",
        "/dev/null",
        "-w",
        "%{http_code}",
    ])
    .arg(&url);
    let Some(out) = crate::bounded_cmd::output_with_timeout(curl, PROBE_TIMEOUT_SECS) else {
        return Build::Unknown("curl not found".to_string());
    };
    match String::from_utf8_lossy(&out.stdout).trim() {
        "200" => Build::Published,
        "404" => Build::Pending(rev.to_string()),
        code => Build::Unknown(format!("HTTP {code} for {url}")),
    }
}

fn install_lag_path(canonical: &Path) -> PathBuf {
    canonical.join(".fno").join("post-merge-install-lag")
}

/// A sync that ran without its update leg leaves the installed bins on an
/// older build. The merge marker hides that from the catch-up sweep, so this
/// file carries it until a later sync installs a published build.
fn record_install_lag(canonical: &Path, pr: u64, sha: &str, stderr: &mut Vec<String>) {
    let path = install_lag_path(canonical);
    let body = format!("PR #{pr} ({}) merged without an install", sha12(sha));
    if let Some(dir) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            stderr.push(format!(
                "post-merge sync: install-lag note dir failed ({e})"
            ));
            return;
        }
    }
    if let Err(e) = std::fs::write(&path, body) {
        stderr.push(format!(
            "post-merge sync: install-lag note write failed ({e})"
        ));
    }
}

fn build_wait_path(canonical: &Path) -> PathBuf {
    canonical.join(".fno").join(BUILD_WAIT_FILE)
}

/// Minutes since the first wait for a CI build, stamping now when no wait is
/// recorded. An unreadable stamp restarts the clock (the safe direction), and
/// so does one past twice the bound: a live wait clears its stamp at the
/// bound, so an older one is left over from a sync that stopped before the
/// gate (a divergence refusal) and must not cut a later wait short.
fn build_waited_mins(canonical: &Path, now: DateTime<Utc>) -> i64 {
    let path = build_wait_path(canonical);
    if let Some(since) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| parse_iso(&raw))
    {
        let waited = (now - since).num_minutes();
        if waited < 2 * BUILD_WAIT_MAX_MINS {
            return waited;
        }
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(
        &path,
        now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    );
    0
}

// ---------------------------------------------------------------------------
// sync: the merge-time sync for one PR
// ---------------------------------------------------------------------------

type SyncResult = (i32, Vec<String>, Vec<String>);

/// The `sync` action for one merged PR: guard chain, then the sync_command
/// under the canonical-wide lease. `shell` is a parameter (not `deps.shell`)
/// so the catch-up can wrap it and observe whether it ran.
fn run_sync_with_shell(deps: &Deps, cwd: &Path, pr: u64, shell: &ShellRun) -> SyncResult {
    let cfg = read_config(cwd);
    let mut stdout: Vec<String> = Vec::new();
    let mut stderr: Vec<String> = Vec::new();

    // 1. Unset command -> clean no-op (opt-in).
    if cfg.sync_command.trim().is_empty() {
        stdout.push("post-merge sync: not configured".to_string());
        return (0, stdout, stderr);
    }

    // 2. Resolve the canonical checkout (targets canonical even from a worktree).
    let canonical = crate::paths::canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());

    let Some(origin) = (deps.git_origin)(&canonical) else {
        stderr.push(format!(
            "post-merge sync: canonical {} has no resolvable origin; skipping",
            canonical.display()
        ));
        return (0, stdout, stderr);
    };

    // 3. Read merge SHA + files from GitHub (the canonical has not pulled yet).
    let args: Vec<String> = vec![
        "pr".into(),
        "view".into(),
        pr.to_string(),
        "--repo".into(),
        origin.clone(),
        "--json".into(),
        "state,mergeCommit,files,url".into(),
    ];
    let raw = match (deps.gh)(&args, &canonical) {
        Ok(raw) => raw,
        Err(GhErr::Missing) => {
            stderr.push("post-merge sync: gh not found on PATH; skipping".to_string());
            return (0, stdout, stderr);
        }
        Err(GhErr::Failed(d)) => {
            // No marker; next reconcile retries.
            stderr.push(format!("post-merge sync: gh pr view #{pr} failed: {d}"));
            return (1, stdout, stderr);
        }
    };
    let row: Value = match serde_json::from_str(raw.trim()) {
        Ok(v) => v,
        Err(e) => {
            stderr.push(format!(
                "post-merge sync: gh pr view #{pr} failed: non-JSON gh output: {e}"
            ));
            return (1, stdout, stderr);
        }
    };

    let state = row.get("state").and_then(|v| v.as_str()).unwrap_or("");
    if state != "MERGED" {
        stdout.push(format!(
            "post-merge sync: PR #{pr} not merged (state={state}); skipping"
        ));
        return (0, stdout, stderr);
    }

    // Wrong-repo guard: the PR's own url must sit in the resolved canonical's
    // repo before we let sync_command run `git checkout main` there. GitHub
    // owner/repo are case-insensitive, so a casing mismatch is not a refusal.
    let pr_slug = row
        .get("url")
        .and_then(|v| v.as_str())
        .and_then(slug_from_pr_url);
    if let Some(s) = &pr_slug {
        if !s.eq_ignore_ascii_case(&origin) {
            stderr.push(format!(
                "post-merge sync: PR repo {s} != canonical origin {origin}; \
                 refusing to sync the wrong repo"
            ));
            return (0, stdout, stderr);
        }
    }

    let Some(sha) = row
        .pointer("/mergeCommit/oid")
        .and_then(|v| v.as_str())
        .map(str::to_string)
    else {
        stdout.push(format!(
            "post-merge sync: PR #{pr} has no merge commit yet; skipping"
        ));
        return (0, stdout, stderr);
    };

    // 4. Dedup by merge SHA (cross-session).
    let marker = synced_marker(&canonical, &sha);
    if marker.exists() {
        stdout.push(format!("post-merge sync: already synced {}", sha12(&sha)));
        return (0, stdout, stderr);
    }

    // 4.5 Chain-alive gate: one chain per checkout, even across our own
    // death. The claim below names THIS process, so a chain still queued on
    // cargo admission after a timeout kill read stale and the next
    // reconcile started a second chain. A live anchor means a chain runs:
    // mark pending, skip, converge at the winner's re-pull.
    if let Some(pid) = chain_alive(&canonical) {
        write_pending(&canonical, &sha, &mut stderr);
        stdout.push(format!(
            "post-merge sync: chain already running for this checkout (pid {pid}); marked pending; skipping"
        ));
        return (0, stdout, stderr);
    }

    // 5. Single-flight lock (canonical-scoped, TTL-live). The claim lives in
    // the name of THIS process: we are the one doing the work, so the lock
    // dies with us.
    let holder = format!("sync-canonical:{pr}:{}:{}", std::process::id(), nanos());
    let make_opts = || crate::claims::AcquireOpts {
        host: None,
        pid: Some(std::process::id()),
        pid_unavailable: false,
        ttl_ms: Some(CLAIM_TTL_MS),
        reason: Some("single-flight: post-merge canonical sync".into()),
        metadata: None,
        pid_provenance: Some(crate::claims::HOLDER_PROCESS.to_string()),
        identity: None,
        root: Some(canonical.clone()),
        events_dir: None,
    };
    let by: Option<String> = match crate::claims::acquire(FLIGHT_KEY, &holder, make_opts()) {
        crate::claims::AcquireOutcome::Acquired(_) => None,
        crate::claims::AcquireOutcome::HeldByOther { holder: h, .. } => {
            let expires = crate::claims::status(FLIGHT_KEY, Some(&canonical))
                .1
                .and_then(|r| r.expires_at)
                .map(fmt_ts)
                .unwrap_or_else(|| "no expiry".to_string());
            Some(format!(" (held by {h}, expires {expires})"))
        }
        // An unavailable gate reads the same way as held: skip, fail-open.
        crate::claims::AcquireOutcome::Error(_) => Some(String::new()),
    };
    if let Some(by) = by {
        // Dirty mark for the winner's end-of-run re-pull (the burst contract:
        // one chain per burst, HEAD still converges to the newest merge).
        write_pending(&canonical, &sha, &mut stderr);
        stdout.push(format!(
            "post-merge sync: in progress elsewhere for {}{by}; marked pending; skipping",
            sha12(&sha)
        ));
        return (0, stdout, stderr);
    }

    let code = sync_under_lease(
        deps,
        &cfg,
        &canonical,
        pr,
        &sha,
        &row,
        shell,
        &mut stdout,
        &mut stderr,
    );
    let _ = crate::claims::release(FLIGHT_KEY, &holder, Some(&canonical), None);
    (code, stdout, stderr)
}

/// The work under the lease; the caller owns acquire + release.
fn sync_under_lease(
    deps: &Deps,
    cfg: &PostMergeCfg,
    canonical: &Path,
    pr: u64,
    sha: &str,
    row: &Value,
    shell: &ShellRun,
    stdout: &mut Vec<String>,
    stderr: &mut Vec<String>,
) -> i32 {
    // Re-check under the lock (double-checked): a loser that read the marker
    // as absent before the winner wrote it must not re-run sync_command
    // after the winner releases.
    let marker = synced_marker(canonical, sha);
    if marker.exists() {
        stdout.push(format!("post-merge sync: already synced {}", sha12(sha)));
        return 0;
    }

    // 6. Path-gate (globs computed from the GitHub file list, not local git).
    let files: Vec<String> = row
        .get("files")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|f| f.get("path").and_then(|p| p.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let globs = &cfg.sync_paths;
    if !globs.is_empty() && !files.iter().any(|f| globs.iter().any(|g| fnmatch(f, g))) {
        write_marker(&marker, stderr);
        stdout.push(format!(
            "post-merge sync: skipped - no buildable change ({} files, none matched [{}]); marked {}",
            files.len(),
            globs.iter().map(|g| format!("'{g}'")).collect::<Vec<_>>().join(", "),
            sha12(sha)
        ));
        return 0;
    }

    // 6.5 Divergence gate: `canonical-check` owns the read - the
    // dirty-overlap refusal and the ahead-of-origin refusal, the two shapes a
    // raw `git pull` failure used to hide behind "divergent branches".
    // Report, never auto-recover; an answer that cannot be had must not
    // refuse every sync (the in-process read is fail-open by construction).
    let answer = (deps.check)(&json!({
        "canonical": canonical.display().to_string(),
        "files": files,
        "pr": pr,
        "sha": sha,
    }));
    if let Some(refusal) = answer
        .get("refusal")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        stderr.push(refusal.to_string());
        return 1;
    }

    // 6.7 Build gate: the chain fires after CI publishes the merge's build,
    // not at the merge, so its update leg installs Python and Rust in one
    // step. Until then nothing runs and the marker stays withheld; the
    // catch-up sweep re-runs the sync. Past the bound, or when the probe
    // cannot answer, the chain runs without its update leg.
    let published = match (deps.build)(canonical, sha) {
        Build::Published => true,
        Build::Pending(rev) => {
            let waited = build_waited_mins(canonical, (deps.now)());
            if waited < BUILD_WAIT_MAX_MINS {
                stdout.push(format!(
                    "post-merge sync: waiting for CI to publish the build for crates rev {} (waited {waited}m of {BUILD_WAIT_MAX_MINS}m); marker withheld, the catch-up sweep re-runs",
                    sha12(&rev)
                ));
                return 0;
            }
            stderr.push(format!(
                "post-merge sync: CI has not published crates rev {} after {waited}m; running without the update leg",
                sha12(&rev)
            ));
            false
        }
        Build::Unknown(why) => {
            stderr.push(format!(
                "post-merge sync: cannot tell whether CI published the build ({why}); running without the update leg"
            ));
            false
        }
    };
    let _ = std::fs::remove_file(build_wait_path(canonical));
    // A post-merge sync never compiles: cargo legs always drop, and an
    // update leg drops while the merged rev has no published build (it could
    // only fall back to a local compile).
    let (sync_command, dropped) = strip_compile_legs(&cfg.sync_command, published);
    for leg in &dropped {
        stdout.push(format!(
            "post-merge sync: dropped '{leg}' from sync_command: a post-merge sync never compiles (cargo legs, or an update with no published build)"
        ));
    }
    if dropped.iter().any(|leg| is_update_leg(leg)) {
        record_install_lag(canonical, pr, sha, stderr);
    }
    if sync_command.trim().is_empty() {
        write_marker(&marker, stderr);
        stdout.push(format!(
            "post-merge sync: sync_command held only update/compile legs; nothing to run; marked {}",
            sha12(sha)
        ));
        return 0;
    }

    // 7. Run sync_command in the canonical via a login shell so uv/cargo/npm
    // on the shell-rc PATH resolve (a bare `bash -c` would miss them).
    stdout.push(format!(
        "post-merge sync: running in {} for {}",
        canonical.display(),
        sha12(sha)
    ));
    // The chain's cargo install takes the build-admit priority lane so the
    // deploy does not park behind worker test builds (the 10.5-min build-admit
    // park). Held elsewhere or unanswerable: build normal, say so.
    let prio_holder = format!("worktree:{}", canonical.display());
    let prio_opts = || crate::claims::AcquireOpts {
        pid: None,
        pid_unavailable: true,
        ttl_ms: Some(PRIORITY_LANE_TTL_MS),
        reason: Some("post-merge sync install priority".to_string()),
        ..Default::default()
    };
    let prio = crate::claims::acquire(crate::test_run::PRIORITY_KEY, &prio_holder, prio_opts());
    if let crate::claims::AcquireOutcome::HeldByOther { holder, .. } = &prio {
        stderr.push(format!(
            "post-merge install: test:priority held by {holder}; building without priority"
        ));
    }
    let out = shell(&sync_command, canonical);
    if matches!(prio, crate::claims::AcquireOutcome::Acquired(_)) {
        // A swallowed release failure leaves a TTL hold the next sync parks
        // behind, invisible in every receipt.
        if let Err(error) =
            crate::claims::release(crate::test_run::PRIORITY_KEY, &prio_holder, None, None)
        {
            stderr.push(format!(
                "post-merge install: priority lane release failed: {error}"
            ));
        }
    }
    if out.timed_out {
        stderr.push(format!(
            "post-merge sync: sync_command timed out after {}s; marker withheld, will retry",
            SYNC_COMMAND_TIMEOUT_SECS
        ));
    }
    if out.code == 0 {
        if published
            && cfg
                .sync_command
                .split("&&")
                .any(|leg| is_update_leg(leg.trim()))
        {
            if let Err(e) = std::fs::remove_file(install_lag_path(canonical)) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    stderr.push(format!(
                        "post-merge sync: install-lag note not cleared ({e})"
                    ));
                }
            }
        }
        write_marker(&marker, stderr);
        stdout.push(format!("post-merge sync: synced {}", sha12(sha)));
        let re_pulled = drain_pending(deps, canonical, stdout, stderr);
        append_receipt(deps, canonical, pr, sha, 0, false, re_pulled, None, stderr);
        return 0;
    }

    // Surface the command and its output, not just the exit code: a real
    // failure here was a one-word typo the receipt hid for days. The marker
    // stays withheld, so retry behaviour is unchanged.
    append_receipt(
        deps,
        canonical,
        pr,
        sha,
        out.code,
        out.timed_out,
        0,
        Some(&out.stderr),
        stderr,
    );
    let mut parts = vec![
        format!(
            "post-merge sync: failed (exit {}); marker withheld, will retry",
            out.code
        ),
        format!("  command: {}", cfg.sync_command),
    ];
    if !out.stderr.trim().is_empty() {
        parts.push(format!("  stderr: {}", tail(&out.stderr)));
    }
    if !out.stdout.trim().is_empty() {
        parts.push(format!("  stdout: {}", tail(&out.stdout)));
    }
    stderr.extend(parts);
    out.code
}

// ---------------------------------------------------------------------------
// Catch-up sweep + staleness alarm
// ---------------------------------------------------------------------------

/// Merged PRs in the window, newest-first, or the unknown detail when gh
/// cannot answer. REST, not the GraphQL-backed `gh pr list --json` (the
/// quota broker refuses GraphQL reads at low budget and that must read as
/// `unknown`, never as health).
fn merged_rows(
    deps: &Deps,
    canonical: &Path,
    window_days: i64,
    now: DateTime<Utc>,
) -> Result<Vec<Markerless>, String> {
    let path = match (deps.git_origin)(canonical) {
        Some(o) => format!("repos/{o}/pulls?state=closed&sort=updated&direction=desc&per_page={CATCHUP_GH_LIMIT}"),
        // gh expands the placeholders from the cwd's own repo, preserving the
        // old `gh pr list` behaviour when the slug cannot be pre-resolved.
        None => format!("repos/{{owner}}/{{repo}}/pulls?state=closed&sort=updated&direction=desc&per_page={CATCHUP_GH_LIMIT}"),
    };
    let args = vec!["api".to_string(), path];
    let raw = match (deps.gh)(&args, canonical) {
        Ok(raw) => raw,
        Err(GhErr::Missing) => return Err("gh unavailable or unauthenticated".to_string()),
        Err(GhErr::Failed(d)) => return Err(format!("gh unavailable or unauthenticated (gh {d})")),
    };
    let rows: Value = serde_json::from_str(raw.trim())
        .map_err(|e| format!("gh unavailable or unauthenticated (non-JSON gh output: {e})"))?;
    let arr = rows
        .as_array()
        .ok_or_else(|| "gh unavailable or unauthenticated (non-list gh output)".to_string())?;
    let cutoff = now - chrono::Duration::days(window_days.max(0));
    let mut out: Vec<Markerless> = Vec::new();
    for row in arr {
        let Some(number) = row.get("number").and_then(|v| v.as_u64()) else {
            continue;
        };
        let Some(sha) = row
            .get("merge_commit_sha")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        else {
            continue;
        };
        let Some(merged_at_raw) = row.get("merged_at").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(merged_at) = parse_iso(merged_at_raw) else {
            continue;
        };
        if merged_at < cutoff {
            continue;
        }
        out.push(Markerless {
            number,
            sha,
            merged_at: merged_at_raw.to_string(),
        });
    }
    out.sort_by(|a, b| {
        let ka = parse_iso(&a.merged_at);
        let kb = parse_iso(&b.merged_at);
        kb.cmp(&ka)
    });
    Ok(out)
}

fn compute_staleness(deps: &Deps, cwd: &Path, fetch: bool) -> Staleness {
    let cfg = read_config(cwd);
    let canonical = crate::paths::canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    let now = (deps.now)();
    let markerless = match merged_rows(deps, &canonical, cfg.catchup_window_days, now) {
        Ok(rows) => rows
            .into_iter()
            .filter(|r| !synced_marker(&canonical, &r.sha).exists())
            .collect::<Vec<Markerless>>(),
        Err(detail) => {
            return Staleness {
                state: "unknown".to_string(),
                markerless: Vec::new(),
                behind: None,
                detail,
            }
        }
    };

    let answer = (deps.check)(&json!({
        "canonical": canonical.display().to_string(),
        "fetch": fetch,
    }));
    let behind = answer.get("behind").and_then(|v| v.as_u64());
    let ahead = answer.get("ahead").and_then(|v| v.as_u64());

    // ANY markerless merge past the threshold is stale, not just the newest
    // one: a marker does not imply a pull (a merge missing the sync_paths
    // globs is marked without one), so the newest being marked proves nothing
    // about the merges behind it.
    let overdue: Vec<&Markerless> = markerless
        .iter()
        .filter(|r| {
            parse_iso(&r.merged_at)
                .map(|t| (now - t).num_seconds() as f64 / 3600.0 > cfg.sync_stale_hours)
                .unwrap_or(false)
        })
        .collect();
    let mut detail = String::new();
    let mut stale = !overdue.is_empty();
    if let Some(oldest) = overdue.last() {
        let age_h = parse_iso(&oldest.merged_at)
            .map(|t| (now - t).num_seconds() as f64 / 3600.0)
            .unwrap_or(0.0);
        detail = format!("PR #{} merged {age_h:.0}h ago, never synced", oldest.number);
        if overdue.len() > 1 {
            detail.push_str(&format!(" (+{} more)", overdue.len() - 1));
        }
    }
    if behind.unwrap_or(0) > 0 || ahead.unwrap_or(0) > 0 {
        stale = true;
    }
    if let Ok(lag) = std::fs::read_to_string(install_lag_path(&canonical)) {
        stale = true;
        if !detail.is_empty() {
            detail.push_str("; ");
        }
        detail.push_str(&format!(
            "{}; installed bins may predate it, run `fno doctor update`",
            lag.trim()
        ));
    }
    // The command's notes ride even when the verdict stays fresh (naming the
    // dirt is doctor's job); they never flip it by themselves.
    let notes: Vec<&str> = answer
        .get("notes")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|n| n.as_str())
                .filter(|n| !n.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if !notes.is_empty() {
        if !detail.is_empty() {
            detail.push_str("; ");
        }
        detail.push_str(&notes.join("; "));
    }

    Staleness {
        state: if stale { "stale" } else { "fresh" }.to_string(),
        markerless,
        behind,
        detail,
    }
}

pub(crate) struct CatchupOut {
    pub(crate) exit: i32,
    pub(crate) stdout: Vec<String>,
    pub(crate) stderr: Vec<String>,
    pub(crate) outcome: String,
    pub(crate) pr_number: Option<u64>,
    pub(crate) swept: u64,
    pub(crate) detail: String,
    pub(crate) stale: bool,
}

impl CatchupOut {
    fn bare(outcome: &str) -> CatchupOut {
        CatchupOut {
            exit: 0,
            stdout: Vec::new(),
            stderr: Vec::new(),
            outcome: outcome.to_string(),
            pr_number: None,
            swept: 0,
            detail: String::new(),
            stale: false,
        }
    }
}

/// Sync the canonical for any merge the event-time triggers missed.
/// Newest-only: one sync regardless of how many merges piled up, because a
/// single pull brings HEAD current for all of them. The older swept SHAs are
/// marker-stamped afterwards so they stop reading as stale - but ONLY once
/// the newest SHA's marker proves the sync actually landed, so a claim-held
/// skip or a failed sync can never backdate a lie.
pub(crate) fn run_catchup(deps: &Deps, cwd: &Path) -> CatchupOut {
    let cfg = read_config(cwd);
    if !cfg.auto_run {
        return CatchupOut::bare("disabled");
    }
    let canonical = crate::paths::canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());

    let st = compute_staleness(deps, cwd, false);
    if st.state == "unknown" {
        let mut out = CatchupOut::bare("unknown");
        out.detail = st.detail.clone();
        out.stderr
            .push(format!("post-merge sync catch-up: {}; skipping", st.detail));
        return out;
    }
    if st.markerless.is_empty() {
        // Carry the staleness detail even here. Every marker can be present
        // while the canonical is still behind origin - that is what "the
        // markers lie" looks like, and it is the one state the sweep cannot
        // act on, so the least it can do is say so rather than report a flat
        // "fresh".
        let mut out = CatchupOut::bare("fresh");
        out.detail = st.detail;
        out.stale = st.state == "stale";
        return out;
    }

    let newest = st.markerless[0].clone();
    // Stamping the older merges is only sound if the newest one actually
    // PULLED, and neither the exit code nor the marker proves that:
    // run_sync_canonical returns 0 and writes a marker for a merge that
    // misses the sync_paths globs (a docs-only merge needs no build), having
    // run nothing. The proof is whether the shell was entered, observed
    // through this wrapper.
    let pulled = Rc::new(RefCell::new(false));
    let inner = Rc::clone(&deps.shell);
    let flag = Rc::clone(&pulled);
    let tracking: ShellRun = Rc::new(move |command, dir| {
        *flag.borrow_mut() = true;
        inner(command, dir)
    });

    // Catch-up runs inline during `reconcile --json`; every progress line
    // from the wrapped sync must land on stderr, never stdout, or the JSON
    // caller's stdout stops parsing. The direct `sync` action keeps its own
    // stdout untouched - only this wrapper redirects.
    let (rc, so, se) = run_sync_with_shell(deps, cwd, newest.number, &tracking);
    if rc != 0 {
        let mut out = CatchupOut::bare("failed");
        out.exit = rc;
        out.stderr = so.into_iter().chain(se).collect();
        // Name the real failure in the detail, read before the summary below
        // appends: prefer the wrapped sync's own stderr line, else the newest
        // diagnostic line. Without it the JSON detail reads a bare "exit N"
        // and no log records why.
        let diagnostics: Vec<String> = out
            .stderr
            .iter()
            .rev()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !l.starts_with("post-merge sync"))
            .map(|l| l.to_string())
            .collect();
        let tail = diagnostics
            .iter()
            .find(|l| l.starts_with("stderr: "))
            .cloned()
            .or_else(|| diagnostics.first().cloned())
            .unwrap_or_default();
        out.stderr.push(format!(
            "post-merge sync catch-up: sync of PR #{} failed (exit {rc}); markers withheld, will retry",
            newest.number
        ));
        out.pr_number = Some(newest.number);
        out.detail = if tail.is_empty() {
            format!("exit {rc}")
        } else {
            format!("exit {rc}: {tail}")
        };
        out.stale = st.state == "stale";
        return out;
    }
    let stdout: Vec<String> = Vec::new();
    let mut stderr: Vec<String> = so.into_iter().chain(se).collect();

    if !synced_marker(&canonical, &newest.sha).exists() {
        let mut out = CatchupOut::bare("skipped");
        out.stdout = stdout;
        out.stderr = stderr;
        out.pr_number = Some(newest.number);
        out.detail =
            "sync declined (claim held, out of scope, or waiting for the CI build)".to_string();
        out.stale = st.state == "stale";
        return out;
    }

    if !*pulled.borrow() {
        // The newest merge needed no sync, so it is marked but nothing was
        // pulled. The older merges keep their claim on the next sweep, which
        // will pick the newest REMAINING one and pull for real.
        let mut out = CatchupOut::bare("marked");
        out.stdout = stdout;
        out.stderr = stderr;
        out.pr_number = Some(newest.number);
        out.detail = "no buildable change; older merges still pending".to_string();
        out.stale = st.state == "stale";
        return out;
    }

    let mut swept: u64 = 0;
    for row in &st.markerless[1..] {
        let marker = synced_marker(&canonical, &row.sha);
        if !marker.exists() {
            write_marker(&marker, &mut stderr);
            swept += 1;
        }
    }
    stderr.push(format!(
        "post-merge sync catch-up: synced PR #{}{}",
        newest.number,
        if swept > 0 {
            format!(", stamped {swept} older merge(s)")
        } else {
            String::new()
        }
    ));
    let mut out = CatchupOut::bare("synced");
    out.stdout = stdout;
    out.stderr = stderr;
    out.pr_number = Some(newest.number);
    out.swept = swept;
    out
}

// ---------------------------------------------------------------------------
// Command entry
// ---------------------------------------------------------------------------

/// The command entry: one JSON payload on stdin, one JSON answer on stdout, exit
/// 0 (the answer carries the real `exit`); malformed stdin prints
/// `sync-canonical: bad payload: <e>` and exits 2 (same contract as
/// `canonical-check`).
pub fn run_sync_canonical_command(_args: &[String]) -> i32 {
    use std::io::Read;
    let mut payload = String::new();
    if std::io::stdin().read_to_string(&mut payload).is_err() {
        eprint!("sync-canonical: cannot read payload\n");
        return 2;
    }
    let parsed: Value = match serde_json::from_str(&payload) {
        Ok(v) => v,
        Err(e) => {
            eprint!("sync-canonical: bad payload: {e}\n");
            return 2;
        }
    };
    let deps = Deps::real();
    let cwd = PathBuf::from(parsed.get("cwd").and_then(|v| v.as_str()).unwrap_or("."));
    let action = parsed.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let answer = match action {
        "sync" => {
            let Some(pr) = parsed.get("pr").and_then(|v| v.as_u64()) else {
                eprint!("sync-canonical: sync requires an integer pr\n");
                return 2;
            };
            let (exit, stdout, stderr) = run_sync_with_shell(&deps, &cwd, pr, &deps.shell);
            json!({"exit": exit, "stdout": stdout, "stderr": stderr})
        }
        "catchup" => {
            let out = run_catchup(&deps, &cwd);
            json!({
                "exit": out.exit,
                "stdout": out.stdout,
                "stderr": out.stderr,
                "outcome": out.outcome,
                "pr_number": out.pr_number,
                "swept": out.swept,
                "detail": out.detail,
                "stale": out.stale,
            })
        }
        "staleness" => {
            let fetch = parsed
                .get("fetch")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let st = compute_staleness(&deps, &cwd, fetch);
            json!({
                "exit": 0,
                "stdout": [],
                "stderr": [],
                "state": st.state,
                "markerless": st.markerless.iter().map(|r| json!({
                    "number": r.number, "sha": r.sha, "merged_at": r.merged_at,
                })).collect::<Vec<_>>(),
                "behind": st.behind,
                "detail": st.detail,
            })
        }
        _ => {
            eprint!("sync-canonical: unknown action {action:?}\n");
            return 2;
        }
    };
    println!("{answer}");
    0
}

/// The in-process sync leg the `do pr` dispatcher rides: parse the payload
/// (the command's own shape), run the sync, return the triple the command prints.
pub(crate) fn run_sync_payload(parsed: &Value) -> (i32, Vec<String>, Vec<String>) {
    let deps = Deps::real();
    let cwd = PathBuf::from(parsed.get("cwd").and_then(|v| v.as_str()).unwrap_or("."));
    let Some(pr) = parsed.get("pr").and_then(|v| v.as_u64()) else {
        return (
            2,
            Vec::new(),
            vec!["sync-canonical: sync requires an integer pr".to_string()],
        );
    };
    run_sync_with_shell(&deps, &cwd, pr, &deps.shell)
}

#[cfg(test)]
#[path = "sync_canonical_tests.rs"]
mod tests;
