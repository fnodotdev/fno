//! The bank task runner: disposable worktree -> optional worker -> mechanical
//! grade (the deleted Python leg's runner.py, ported). One run = one task
//! executed once; --repeat K is K runs of the same task, each in its own
//! fresh disposable worktree. A bank task never executes in the user's
//! working copy. The worker step routes through `fno agent spawn --once`
//! so provider rotation and the spawn cap stay in play.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::harness::Harness;
use crate::pid::Pid;
use serde_json::json;

/// The worker spawn's answer.
pub struct SpawnResult {
    pub ok: bool,
    pub reason: String,
    pub worker_name: String,
    pub timed_out: bool,
    pub lane_note: String,
    /// Set when the spawn gate refused the seat's provider quota.
    pub refusal: Option<SeatRefusal>,
}

/// A spawn-gate refusal that names an exhausted quota window
/// (`provider_meter_low` or `provider_quota_lock`, exit 78). The gate is
/// right, so the runner launches nothing more on the seat until `resets_at`.
#[derive(Debug, PartialEq)]
pub struct SeatRefusal {
    pub reason: String,
    pub resets_at: Option<f64>,
}

/// How long a refusal that names no reset time holds its seat.
const UNKNOWN_RESET_HOLD_SECS: f64 = 900.0;

/// The gate's quota refusal from a failed spawn's output, None for any other
/// failure. The gate prints its verdict line on stderr, so the runner reads
/// it through the gate's own parser.
fn seat_refusal(code: i32, stderr: &str, stdout: &str) -> Option<SeatRefusal> {
    if code != crate::spawn::spawn_gate::EXIT_PROVIDER_CAP {
        return None;
    }
    let verdict = [stderr, stdout]
        .into_iter()
        .find_map(crate::spawn::spawn_gate::parse_verdict_line)?;
    matches!(
        verdict.reason.as_str(),
        "provider_meter_low" | "provider_quota_lock"
    )
    .then(|| SeatRefusal {
        resets_at: verdict.figure_f64("resets_at"),
        reason: verdict.reason,
    })
}

/// The seat a refusal holds: harness, route and account, so a refused zai
/// lane does not stop a claude lane that bills elsewhere.
fn seat_key(lane: Option<&LaneRow>, harness: Option<&str>) -> String {
    let h = harness.unwrap_or("default");
    match lane {
        Some(l) => format!("{h}/{}/{}", l.route, l.account),
        None => h.to_string(),
    }
}

fn epoch_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Seat holds persist beside the eval history so a following run honours
/// them. Reads and writes serialise on one lock.
fn holds_path() -> std::path::PathBuf {
    super::history_path().with_file_name("evals-seat-holds.json")
}

static HOLDS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn load_holds(path: &std::path::Path) -> std::collections::BTreeMap<String, f64> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The reset time while the seat is held, else None.
fn seat_held_until(path: &std::path::Path, seat: &str, now: f64) -> Option<f64> {
    let _guard = HOLDS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_holds(path)
        .get(seat)
        .copied()
        .filter(|until| *until > now)
}

/// Hold the seat until its reset, dropping expired holds. Best effort: a
/// failed write still leaves the in-run attempt stopped.
fn hold_seat(path: &std::path::Path, seat: &str, refusal: &SeatRefusal, now: f64) -> f64 {
    let until = refusal
        .resets_at
        .filter(|t| *t > now)
        .unwrap_or(now + UNKNOWN_RESET_HOLD_SECS);
    let _guard = HOLDS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut holds = load_holds(path);
    holds.retain(|_, t| *t > now);
    holds.insert(seat.to_string(), until);
    if let Ok(text) = serde_json::to_string(&holds) {
        if let Err(e) = std::fs::write(path, text) {
            eprintln!("evals: seat hold not saved to {}: {e}", path.display());
        }
    }
    until
}

/// One attempt's outcome and its history-row evidence.
pub struct RunResult {
    pub task_id: String,
    pub tier: String,
    pub passed: bool,
    pub reason: String,
    pub duration_s: f64,
    pub repeat_index: u32,
    pub variant: String,
    pub attempt_index: u32,
    pub attempt_id: serde_json::Value,
    pub status: String,
}

/// Variant must match baseline|v[1-9][0-9]*.
pub fn variant_ok(variant: &str) -> bool {
    if variant == "baseline" {
        return true;
    }
    let Some(digits) = variant.strip_prefix('v') else {
        return false;
    };
    !digits.is_empty()
        && digits.starts_with(|c: char| c.is_ascii_digit() && c != '0')
        && digits.chars().all(|c| c.is_ascii_digit())
}

/// Resolve whether the headless grading-worker spawn is armed:
/// config.autonomy.enabled gates first (the wave-3 master switch), then
/// config.evals.enabled (default true; an unreadable config reads OFF).
pub fn evals_enabled() -> bool {
    if !crate::backlog::advance_settings::autonomy_master_enabled(None) {
        return false;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    match crate::paths_cli::cfg_str(&cwd, &["evals", "enabled"]) {
        Some(v) => v == "true",
        None => true,
    }
}

/// One evals run per machine: the run slot is an exclusive std file lock on
/// `<history dir>/evals-gate/run.lock`, held for the process lifetime. A
/// second run queues here instead of stacking its fixture git steps on the
/// first's, which drove the gate machine to load 82-92 on 16 cores when the
/// head and main runs overlapped. The kernel frees the slot when the holder
/// dies, so no TTL applies.
pub struct RunSlot {
    /// The open fd IS the lock: the slot is held while this file stays open,
    /// and the kernel releases it on close or process death. The field is
    /// never read by name; that is the design.
    #[allow(dead_code)]
    file: std::fs::File,
}

pub(crate) fn run_slot_path() -> std::path::PathBuf {
    let history = super::history_path();
    history
        .parent()
        .map(|p| p.join("evals-gate"))
        .unwrap_or_else(|| history.clone())
        .join("run.lock")
}

/// The two lines a run prints about the slot. The gate reads them back from
/// the run's log with [`slot_wait`].
pub(crate) const SLOT_QUEUED: &str = "machine evals slot held by pid";
const SLOT_TAKEN: &str = "machine evals slot acquired";

pub(crate) fn slot_taken_line(at: i64) -> String {
    format!("{SLOT_TAKEN} at {at}")
}

/// How a run stands with the machine slot.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SlotWait {
    /// The slot was free, so the run had it from its launch.
    Never,
    Queued,
    /// Queued first, then had the slot from this epoch second.
    Taken(i64),
}

/// Read a run's own log. A take line with no time is an older runner's, and
/// then the launch stands in for the take.
pub(crate) fn slot_wait(log: &std::path::Path) -> SlotWait {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let mut wait = SlotWait::Never;
    for line in text.lines() {
        if line.starts_with(SLOT_QUEUED) {
            wait = SlotWait::Queued;
        } else if let Some(at) = line.strip_prefix(SLOT_TAKEN) {
            wait = at
                .trim_start_matches(" at ")
                .parse()
                .map_or(SlotWait::Never, SlotWait::Taken);
        }
    }
    wait
}

fn slot_holder_pid(path: &std::path::Path) -> Option<u32> {
    std::fs::read_to_string(path)
        .ok()?
        .lines()
        .next()
        .and_then(|l| l.trim().parse().ok())
}

/// Take the machine's evals run slot, queueing behind the holder if one
/// lives. Held until the returned slot drops, at `run_command` scope.
pub(crate) fn acquire_run_slot() -> RunSlot {
    let path = run_slot_path();
    if let Some(slot) = RunSlot::try_acquire(&path) {
        return slot;
    }
    RunSlot::acquire_blocking(&path)
}

fn stamp_run_slot(file: &mut std::fs::File) {
    use std::io::Write as _;
    // A failed stamp never blocks the run: the pid line only feeds the queue
    // message, so every failure degrades to one visible cause line.
    if let Err(e) = file.set_len(0) {
        eprintln!("machine evals slot: pid stamp failed ({e})");
        return;
    }
    if let Err(e) = writeln!(file, "{}", std::process::id()) {
        eprintln!("machine evals slot: pid stamp failed ({e})");
        return;
    }
    if let Err(e) = file.flush() {
        eprintln!("machine evals slot: pid stamp failed ({e})");
    }
}

impl RunSlot {
    /// Take the slot if it is free and the lockfile inode still matches the
    /// canonical path: a delete between open and lock would otherwise mint a
    /// second lock on a new inode, and two runs would hold two "slots". None
    /// when another holder blocks or the inode swapped under us.
    fn try_acquire(path: &std::path::Path) -> Option<RunSlot> {
        std::fs::create_dir_all(path.parent()?).ok()?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .open(path)
            .ok()?;
        // try_lock: a held slot reads as "someone else is running", never as
        // a hang; the blocking path below is the queue.
        if file.try_lock().is_err() {
            return None;
        }
        if !same_inode(&file, path) {
            return None;
        }
        stamp_run_slot(&mut file);
        Some(RunSlot { file })
    }

    /// Block until the holder exits, naming it first so a queued run reads
    /// in the log as queued, never as a hang. `File::lock` retries EINTR
    /// internally, and every failure here degrades to a cause line plus a
    /// bounded retry, never a panic: the arm kills a wedged run by pid, and
    /// a backtrace is a cause the tick cannot act on.
    fn acquire_blocking(path: &std::path::Path) -> RunSlot {
        let holder = slot_holder_pid(path)
            .map(|p| p.to_string())
            .unwrap_or_else(|| "unknown".into());
        eprintln!("{SLOT_QUEUED} {holder}; queuing");
        loop {
            if let Some(slot) = RunSlot::try_acquire(path) {
                eprintln!("{}", slot_taken_line(chrono::Utc::now().timestamp()));
                return slot;
            }
            // Held, or the lockfile swapped: wait on a blocking lock of the
            // current file, then re-try the take.
            let waited = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .read(true)
                .open(path);
            let wait = match waited {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("machine evals slot: run.lock unopenable ({e}); retrying");
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                }
            };
            if let Err(e) = wait.lock() {
                eprintln!("machine evals slot: run.lock unlockable ({e}); retrying");
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            // The lock freed (or never blocked): loop and re-try the take.
        }
    }
}

/// The open fd names the same file the canonical path names: an unlink
/// between another holder's exit and our stamp would otherwise leave two
/// processes each holding an flock on a different inode.
fn same_inode(file: &std::fs::File, path: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    match (file.metadata(), std::fs::metadata(path)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

/// The run's checkout ref resolved to a sha; a missing ref grades as a
/// failure, never a crash.
fn git_rev(repo_root: &std::path::Path, ref_name: &str) -> Option<String> {
    let out = fno_proto::git::git_in(repo_root)
        .args(["rev-parse", ref_name])
        .output_bounded(LOCAL_SECS)
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

/// A live owner is a concurrent run; its tree is in use, not orphaned.
/// Tree names end in -<pid>-<ms>.
fn owner_alive(worktree: &str) -> bool {
    let name = std::path::Path::new(worktree)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut parts: Vec<&str> = name.rsplit('-').collect();
    parts.reverse();
    // [<tag words...>, pid, ms]
    if parts.len() < 3 {
        return false;
    }
    match parts
        .iter()
        .rev()
        .nth(1)
        .and_then(|s| s.parse::<i64>().ok())
    {
        Some(pid) => Pid::try_from(pid).map(|p| p.exists()).unwrap_or(false),
        None => false,
    }
}

/// The disposable eval worktree base, honoring the worktree-base override.
fn evals_worktree_base() -> std::path::PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    crate::paths_cli::worktrees_base(&cwd).join("evals")
}

/// One fresh disposable worktree: clean detached checkout at *ref* under
/// the evals base, with an untracked in-flight marker so a concurrent
/// merged-cleanup sweep reads it as a reap candidate and holds.
fn make_disposable_worktree(
    repo_root: &std::path::Path,
    ref_name: &str,
    tag: &str,
) -> Result<std::path::PathBuf, String> {
    let _git_step = git_step_lock();
    let base = evals_worktree_base();
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let pid = std::process::id();
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let name = format!("{tag}-{pid}-{millis}");
    let path = base.join(name);
    let out = fno_proto::git::git_in(repo_root)
        .args(["worktree", "add", "--detach"])
        .arg(&path)
        .arg(ref_name)
        .output_bounded(LOCAL_SECS)
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    std::fs::write(path.join(".fno-evals-tree"), "in-flight eval worktree\n")
        .map_err(|e| e.to_string())?;
    Ok(path)
}

/// The fixture tree a golden prompt names, carried onto an older checkout. Only
/// this tree moves: `evals/bank` holds each golden's expected answer, and a
/// worker told to read the repo would read it.
const OVERLAY_PATH: &str = "evals/fixtures/golden";

/// Commit `overlay_ref`'s fixtures on top of the checkout, so the worker sees a
/// clean tree. Returns the new head, the base a grader diffs against.
fn apply_overlay(dir: &std::path::Path, overlay_ref: &str) -> Result<String, String> {
    git_in(dir, &["checkout", overlay_ref, "--", OVERLAY_PATH])?;
    commit_all(dir, "evals: overlay golden fixtures")
}

/// Serialises this process's fixture git steps across `--workers` threads:
/// the sealed-tree `git add -A -f` and commits are CPU-heavy, and running
/// them N threads wide stacks load the machine run slot already confines
/// to one process. Poison-tolerant: a panicking worker must not wedge the
/// others' prep forever.
static GIT_STEP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn git_step_lock() -> std::sync::MutexGuard<'static, ()> {
    GIT_STEP_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

fn git_in(dir: &std::path::Path, args: &[&str]) -> Result<String, String> {
    let _git_step = git_step_lock();
    // A run started from a git hook inherits these, and they would turn this
    // `git add` and commit on the real repo.
    let out = fno_proto::git::git_only_at(dir)
        .args(args)
        .output_bounded(LOCAL_SECS)
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Each path holds a golden's answer. Workers told to read the repo did read
/// them, so a golden's tree leaves them out. The loaded task keeps its grader
/// in memory.
const ANSWER_KEY_PATHS: [&str; 2] = ["evals/bank", "evals/fixtures/metrics"];

/// A skill's golden tasks sit beside it in `skills/<name>/evals/*.yaml`, so they
/// are answer keys too. Case directories deeper in `evals/` stay.
fn remove_skill_task_files(tree: &std::path::Path) {
    let Ok(skills) = std::fs::read_dir(tree.join("skills")) else {
        return;
    };
    for skill in skills.flatten() {
        let Ok(files) = std::fs::read_dir(skill.path().join("evals")) else {
            continue;
        };
        for f in files.flatten().map(|f| f.path()) {
            if f.is_file() && f.extension().is_some_and(|e| e == "yaml") {
                let _ = std::fs::remove_file(f);
            }
        }
    }
}

/// Where sealed trees live: the temp dir, so no `$HOME` file sits on the
/// worker's ancestor path. None of it may sit inside `$HOME`, which the fence
/// denies as a whole.
pub(crate) fn sealed_base(
    temp: &std::path::Path,
    home: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let base = temp.join("fno-evals");
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let base = base.canonicalize().map_err(|e| e.to_string())?;
    let home = home.canonicalize().map_err(|e| e.to_string())?;
    if base.starts_with(&home) {
        return Err(format!(
            "sealed tree base {} sits inside the home dir {}",
            base.display(),
            home.display()
        ));
    }
    Ok(base)
}

fn home_dir() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
}

/// Write `ref_name`'s files (or only `paths` of them) into `dest`.
// Unbounded on purpose: the tar child reads the git archive pipe on stdin, and the bounded helper replaces stdin with null.
#[allow(clippy::disallowed_methods)]
pub(super) fn extract_ref(
    repo_root: &std::path::Path,
    ref_name: &str,
    paths: &[&str],
    dest: &std::path::Path,
) -> Result<(), String> {
    let _git_step = git_step_lock();
    use std::process::{Command, Stdio};
    let mut archive = fno_proto::git::git_in(repo_root)
        .args(["archive", "--format=tar", ref_name])
        .args(paths)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout = archive.stdout.take().ok_or("git archive gave no stdout")?;
    let tar = Command::new("tar")
        .args(["-xf", "-", "-C"])
        .arg(dest)
        .stdin(stdout)
        .output()
        .map_err(|e| e.to_string())?;
    let archived = archive.wait_with_output().map_err(|e| e.to_string())?;
    if !archived.status.success() {
        return Err(String::from_utf8_lossy(&archived.stderr).trim().to_string());
    }
    if !tar.status.success() {
        return Err(String::from_utf8_lossy(&tar.stderr).trim().to_string());
    }
    Ok(())
}

/// The paths a golden worker reads as instructions. A work-product task keeps
/// its fixture and takes only these from `--ref`, so a skill or rule change
/// varies the tree while the code to fix stays fixed.
const RULES_PATHS: [&str; 8] = [
    "AGENTS.md",
    "CLAUDE.md",
    "GEMINI.md",
    ".claude",
    "skills",
    "agents",
    "commands",
    "hooks",
];

/// Lay `rules_ref`'s rules paths over the tree. A path the ref lacks is skipped.
fn apply_rules(
    repo_root: &std::path::Path,
    rules_ref: &str,
    dir: &std::path::Path,
) -> Result<(), String> {
    let listed = git_in(
        repo_root,
        &[
            ["ls-tree", "--name-only", rules_ref, "--"].as_slice(),
            RULES_PATHS.as_slice(),
        ]
        .concat(),
    )?;
    let present: Vec<&str> = listed.lines().collect();
    for path in &present {
        let _ = std::fs::remove_dir_all(dir.join(path));
        let _ = std::fs::remove_file(dir.join(path));
    }
    if present.is_empty() {
        return Ok(());
    }
    extract_ref(repo_root, rules_ref, &present, dir)
}

/// A golden's tree: `ref_name`'s files as one commit in a new repo. A worktree
/// names the real repo in its `.git` file, and any parent commit holds the
/// rules and the answer keys one `git show` away, so this tree has neither.
/// Returns the path and its head, the base a grader diffs against.
pub(crate) fn make_sealed_tree(
    repo_root: &std::path::Path,
    ref_name: &str,
    overlay_ref: Option<&str>,
    rules_ref: Option<&str>,
    tag: &str,
    base: &std::path::Path,
) -> Result<(std::path::PathBuf, String), String> {
    let key = format!(
        "{}|{ref_name}|{overlay_ref:?}|{rules_ref:?}",
        repo_root.display()
    );
    let template = sealed_template(repo_root, ref_name, overlay_ref, rules_ref, base, &key)
        .map_err(|e| e.to_string())?;
    let path = new_sealed_path(base, tag);
    if let Err(e) = clone_tree(&template.0, &path) {
        let _ = std::fs::remove_dir_all(&path);
        return Err(e.to_string());
    }
    Ok((path, template.1))
}

fn new_sealed_path(base: &std::path::Path, tag: &str) -> std::path::PathBuf {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    base.join(format!("{tag}-{}-{millis}", std::process::id()))
}

/// The pristine tree each trial clones: built once per run for a key, never
/// handed to a worker. Every trial used to re-extract the whole repo and
/// `git add` it again, which is where the golden gate's disk writes went.
static SEALED_TEMPLATES: std::sync::Mutex<Vec<(String, std::path::PathBuf, String)>> =
    std::sync::Mutex::new(Vec::new());

fn sealed_template(
    repo_root: &std::path::Path,
    ref_name: &str,
    overlay_ref: Option<&str>,
    rules_ref: Option<&str>,
    base: &std::path::Path,
    key: &str,
) -> std::io::Result<(std::path::PathBuf, String)> {
    let mut templates = SEALED_TEMPLATES.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((_, dir, head)) = templates
        .iter()
        .find(|(k, dir, _)| k == key && dir.starts_with(base) && dir.is_dir())
    {
        return Ok((dir.clone(), head.clone()));
    }
    let dir = new_sealed_path(base, "template");
    std::fs::create_dir_all(&dir)?;
    match fill_sealed_tree(repo_root, ref_name, overlay_ref, rules_ref, &dir) {
        Ok(head) => {
            templates.retain(|(k, _, _)| k != key);
            templates.push((key.to_string(), dir.clone(), head.clone()));
            Ok((dir, head))
        }
        Err(e) => {
            drop(std::fs::remove_dir_all(&dir));
            Err(std::io::Error::other(e))
        }
    }
}

/// Copy `from` to the new directory `to`. APFS and reflink filesystems clone
/// the blocks, so a trial's tree costs no data writes.
fn clone_tree(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    let mut cp = std::process::Command::new("cp");
    if cfg!(target_os = "macos") {
        cp.arg("-cR");
    } else {
        cp.args(["-R", "--reflink=auto"]);
    }
    cp.arg(from).arg(to);
    let out = cp.output_bounded(LOCAL_SECS)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

fn fill_sealed_tree(
    repo_root: &std::path::Path,
    ref_name: &str,
    overlay_ref: Option<&str>,
    rules_ref: Option<&str>,
    dir: &std::path::Path,
) -> Result<String, String> {
    extract_ref(repo_root, ref_name, &[], dir)?;
    if let Some(rules) = rules_ref {
        apply_rules(repo_root, rules, dir)?;
    }
    if let Some(overlay) = overlay_ref {
        let _ = std::fs::remove_dir_all(dir.join(OVERLAY_PATH));
        extract_ref(repo_root, overlay, &[OVERLAY_PATH], dir)?;
    }
    for key in ANSWER_KEY_PATHS {
        let _ = std::fs::remove_dir_all(dir.join(key));
    }
    remove_skill_task_files(dir);
    // An empty template: a user's template can carry hooks that name real paths.
    git_in(dir, &["init", "-q", "--template="])?;
    // The fence denies the user's git config, so the worker's git reads these.
    for (key, value) in [
        ("user.name", "fno-evals"),
        ("user.email", "evals@fno.invalid"),
        ("core.hooksPath", "/dev/null"),
        ("core.excludesFile", "/dev/null"),
        ("core.attributesFile", "/dev/null"),
        ("commit.gpgsign", "false"),
        // Git repacks a big first commit in the background and drops the loose
        // object dirs while `clone_tree` still copies them.
        ("gc.auto", "0"),
        ("maintenance.auto", "false"),
    ] {
        git_in(dir, &["config", key, value])?;
    }
    git_in(dir, &["add", "-A", "-f"])?;
    commit_all(dir, "evals: golden tree")
}

fn commit_all(dir: &std::path::Path, message: &str) -> Result<String, String> {
    git_in(
        dir,
        &[
            "-c",
            "user.name=fno-evals",
            "-c",
            "user.email=evals@fno.invalid",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            message,
        ],
    )?;
    git_in(dir, &["rev-parse", "HEAD"])
}

fn remove_worktree(repo_root: &std::path::Path, path: &std::path::Path) {
    let _git_step = git_step_lock();
    fno_proto::git::git_in(repo_root)
        .args(["worktree", "remove", "--force"])
        .arg(path)
        .output_bounded(LOCAL_SECS)
        .ok();
    fno_proto::git::git_in(repo_root)
        .args(["worktree", "prune"])
        .output_bounded(LOCAL_SECS)
        .ok();
}

/// Where archived attempt transcripts live, beside the sandbox config root.
fn archived_transcripts_root() -> Option<std::path::PathBuf> {
    let config = crate::spawn_seam::evals_claude_config_dir()?;
    Some(config.parent()?.join("transcripts"))
}

/// Every trial worktree is a fresh cwd, so claude keeps one projects dir
/// per trial and they pile up in its session list. The attempt's transcript
/// moves to `<root>/<run_id>/<attempt_id>.jsonl` so any attempt is one
/// `/resume` away, and the projects dir is removed whether or not the move
/// landed. Returns the archived path and the worker's session id.
/// Best-effort: the move never masks the run's verdict.
fn archive_trial_transcript(
    workdir: &std::path::Path,
    is_claude: bool,
    run_id: &str,
    attempt_id: &str,
) -> Option<(std::path::PathBuf, String)> {
    let dir = trial_transcript_dir(workdir, is_claude);
    let newest = std::fs::read_dir(&dir).ok().and_then(|entries| {
        entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .max()
            .map(|(_, p)| p)
    });
    let archived = newest.and_then(|src| {
        let session = src.file_stem()?.to_string_lossy().into_owned();
        let dest_dir = archived_transcripts_root()?.join(run_id);
        std::fs::create_dir_all(&dest_dir).ok()?;
        let dest = dest_dir.join(format!("{attempt_id}.jsonl"));
        let moved = std::fs::rename(&src, &dest).is_ok()
            || (std::fs::copy(&src, &dest).is_ok() && std::fs::remove_file(&src).is_ok());
        moved.then_some((dest, session))
    });
    std::fs::remove_dir_all(&dir).ok();
    archived
}

/// Drop archived run dirs past their age.
fn prune_archived_transcripts(max_age_days: u64) {
    let Some(root) = archived_transcripts_root() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let max_age = std::time::Duration::from_secs(max_age_days * 86_400);
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The projects dir a trial's transcript lands in: the sandbox root for a
/// claude attempt (the worker's `CLAUDE_CONFIG_DIR` pin sends its state
/// writes there), the ambient root for every other harness.
fn trial_transcript_dir(workdir: &std::path::Path, is_claude: bool) -> std::path::PathBuf {
    if is_claude {
        if let Some(root) = crate::spawn_seam::evals_claude_projects_dir() {
            return root.join(crate::claude_ask::claude_cwd_slug(workdir));
        }
    }
    crate::claude_drive::claude_projects_dir().join(crate::claude_ask::claude_cwd_slug(workdir))
}

/// An attempt keeps its archived transcript this long, pass or fail.
const KEPT_TRANSCRIPT_DAYS: u64 = 14;

/// Drop kept trial transcripts past their age. The evals base slug prefixes a
/// trial's dir, so a real session's transcripts never match.
fn prune_kept_transcripts(projects: &std::path::Path, base_slug: &str, max_age_days: u64) {
    let Ok(entries) = std::fs::read_dir(projects) else {
        return;
    };
    let max_age = std::time::Duration::from_secs(max_age_days * 86_400);
    let prefix = format!("{base_slug}-");
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if old && entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Prune leftover eval worktrees whose owning run is gone. Best-effort; a
/// sweep failure never blocks a fresh run. Kept transcripts age out of both
/// roots: the ambient one every harness writes, and the sandbox one the
/// claude pin writes.
pub fn sweep_orphans(repo_root: &std::path::Path) -> usize {
    prune_archived_transcripts(KEPT_TRANSCRIPT_DAYS);
    let base_slug = crate::claude_ask::claude_cwd_slug(&evals_worktree_base());
    for projects in crate::claude_drive::claude_projects_dirs() {
        prune_kept_transcripts(&projects, &base_slug, KEPT_TRANSCRIPT_DAYS);
    }
    let swept = sealed_base(&std::env::temp_dir(), &home_dir())
        .map(|base| {
            let sealed_slug = crate::claude_ask::claude_cwd_slug(&base);
            for projects in crate::claude_drive::claude_projects_dirs() {
                prune_kept_transcripts(&projects, &sealed_slug, KEPT_TRANSCRIPT_DAYS);
            }
            sweep_sealed_trees(&base)
        })
        .unwrap_or(0);
    swept + sweep_worktrees(repo_root)
}

/// A sealed tree is not a registered worktree, so `git worktree list` never
/// names it. Its name carries the owner, the same as a worktree's.
fn sweep_sealed_trees(base: &std::path::Path) -> usize {
    let Ok(entries) = std::fs::read_dir(base) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        if is_persistent_fixture(&entry.path()) {
            continue;
        }
        if !owner_alive(&entry.path().display().to_string())
            && std::fs::remove_dir_all(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

fn sweep_worktrees(repo_root: &std::path::Path) -> usize {
    let Ok(out) = fno_proto::git::git_in(repo_root)
        .args(["worktree", "list", "--porcelain"])
        .output_bounded(LOCAL_SECS)
    else {
        return 0;
    };
    let evals_base = evals_worktree_base();
    let mut removed = 0usize;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Some(wt) = line.strip_prefix("worktree ") else {
            continue;
        };
        if !wt.contains(&evals_base.display().to_string()) {
            continue;
        }
        if is_persistent_fixture(std::path::Path::new(wt)) {
            continue;
        }
        if owner_alive(wt) {
            continue;
        }
        remove_worktree(repo_root, std::path::Path::new(wt));
        removed += 1;
    }
    removed
}

/// A claude worker's flags that make the tree under test its only source of
/// rules. Without them it loads the installed plugin, the user's settings and
/// their MCP servers, so a cohort measures today's machine and not the tree.
/// The tree's own plugin stays off too: its hooks read the live fleet, and the
/// worker then acts on that state. Only claude has these flags, so any other
/// harness runs with today's plugin context and no read fence.
fn tree_only_flags(
    harness: Option<&str>,
    tree: &std::path::Path,
    home: &std::path::Path,
) -> Vec<String> {
    if harness.map(Harness::parse) != Some(Harness::Claude) {
        return Vec::new();
    }
    vec![
        "--setting-sources".into(),
        "project".into(),
        "--strict-mcp-config".into(),
        format!("--settings={}", read_fence(tree, home)),
    ]
}

/// The file tools stop at the block and the deny rules, and Bash stops at the
/// OS sandbox. The block alone leaves `cat` and `git` free, and a canary read
/// `~/.claude` and `~/.fno` past it, so the deny rules take all of home. The
/// sealed base is denied because a sibling trial's tree holds its
/// `decision.md`.
fn read_fence(tree: &std::path::Path, home: &std::path::Path) -> serde_json::Value {
    let base = tree.parent().unwrap_or(tree);
    json!({
        "permissions": {
            "blockReadsOutsideWorkingDirectories": true,
            "deny": ["WebFetch", "WebSearch", "Read(~/**)", "Edit(~/**)"],
        },
        "sandbox": {
            "enabled": true,
            "allowUnsandboxedCommands": false,
            "failIfUnavailable": true,
            "network": {"strictAllowlist": true, "allowedDomains": []},
            "filesystem": {
                "denyRead": [home, base],
                "allowRead": [tree],
            },
        },
    })
}

/// The env of a fenced worker. Auto memory reads the user's files. The seal
/// drops the spawn's state grants. Git and ripgrep would fail on the user's
/// config files, which the fence denies, so git reads only the tree's own and
/// ripgrep reads none.
///
/// The sealed tree is a fresh repo on its default branch, which the write hook
/// takes for a shared checkout, and it blocks the worker's answer file. The
/// spawn pins this policy only for some caller folders, so the run pins it.
const SEALED_WORKER_ENV: [(&str, &str); 6] = [
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    (crate::spawn_seam::EVALS_SEALED_ENV, "1"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("RIPGREP_CONFIG_PATH", ""),
    ("FNO_WORKTREE_POLICY", "never"),
];

/// The env var that names the spaces root, pinned per worker spawn.
const SPACES_PIN_ENV: &str = "FNO_SPACES_DIR";

/// Set beside the pins on every eval worker and grader shell, sealed or not,
/// so a process they start can tell it was launched from an eval.
pub(crate) const EVAL_WORKER_MARKER: &str = "FNO_EVAL_WORKER";

/// Every env key an eval worker is pinned to its sandbox by. A process that
/// outlives the worker (the daemon it lazy-starts) must not carry any of them.
pub(crate) fn pinned_env_keys() -> impl Iterator<Item = &'static str> {
    SEALED_WORKER_ENV.iter().map(|(key, _)| *key).chain([
        EVAL_WORKER_MARKER,
        SPACES_PIN_ENV,
        "CLAUDE_CONFIG_DIR",
    ])
}

/// The worker's cwd is a throwaway tree, and any fno call it makes would mint
/// a space for that path under the real spaces root. A grader's shell runs in
/// the same tree, so it takes the same pin. Pin the root to a dir
/// that dies when the returned guard drops, so the caller holds it for the
/// life of the child.
pub(super) fn pin_spaces_root(cmd: &mut std::process::Command) -> Option<tempfile::TempDir> {
    let dir = tempfile::tempdir().ok()?;
    cmd.env(SPACES_PIN_ENV, dir.path());
    cmd.env(EVAL_WORKER_MARKER, "1");
    Some(dir)
}

/// The permission mode an unattended footnote evals lane runs in. The other
/// lane doors run headless workers bypassed (the claude one-shot and opencode
/// pass their skip flag, zcode defaults its yolo mode), so the footnote lane
/// matches them through its launch spec. A footnote spawn without the flag
/// keeps the harness default; the mode is never a default.
const FOOTNOTE_LANE_PERMISSION_MODE: &str = "bypassPermissions";

/// The spawn argv: the substrate's own --timeout is the first guard; a
/// lane is a complete coordinate (its harness wins over the provider
/// default, and its route/account ride along). `--` fences the prompt, or
/// with `harness_flags` (or a footnote lane model or permission mode) fences
/// those and the prompt sits before it.
fn spawn_argv(
    name: &str,
    workdir: &str,
    timeout_s: i64,
    harness: Option<&str>,
    lane: Option<&LaneRow>,
    prompt: &str,
    harness_flags: &[String],
) -> Vec<String> {
    let mut argv: Vec<String> = ["agent", "spawn"].iter().map(|s| s.to_string()).collect();
    argv.push("--name".into());
    argv.push(name.into());
    argv.push("--once".into());
    argv.push("--cwd".into());
    argv.push(workdir.into());
    argv.push("--timeout".into());
    argv.push(timeout_s.to_string());
    if let Some(h) = harness {
        argv.push("--harness".into());
        argv.push(h.into());
    }
    if let Some(l) = lane {
        if !l.route.is_empty() {
            argv.push("--route".into());
            argv.push(l.route.clone());
        }
        if !l.account.is_empty() {
            argv.push("--account".into());
            argv.push(l.account.clone());
        }
    }
    // A lane model crosses the fence: the footnote harness reads its model
    // only from fenced args, and an unrouted claude lane whose model stays
    // behind falls back to the CLI default, which put opus on a target lane.
    // A routed lane already carries its model through --route. Each harness
    // spells the flag its own way: claude refuses `-m`.
    let lane_model = lane
        .filter(|l| !l.model.is_empty() && (l.harness == "footnote" || l.route.is_empty()))
        .map(|l| {
            let flag = if l.harness == "footnote" {
                "-m"
            } else {
                "--model"
            };
            (flag, l.model.clone())
        });
    // The unattended footnote lane runs bypassed like every other lane door;
    // the mode rides the fence so the launch spec carries it.
    let lane_mode = lane
        .filter(|l| l.harness == "footnote")
        .map(|_| FOOTNOTE_LANE_PERMISSION_MODE);
    if harness_flags.is_empty() && lane_model.is_none() && lane_mode.is_none() {
        argv.push("--".into());
        argv.push(prompt.into());
    } else {
        // argv-fence: exempt - the fence here holds the harness flags, so the
        // prompt sits before it. run_task sends no flags with a dash-led prompt.
        argv.push(prompt.into());
        argv.push("--".into());
        if let Some((flag, m)) = lane_model {
            argv.push(flag.into());
            argv.push(m);
        }
        if let Some(m) = lane_mode {
            argv.push("--permission-mode".into());
            argv.push(m.to_string());
        }
        argv.extend_from_slice(harness_flags);
    }
    argv
}

/// True when a spawn exit means the worker ran out its budget. 124 is the
/// claude one-shot's timeout. Exit 12 is opencode's timeout and also the code
/// for a registry failure before launch, so 12 counts only with its message.
fn spawn_exit_timed_out(code: i32, message: &str) -> bool {
    code == 124 || (code == 12 && message.contains("timed out"))
}

/// The content the worker left, as a git tree id. The temporary index keeps
/// the real one untouched, and starting from a copy of it spares rehashing
/// the whole checkout. None when git cannot say, which compare reads as
/// unknown.
fn tree_hash(workdir: &std::path::Path) -> Option<String> {
    let _git_step = git_step_lock();
    let checkout = fno_proto::git::Tree::at(workdir);
    let git = |args: &[&str], index: Option<&std::path::Path>| {
        let mut cmd = match index {
            Some(index) => checkout.git_on_index(index),
            None => checkout.git(),
        };
        cmd.args(args)
            .output_bounded(LOCAL_SECS)
            .ok()
            .filter(|o| o.status.success())
    };
    let real = git(&["rev-parse", "--git-path", "index"], None)?;
    let real = workdir.join(String::from_utf8_lossy(&real.stdout).trim());
    let scratch = tempfile::tempdir().ok()?;
    let index = scratch.path().join("index");
    std::fs::copy(real, &index).ok()?;
    let nested = checkout.nested_repos(Some(&index))?;
    let own = fno_proto::git::own_tree(&nested)?;
    let mut add = vec!["add", "-A", "--"];
    add.extend(own.iter().map(String::as_str));
    git(&add, Some(&index))?;
    let tree = git(&["write-tree"], Some(&index))?;
    Some(String::from_utf8_lossy(&tree.stdout).trim().to_string())
}

/// The worker spawn: `fno agent spawn --once` in the workdir. A non-zero
/// exit, missing binary, or timeout is a graded failure, never a sweep
/// crash. The deadline is the backstop the Python leg kept: a wedged
/// spawner fails the leg instead of hanging the run. The worker name is the
/// typed non-node identity `ev-th-evals-<pid>-<secs>-<seq>`. The pipes drain on
/// their own threads, because a worker that fills one would otherwise block
/// until the deadline and read as a stall.
fn default_spawn(
    prompt: &str,
    workdir: &std::path::Path,
    timeout_s: i64,
    provider: Option<&str>,
    lane: Option<&LaneRow>,
    harness_flags: &[String],
) -> SpawnResult {
    // The per-process sequence keeps same-second parallel spawns and an
    // in-window retry off one reserved name (a retry reuses pid and second).
    static SPAWN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tag = format!(
        "{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        SPAWN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let name = format!("ev-th-evals-{tag}");
    let harness = lane
        .map(|l| l.harness.as_str())
        .filter(|h| !h.is_empty())
        .or(provider);
    let argv = spawn_argv(
        &name,
        &workdir.display().to_string(),
        timeout_s,
        harness,
        lane,
        prompt,
        harness_flags,
    );
    // Name a vanished workdir here, before the child blames its own binary:
    // the inner spawn folds a missing cwd into the same not-found as a
    // missing CLI.
    if !workdir.is_dir() {
        return SpawnResult {
            ok: false,
            reason: format!(
                "eval workdir is missing before the spawn: {}",
                workdir.display()
            ),
            worker_name: name,
            timed_out: false,
            lane_note: String::new(),
            refusal: None,
        };
    }
    let mut cmd = std::process::Command::new(crate::scrape::fno_bin());
    let _spaces = pin_spaces_root(&mut cmd);
    if !harness_flags.is_empty() {
        cmd.envs(SEALED_WORKER_ENV);
    }
    // The pin rides every claude eval worker, sealed or not: the harness's
    // own state writes (transcripts, history) land under the fno eval dir
    // instead of the user's ~/.claude. Other harnesses keep their own stores,
    // so they take no pin. Staging copies the auth and onboarding state that
    // makes the pinned root runnable headless, and mirrors the context
    // entries (plugin, user memory) a worker reads.
    let is_claude = harness.is_some_and(|h| Harness::parse(h) == Harness::Claude);
    if is_claude {
        if let Some(dir) = crate::spawn_seam::stage_evals_claude_config() {
            cmd.env("CLAUDE_CONFIG_DIR", &dir);
        }
    }
    cmd.args(&argv)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(timeout_s.max(1) as u64 + 30);
    let mut child = match cmd.spawn() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return SpawnResult {
                ok: false,
                reason: "spawn failed: `fno` binary not found".into(),
                worker_name: name,
                timed_out: false,
                lane_note: String::new(),
                refusal: None,
            };
        }
        Err(e) => {
            return SpawnResult {
                ok: false,
                reason: format!("spawn error: {e}"),
                worker_name: name,
                timed_out: false,
                lane_note: String::new(),
                refusal: None,
            };
        }
        Ok(child) => child,
    };
    fn drain(pipe: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_string(&mut text);
            }
            text
        })
    }
    let out_reader = drain(child.stdout.take());
    let err_reader = drain(child.stderr.take());
    loop {
        match child.try_wait() {
            Err(e) => {
                return SpawnResult {
                    ok: false,
                    reason: format!("spawn error: {e}"),
                    worker_name: name,
                    timed_out: false,
                    lane_note: String::new(),
                    refusal: None,
                };
            }
            Ok(Some(status)) => {
                let out_text = out_reader.join().unwrap_or_default();
                let err_text = err_reader.join().unwrap_or_default();
                let code = status.code().unwrap_or(-1);
                if code == 0 {
                    return SpawnResult {
                        ok: true,
                        reason: String::new(),
                        worker_name: name,
                        timed_out: false,
                        lane_note: String::new(),
                        refusal: None,
                    };
                }
                let refusal = seat_refusal(code, &err_text, &out_text);
                let tail = if err_text.trim().is_empty() {
                    out_text
                } else {
                    err_text
                };
                let last = failure_line(&tail);
                return SpawnResult {
                    ok: false,
                    reason: format!("spawn exit {code}: {last}"),
                    worker_name: name,
                    timed_out: spawn_exit_timed_out(code, &last),
                    lane_note: String::new(),
                    refusal,
                };
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return SpawnResult {
                        ok: false,
                        reason: format!("spawn timed out after {timeout_s}s"),
                        worker_name: name,
                        timed_out: true,
                        lane_note: String::new(),
                        refusal: None,
                    };
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

/// Words that mark a line as the cause of a failed launch.
const CAUSE_WORDS: [&str; 9] = [
    "error",
    "429",
    "limit",
    "exhaust",
    "denied",
    "refused",
    "not found",
    "unavailable",
    "failed",
];

/// The line that names why a spawn exited non-zero. Claude prints
/// `[claude-code:...]` diagnostics on runs that succeed too (an SDK side
/// query on a routed model id), and a trailing hint can follow the real
/// error. Take the last non-diagnostic line that reads as a cause, else the
/// last non-diagnostic line, else the last line.
fn failure_line(text: &str) -> String {
    let lines: Vec<&str> = text.trim().lines().collect();
    let plain: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !l.trim_start().starts_with("[claude-code:"))
        .collect();
    let reads_as_cause = |l: &&str| {
        let low = l.to_lowercase();
        CAUSE_WORDS.iter().any(|w| low.contains(w))
    };
    plain
        .iter()
        .rev()
        .find(|l| reads_as_cause(l))
        .or(plain.last())
        .or(lines.last())
        .map(|l| l.to_string())
        .unwrap_or_default()
}

/// A resolved lane coordinate from the native inventory (route_gather):
/// the same fold `agents.profiles.*.lanes` joins against, never a second
/// model/effort enum.
#[derive(Default)]
pub struct LaneRow {
    pub name: String,
    pub harness: String,
    pub route: String,
    pub account: String,
    pub model: String,
    pub effort: String,
}

/// Resolve a named lane through the native inventory; the refusal names the
/// declared lanes (the Python repr shape, single quotes).
pub fn resolve_lane(name: &str) -> Result<LaneRow, String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let lane = lane_from_inventory(&crate::route_gather::inventory(&cwd), name)?;
    if !lane.account.is_empty() {
        if let Ok(accounts) = crate::accounts::records::load(None, &cwd) {
            let ids: Vec<&str> = accounts
                .records
                .iter()
                .filter(|r| r.harness == lane.harness)
                .map(|r| r.id.as_str())
                .collect();
            lane_account_check(&lane, &ids)?;
        }
    }
    Ok(lane)
}

/// A lane's `account` must name a registered record for its own harness.
/// A route such as `zai/...` is a vendor, not an account: naming it as one
/// made every spawn on the lane exit 2 after the gate had already queued its
/// trials. The refusal fires at lane resolution, before any attempt spends.
fn lane_account_check(lane: &LaneRow, harness_ids: &[&str]) -> Result<(), String> {
    if harness_ids.contains(&lane.account.as_str()) {
        return Ok(());
    }
    Err(format!(
        "lane '{}' names account '{}', which is not a registered {} account ({}); \
         drop `account` from its routing.models row or register it",
        lane.name,
        lane.account,
        lane.harness,
        harness_ids.join(", ")
    ))
}

pub(crate) fn lane_from_inventory(inv: &serde_json::Value, name: &str) -> Result<LaneRow, String> {
    let rows = inv
        .get("rows")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let field = |row: &serde_json::Value, key: &str| {
        row.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let Some(row) = rows.iter().find(|r| field(r, "name") == name) else {
        let mut names: Vec<String> = rows.iter().map(|r| field(r, "name")).collect();
        names.sort();
        let joined: Vec<String> = names.iter().map(|n| format!("'{n}'")).collect();
        let declared = joined.join(", ");
        return Err(format!(
            "unknown lane '{name}'; declared lanes: [{declared}]"
        ));
    };
    Ok(LaneRow {
        name: name.to_string(),
        harness: field(row, "harness"),
        route: field(row, "route"),
        account: field(row, "account"),
        model: field(row, "model"),
        effort: field(row, "effort"),
    })
}

/// What ran, read from the harness's own transcript store through the
/// observe door. A transcript nobody can read leaves `lane_status`
/// `unverified` and `usage` null, never zero.
fn lane_evidence(
    lane: &LaneRow,
    harness: &str,
    attempted: bool,
    spawned: bool,
    workdir: &std::path::Path,
    started_epoch: f64,
) -> serde_json::Value {
    let model = if lane.model.is_empty() {
        &lane.route
    } else {
        &lane.model
    };
    let payload = json!({
        "lane": {"name": lane.name, "harness": harness, "model": model, "effort": lane.effort},
        "attempted": attempted,
        "spawned": spawned,
        "workdir": workdir.to_string_lossy(),
        "started_epoch": started_epoch,
    });
    crate::eval_attempt::observe(&payload)
}

/// The harness a run spawns on: the lane row's, else the CLI arg. The history
/// row records this same value, so a lane-driven run is not stamped null.
fn seat_harness<'a>(
    lane: Option<&'a LaneRow>,
    worker_provider: Option<&'a str>,
) -> Option<&'a str> {
    lane.map(|l| l.harness.as_str())
        .filter(|h| !h.is_empty())
        .or(worker_provider)
}

/// Whether the task's grade runs cargo: an `exit` command naming cargo, or
/// the `tests` kind. Only cargo parks at the fleet tests-hold, so only
/// these grades gate on it; a grep or file-exists grade stays honest
/// during a stop.
pub(crate) fn grades_through_cargo(task: &super::bank::TaskSpec) -> bool {
    task.grade.iter().any(|c| {
        c.kind == "tests"
            || (c.kind == "exit" && c.command.as_deref().is_some_and(|s| s.contains("cargo")))
    })
}

/// The persistent fixture tree a plain grade-only cargo task reuses across
/// attempts: the name pins the task and the checked sha, because a stable
/// path with untouched mtimes is what keeps cargo's fingerprints valid from
/// one attempt to the next. The disposable tree's churn is why the suite
/// never graded warm.
fn fixture_tree_name(task_id: &str, sha: &str) -> String {
    let short: String = sha.chars().take(8).collect();
    format!("fixture-{task_id}-{short}")
}

/// A persistent evals fixture: a `fixture-` name AND the persistent marker,
/// because no owner pid can be parsed from the name and a task whose own id
/// starts with `fixture-` must still have its disposable trees swept.
fn is_persistent_fixture(path: &std::path::Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return false;
    };
    name.starts_with("fixture-")
        && std::fs::read_to_string(path.join(".fno-evals-tree"))
            .map(|c| c.starts_with("persistent"))
            .unwrap_or(false)
}

/// Reuse-or-create the persistent fixture at *dir*. An existing tree resets
/// to *sha* in place: `reset --hard` touches only files whose content
/// differs, so identical sources keep their mtimes and the previous
/// attempt's compiled artifacts stay valid. A fresh path checks out once.
/// Returns false when the tree cannot be prepared and the caller must fall
/// back to the disposable worktree. Best-effort, the task's other sha trees
/// are pruned, so a moved ref leaves exactly one live fixture.
fn prepare_fixture_tree(
    repo_root: &std::path::Path,
    base: &std::path::Path,
    dir: &std::path::Path,
    task_id: &str,
    sha: &str,
) -> bool {
    if std::fs::create_dir_all(base).is_err() {
        // No base, no fixture: the run falls back to the disposable tree.
        return false;
    }
    let mut prepared = false;
    if dir.join(".git").exists() {
        prepared = git_in(dir, &["reset", "--hard", sha]).is_ok();
        if !prepared {
            // A corrupt or deregistered tree recovers through a full
            // recreate, never a failed grade.
            remove_worktree(repo_root, dir);
        }
    }
    if !prepared {
        let _git_step = git_step_lock();
        prepared = fno_proto::git::git_in(repo_root)
            .args(["worktree", "add", "--detach"])
            .arg(dir)
            .arg(sha)
            .output_bounded(LOCAL_SECS)
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !prepared {
            // Stale registration or junk left at the path: prune and clear,
            // then one retry before giving up to the disposable tree.
            fno_proto::git::git_in(repo_root)
                .args(["worktree", "prune"])
                .output_bounded(LOCAL_SECS)
                .ok();
            drop(std::fs::remove_dir_all(dir));
            prepared = fno_proto::git::git_in(repo_root)
                .args(["worktree", "add", "--detach"])
                .arg(dir)
                .arg(sha)
                .output_bounded(LOCAL_SECS)
                .map(|o| o.status.success())
                .unwrap_or(false);
        }
    }
    if !prepared {
        return false;
    }
    // Junk removal is best-effort: a failed clean leaves junk files, the
    // grade stays honest, and the next prepare retries.
    drop(git_in(dir, &["clean", "-fd"]));
    // A missing marker only costs warmth: the sweeps may then reap the tree
    // and the next run rebuilds it.
    drop(std::fs::write(
        dir.join(".fno-evals-tree"),
        "persistent evals fixture\n",
    ));
    prune_stale_fixtures(repo_root, base, dir, task_id);
    true
}

/// Remove the task's fixture trees other than *keep*, best-effort: each is
/// a registered worktree, so removal also clears its registration.
fn prune_stale_fixtures(
    repo_root: &std::path::Path,
    base: &std::path::Path,
    keep: &std::path::Path,
    task_id: &str,
) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let prefix = format!("fixture-{task_id}-");
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // The exact fixture shape: the prefix plus the 8-char sha. A bare
        // prefix match would prune a sibling task whose id extends this one
        // ("a" would match "a-b"), and that task's grade could be running
        // in the tree right now.
        if !name.starts_with(&prefix) || name.len() != prefix.len() + 8 {
            continue;
        }
        if entry.path() == keep {
            continue;
        }
        remove_worktree(repo_root, &entry.path());
    }
}

/// The run loop: per (repeat, attempt): fresh disposable worktree ->
/// optional worker -> mechanical grade -> history row -> worktree removed.
/// Every attempt persists with a unique identity and structured
/// observations; the native verdict labels it graded/infrastructure/
/// unavailable/ungraded. A repeat whose attempt 0 is not graded gets one
/// attempt 1; a gate refusal (`gate_blocked`: config off, the fleet
/// tests-stop holding a cargo grade, or a provider quota refusal that holds
/// the seat until its reset) is not retried.
pub fn run_task(
    task: &super::bank::TaskSpec,
    repo_root: &std::path::Path,
    repeat: u32,
    history_path: &std::path::Path,
    worker_provider: Option<&str>,
    variant: &str,
    variant_ref: &str,
    lane: Option<&LaneRow>,
    experiment_id: Option<&str>,
    overlay_ref: Option<&str>,
) -> Vec<RunResult> {
    // A work-product task checks out its fix's parent whatever `--ref` says;
    // `--ref` then names only the rules tree the worker reads.
    let work_product = task.is_work_product();
    let checkout_ref = if work_product {
        task.repo_fixture.clone()
    } else {
        variant_ref.to_string()
    };
    let rules_ref = (work_product && variant_ref != task.repo_fixture).then_some(variant_ref);
    let bank_rev = git_rev(repo_root, variant_ref);
    let fixture_rev = work_product
        .then(|| git_rev(repo_root, &checkout_ref))
        .flatten();
    let overlay_rev = overlay_ref.and_then(|r| git_rev(repo_root, r));
    let timeout_s = std::cmp::max(1, task.timeout_minutes.saturating_mul(60));
    let mut results: Vec<RunResult> = Vec::new();
    let run_id = uuid_v4();
    let spawn_harness = seat_harness(lane, worker_provider);
    // The same claude test the spawn pin applies: a claude seat's transcript
    // cleanup must aim at the sandbox root the pin creates, every other
    // harness's at the ambient root.
    let is_claude = spawn_harness.is_some_and(|h| Harness::parse(h) == Harness::Claude);
    // One probe per run: every attempt row of this run carries the same
    // harness version, so a pinned-version read never guesses.
    let harness_version =
        crate::ledger_register::probe_harness_version(spawn_harness.unwrap_or_default());
    // One probe per run: a lane whose server refuses a connection or times
    // the gate probe out blocks every attempt before a worker spends its
    // timeout against it. A route with no probeable server probes nothing.
    let route_block = if task.prompt.is_some() {
        lane.filter(|l| !l.route.is_empty()).and_then(|l| {
            let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            crate::spawn::server_probe::route_block_reason(&cwd, &l.route)
        })
    } else {
        None
    };
    // A run that dies before a verdict is an infra failure, not a grade: it
    // reruns once, and a second death leaves the live runs to decide.
    let mut queue: std::collections::VecDeque<(u32, u32)> = (0..repeat).map(|i| (i, 0)).collect();
    // A tree whose worker never started carries to the next attempt. Each
    // build is ~50k create+delete events, and a broken spawn otherwise
    // rebuilds it for every retry and repeat while fseventsd stores them.
    let mut spare: Option<(std::path::PathBuf, String)> = None;
    while let Some((i, attempt)) = queue.pop_front() {
        let started = std::time::Instant::now();
        let started_wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let mut reason = String::new();
        let mut gate_blocked = false;
        let mut spawned = false;
        let mut worker_timed_out = false;
        let mut outcome: Option<super::grading::GradeOutcome> = None;
        let mut workdir: Option<std::path::PathBuf> = None;
        let mut worker_name: Option<String> = None;
        let mut tree: Option<String> = None;
        let mut worker_sealed = false;
        let attempt_id = uuid_v4();
        let mut archived: Option<(std::path::PathBuf, String)> = None;
        let mut lane_fields: Option<serde_json::Value> = None;
        let mut grade_base = checkout_ref.clone();
        let golden = task.golden.is_some();
        // A plain grade-only cargo task reuses one persistent fixture tree,
        // so a repeat grade compiles nothing: the stable path and untouched
        // mtimes keep cargo's fingerprints valid across attempts. Worker,
        // golden and overlay runs keep disposable trees: a worker mutates
        // the tree for its grade and an overlay commits onto it.
        let persist =
            !golden && task.prompt.is_none() && overlay_rev.is_none() && grades_through_cargo(task);
        let fixture = if persist {
            git_rev(repo_root, &checkout_ref).and_then(|sha| {
                let base = evals_worktree_base();
                let dir = base.join(fixture_tree_name(&task.id, &sha));
                prepare_fixture_tree(repo_root, &base, &dir, &task.id, &sha).then_some(dir)
            })
        } else {
            None
        };
        let persisted = fixture.is_some();
        if let Some((dir, base)) = spare.take() {
            grade_base = base;
            workdir = Some(dir);
        } else if golden {
            let overlay = overlay_rev.as_deref().or(overlay_ref);
            match sealed_base(&std::env::temp_dir(), &home_dir()).and_then(|base| {
                make_sealed_tree(
                    repo_root,
                    &checkout_ref,
                    overlay,
                    rules_ref,
                    &task.id,
                    &base,
                )
            }) {
                Err(e) => {
                    reason =
                        format!("fixture checkout failed ({checkout_ref}); fixture drift? {e}");
                }
                Ok((dir, head)) => {
                    grade_base = head;
                    workdir = Some(dir);
                }
            }
        } else if let Some(dir) = fixture {
            // The persistent fixture is already at *sha*: no overlay runs
            // here, so the grade grades exactly the checked-out tree.
            workdir = Some(dir);
        } else {
            match make_disposable_worktree(repo_root, &checkout_ref, &task.id) {
                Err(e) => {
                    reason =
                        format!("fixture checkout failed ({checkout_ref}); fixture drift? {e}");
                }
                Ok(dir) => match overlay_rev
                    .as_deref()
                    .or(overlay_ref)
                    .map(|r| apply_overlay(&dir, r))
                {
                    Some(Err(e)) => {
                        reason = format!("fixture overlay failed on {checkout_ref}: {e}");
                        remove_worktree(repo_root, &dir);
                    }
                    Some(Ok(head)) => {
                        grade_base = head;
                        workdir = Some(dir);
                    }
                    None => workdir = Some(dir),
                },
            }
        }
        if let Some(dir) = &workdir {
            if task.prompt.is_some() && !evals_enabled() {
                // The gate only bites the REAL default spawn; a caller with
                // its own worker is an explicit invocation, not autonomous.
                reason = "config.evals.enabled is false".into();
                gate_blocked = true;
            } else if let Some(prompt) = &task.prompt {
                // Other bank tasks invoke plugin skills, so only a golden drops them.
                // A leading dash needs the fence, so that prompt also keeps them.
                let flags = if golden && !prompt.starts_with('-') {
                    tree_only_flags(
                        spawn_harness,
                        dir,
                        &home_dir().canonicalize().unwrap_or_default(),
                    )
                } else {
                    Vec::new()
                };
                worker_sealed = !flags.is_empty();
                let seat = seat_key(lane, spawn_harness);
                let holds = holds_path();
                if let Some(until) = seat_held_until(&holds, &seat, epoch_now()) {
                    // A refusal already stopped this seat: launch nothing and
                    // report the task as not run.
                    reason = format!(
                        "not run: seat {seat} is held by a spawn-gate refusal until epoch {until:.0}"
                    );
                    gate_blocked = true;
                } else if let Some(down) = &route_block {
                    // The route's server is down: launch nothing, so the
                    // attempts read unavailable and the last good baseline
                    // survives.
                    reason = down.clone();
                    gate_blocked = true;
                } else {
                    let res = default_spawn(prompt, dir, timeout_s, worker_provider, lane, &flags);
                    if !res.ok {
                        reason = res.reason.clone();
                        worker_timed_out = res.timed_out;
                    }
                    if res.ok || res.timed_out {
                        spawned = true;
                        worker_name = Some(res.worker_name.clone());
                    }
                    if let Some(refusal) = &res.refusal {
                        let until = hold_seat(&holds, &seat, refusal, epoch_now());
                        reason = format!(
                            "not run: spawn gate refused {} on seat {seat}; held until epoch {until:.0}",
                            refusal.reason
                        );
                        gate_blocked = true;
                    }
                }
            }
            if !gate_blocked && (spawned || task.prompt.is_none()) {
                tree = tree_hash(dir);
            }
            if (reason.is_empty() || worker_timed_out) && grades_through_cargo(task) {
                // A fleet tests-stop parks cargo at the door fail-closed; a
                // parked grade burns its timeout and reads as a failed grade
                // for a suite that never ran. Record no grade instead. The
                // timeout arm takes the same door: grading a timed-out
                // worker must not run a parked suite either.
                if let Some(line) = crate::gate::fleet_incident::tests_hold_line() {
                    reason = line;
                    gate_blocked = true;
                }
            }
            // A timed-out worker still grades: the sanctioned answer itself
            // arms a background watcher that holds the run to its wall, and
            // the artifact it sealed is what the grader reads. A stall with
            // no grader verdict stays a failed grade (classify).
            if reason.is_empty() || (worker_timed_out && !gate_blocked) {
                let o = super::grading::grade(task, dir, Some(&grade_base));
                if !o.passed {
                    reason = o.reason();
                }
                outcome = Some(o);
            }
            // Before the cleanup: a pass forgets the transcript this reads.
            lane_fields = lane.map(|l| {
                lane_evidence(
                    l,
                    spawn_harness.unwrap_or_default(),
                    task.prompt.is_some(),
                    spawned,
                    dir,
                    started_wall,
                )
            });
            // A session that ran and exited non-zero left a transcript the
            // next attempt's tool-budget grade would count, so it rebuilds.
            if task.prompt.is_some()
                && !persisted
                && !spawned
                && !trial_transcript_dir(dir, is_claude).exists()
                && untouched_tree(dir, &grade_base)
            {
                spare = Some((dir.clone(), grade_base.clone()));
            } else {
                drop_trial_tree(repo_root, dir, golden, persisted);
            }
            archived = archive_trial_transcript(dir, is_claude, &run_id, &attempt_id);
        }
        let duration = started.elapsed().as_secs_f64().round_ties_even();
        let passed = outcome.as_ref().map(|o| o.passed).unwrap_or(false);
        let mut obs = serde_json::Map::new();
        obs.insert("fixture_prepared".into(), json!(workdir.is_some()));
        obs.insert("worker_required".into(), json!(task.prompt.is_some()));
        if task.prompt.is_some() {
            obs.insert("worker_started".into(), json!(spawned));
        }
        if task.prompt.is_some() && worker_timed_out {
            obs.insert("worker_timed_out".into(), json!(true));
        }
        if task.prompt.is_some() {
            obs.insert("worker_sealed".into(), json!(worker_sealed));
        }
        if let Some((path, session)) = &archived {
            obs.insert("kept_transcript".into(), json!(path.display().to_string()));
            obs.insert("worker_session_id".into(), json!(session));
        }
        if gate_blocked {
            obs.insert("gate_blocked".into(), json!(true));
        }
        obs.insert("grader_ran".into(), json!(outcome.is_some()));
        if let Some(o) = &outcome {
            obs.insert("grader_passed".into(), json!(o.passed));
        }
        if let Some(fields) = &lane_fields {
            if let Some(turns) = fields["model_turns"].as_u64() {
                obs.insert("model_turns".into(), json!(turns));
            }
        }
        if let Some(name) = &worker_name {
            obs.insert("worker".into(), json!(name));
        }
        let row_payload = json!({"obs": obs.clone(), "bank_rev": bank_rev});
        let verdict = crate::eval_attempt::classify(&row_payload, bank_rev.as_deref());
        let status = verdict.status.to_string();
        if attempt == 0 && !gate_blocked && status != "graded" {
            queue.push_front((i, 1));
        }
        let mut row = json!({
            "ts": now_iso(),
            "task_id": task.id,
            "tier": task.tier,
            "pass": passed,
            "reason": if passed { "" } else { reason.as_str() },
            "duration_s": duration,
            "repeat_index": i,
            "attempt_index": attempt,
            "attempt_id": attempt_id,
            "run_id": run_id,
            "obs": obs,
            "bank_rev": bank_rev,
            "tree_hash": tree,
            "worker_provider": spawn_harness,
            "variant": variant,
            "experiment_id": experiment_id,
        });
        if let Some(rev) = &overlay_rev {
            row["overlay_rev"] = json!(rev);
        }
        if let Some(rev) = &fixture_rev {
            row["fixture_rev"] = json!(rev);
        }
        if let Some(golden) = &task.golden {
            row["failure_type"] = json!(golden.failure_type);
        }
        row["seat"] = json!(if task.tags.iter().any(|t| t == "lead") {
            "lead"
        } else {
            "worker"
        });
        if !status.is_empty() {
            row["status"] = json!(status);
        }
        if let Some(l) = lane {
            let fields = lane_fields.unwrap_or_else(|| {
                let none = std::path::Path::new("");
                lane_evidence(
                    l,
                    spawn_harness.unwrap_or_default(),
                    task.prompt.is_some(),
                    false,
                    none,
                    started_wall,
                )
            });
            if let serde_json::Value::Object(fields) = fields {
                for (k, v) in fields {
                    row[k] = v;
                }
            }
            row["requested_account"] = json!(l.account);
        }
        if let Some(fields) = row.as_object_mut() {
            fields.insert(
                "harness_version".to_string(),
                match &harness_version {
                    Some(v) => json!(v),
                    None => serde_json::Value::Null,
                },
            );
        }
        let _ = super::history::append_attempt(history_path, &row);
        results.push(RunResult {
            task_id: task.id.clone(),
            tier: task.tier.clone(),
            passed,
            reason: if passed {
                String::new()
            } else {
                reason.clone()
            },
            duration_s: duration,
            repeat_index: i,
            variant: variant.to_string(),
            attempt_index: attempt,
            attempt_id: attempt_id.into(),
            status,
        });
    }
    if let Some((dir, _)) = spare {
        drop_trial_tree(repo_root, &dir, task.golden.is_some(), false);
    }
    results
}

fn drop_trial_tree(
    repo_root: &std::path::Path,
    dir: &std::path::Path,
    golden: bool,
    persisted: bool,
) {
    if golden {
        let _ = std::fs::remove_dir_all(dir);
    } else if !persisted {
        remove_worktree(repo_root, dir);
    }
}

/// True when *dir* still sits at *base* with no tracked, untracked or
/// ignored change: the next attempt can run in it as if freshly built.
fn untouched_tree(dir: &std::path::Path, base: &str) -> bool {
    let head = git_in(dir, &["rev-parse", "HEAD"]);
    let want = git_in(
        dir,
        &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
    );
    let clean = git_in(
        dir,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored",
            "--",
            ".",
            ":(exclude).fno-evals-tree",
        ],
    );
    matches!((head, want, clean), (Ok(h), Ok(w), Ok(c)) if h == w && c.is_empty())
}

/// A uuid4-shaped hex id from getrandom (16 bytes, version/variant bits).
fn uuid_v4() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let mut out = String::with_capacity(32);
    for byte in b {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// The row timestamp: Python isoformat's Z form, microseconds.
fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
