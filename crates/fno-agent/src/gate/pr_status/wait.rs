//! The wait loop (`fno do pr wait`): the one sanctioned watcher. Ported
//! from `fno.pr._wait` on top of the status cache: every tick coalesces, a
//! backoff window serves the row row degraded and the loop rides it out, and
//! the exit prints the gh spend, so a caller re-arms on truth.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::pr_status_facts::{GhProbe, RealGhProbe};
use crate::proc_table::ProcRow;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) const MIN_INTERVAL: f64 = 5.0;

/// The pending-backoff ceiling: while checks run, the gap between ticks
/// doubles up to here, then holds. A red or settled verdict is noticed at
/// the next tick, so the cap is the worst-case wake latency; the fleet's
/// own check cadence measures gaps in quarters of an hour, so five minutes
/// buys five times the ticks for a latency the callers already tolerate.
pub(crate) const PENDING_CAP: f64 = 300.0;

fn duration_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)^(\d+(?:\.\d+)?)([smh])?$").unwrap())
}

/// `30m` / `90s` / `1.5h` / plain seconds -> seconds; 0 on garbage.
pub(crate) fn parse_duration(text: &str) -> f64 {
    let Some(c) = duration_re().captures(text.trim()) else {
        return 0.0;
    };
    let n: f64 = c[1].parse().unwrap_or(0.0);
    let mult = match c.get(2).map(|m| m.as_str().to_lowercase()).as_deref() {
        Some("m") => 60.0,
        Some("h") => 3600.0,
        _ => 1.0,
    };
    n * mult
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// The local HEAD sha, free: the cache tick's head guard. The wait
/// runs from a worktree, so `git rev-parse HEAD` answers without GitHub;
/// None on any failure sends the tick down the network path.
pub(super) fn local_head_sha(cwd: &Path) -> Option<String> {
    let out = fno_proto::git::git_in(cwd)
        .args(["rev-parse", "HEAD"])
        .output_bounded(LOCAL_SECS)
        .ok()?;
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && sha.len() >= 40).then_some(sha)
}

/// The caller's pin: a literal sha, `HEAD` for the local checkout's own
/// HEAD (read free from git, no GitHub), or nothing. `HEAD` is the recipe
/// spelling: a command substitution cannot ride in the hinted command,
/// because a worktree session's Bash guard refuses one.
#[derive(Debug)]
pub(crate) enum ExpectHead {
    None,
    Sha(String),
    LocalUnresolved,
}

pub(crate) fn resolve_expect_head(payload: &Value) -> ExpectHead {
    let Some(raw) = payload
        .get("expect_head")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return ExpectHead::None;
    };
    if raw == "HEAD" {
        let cwd = Path::new(payload.get("cwd").and_then(Value::as_str).unwrap_or(""));
        return match local_head_sha(cwd) {
            Some(sha) => ExpectHead::Sha(sha),
            None => ExpectHead::LocalUnresolved,
        };
    }
    ExpectHead::Sha(raw.to_string())
}

/// The deterministic resume offset that spreads a fleet's waiters across
/// one interval instead of stacking them at hold expiry. Hash-derived from
/// (slug, pr): one PR keeps one phase across runs; different PRs spread.
/// No randomness, so a rerun resumes at the same place in the window.
pub(crate) fn resume_phase(slug: &str, pr: u64, interval: f64) -> f64 {
    if interval <= 0.0 {
        return 0.0;
    }
    let mut h = 5381u64;
    for b in slug.as_bytes() {
        h = h.wrapping_mul(0x0100_0000_0193).wrapping_add(u64::from(*b));
    }
    h = h
        .wrapping_mul(0x0100_0000_0193)
        .wrapping_add(pr.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    (h % 10_000) as f64 / 10_000.0 * interval
}

/// The note that separates this command from the hand-rolled loops it
/// replaces: the spender sees its spend at exit.
fn spend_note(calls: usize, ticks: usize, noun: &str) -> String {
    let snap = crate::gh_budget::snapshot(&crate::gh_budget::ledger_path(), now_ms());
    format!(
        "note: {calls} gh call(s) over {ticks} {noun} read(s) this invocation, \
         fleet budget {} of {} points in the last 60s{}\n",
        snap.points_60s,
        snap.cap,
        format!(
            "{}{}",
            crate::gh_etag::note_suffix(),
            crate::gh_poller::note_suffix()
        )
    )
}

/// One cache-coalesced tick's re-emit: the payload JSON on stdout, the
/// verdict and serve lines on stderr, then the spend note. Only the FINAL
/// tick's output is emitted (`_wait._emit`).
fn emit_tick(payload: &Value, lines: &[String], calls: usize, ticks: usize) -> (String, String) {
    let stdout = format!("{}\n", serde_json::to_string(payload).unwrap_or_default());
    let mut stderr = String::new();
    if !lines.is_empty() {
        stderr.push_str(&lines.join("\n"));
        stderr.push('\n');
    }
    stderr.push_str(&spend_note(calls, ticks, "status"));
    (stdout, stderr)
}

/// The settled/red/green loop. `poll` is one cache-coalesced tick returning
/// (code, payload, stderr lines, this tick's gh calls); `on_red` cancels
/// the red head's runs still in flight and returns one line per run, or
/// None when the live read shows the red belongs to an earlier attempt, so
/// the wait keeps waiting; `sleeper` and `now` are injectable so tests
/// stage the clock. Only the final tick re-emits.
#[allow(clippy::too_many_arguments)]
pub(crate) fn wait_status(
    pr: u64,
    until: &str,
    expect_head: Option<&str>,
    timeout: f64,
    interval: f64,
    mut poll: impl FnMut() -> (i32, Value, Vec<String>, usize),
    mut on_red: impl FnMut(&Value) -> Option<Vec<String>>,
    mut sleeper: impl FnMut(f64),
    now: impl Fn() -> f64,
) -> (i32, String, String) {
    let interval = interval.max(MIN_INTERVAL);
    let deadline = now() + timeout.max(0.0);
    let mut ticks = 0usize;
    let mut calls = 0usize;
    let mut pending_ticks: i32 = 0;
    loop {
        ticks += 1;
        let (rc, mut payload, lines, tick_calls) = poll();
        calls += tick_calls;
        // The payload already names the conflict. A degraded backoff serve
        // (`stale_reason`) cannot prove the head is still the conflicting
        // one, so it rides out; a non-open PR is not a rebase errand.
        let conflicting = payload.get("mergeable").and_then(Value::as_str) == Some("CONFLICTING")
            && payload.get("pr_state").and_then(Value::as_str) == Some("OPEN")
            && payload.get("stale_reason").is_none();
        if conflicting {
            let head = payload
                .get("head")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(8)
                .collect::<String>();
            let (stdout, stderr) = emit_tick(&payload, &lines, calls, ticks);
            return (
                5,
                stdout,
                format!("{stderr}{}", conflict_receipt(pr, &head)),
            );
        }
        // The pinned wait: the caller named the sha it pushed, so a live read
        // at any other head would answer settled about the wrong commit (the
        // merged-PR shape: the PR head stops moving while the branch does).
        // Exit 6 at once; waiting cannot fix it. A degraded serve names no
        // head and rides out like a stale red, so a backoff never fakes a
        // mismatch.
        if let Some(expected) = expect_head {
            let degraded = payload.get("stale_reason").is_some();
            let actual = payload.get("head").and_then(Value::as_str).unwrap_or("");
            if !degraded && !actual.is_empty() && !actual.eq_ignore_ascii_case(expected) {
                let note = payload
                    .as_object_mut()
                    .and_then(|obj| super::compose::apply_expect_head(obj, expected));
                if let Some(note) = note {
                    let mut lines = lines;
                    if let Some(first) = lines.first_mut() {
                        *first = super::compose::verdict_line(&payload);
                    }
                    let (stdout, mut stderr) = emit_tick(&payload, &lines, calls, ticks);
                    stderr.push_str(&note);
                    stderr.push('\n');
                    return (6, stdout, stderr);
                }
            }
        }
        let done = match until {
            "green" => payload.get("green").and_then(Value::as_bool),
            _ => payload.get("settled").and_then(Value::as_bool),
        };
        // One failed check already decides this head: cancel its runs still
        // in flight and wake now, so the fix starts and the CI slots free.
        // `green` waits on the ci-required aggregate instead. A degraded
        // serve cannot prove the failure belongs to the current head, so it
        // rides out.
        let red = until != "green"
            && payload.get("verdict").and_then(Value::as_str) == Some("red")
            && payload.get("stale_reason").is_none();
        let mut stale_red = false;
        if red {
            match on_red(&payload) {
                Some(cancelled) => {
                    let (stdout, mut stderr) = emit_tick(&payload, &lines, calls, ticks);
                    for line in cancelled {
                        stderr.push_str(&line);
                        stderr.push('\n');
                    }
                    return (rc, stdout, stderr);
                }
                // No live verdict: the red is the old attempt's or made only
                // of cancelled checks, and so is its settled flag. Wait for
                // the rerun, cancel nothing.
                None => stale_red = true,
            }
        }
        if done == Some(true) && !stale_red {
            let (stdout, stderr) = emit_tick(&payload, &lines, calls, ticks);
            return (rc, stdout, stderr);
        }
        // While checks run, double the gap up to the cap: a pending PR buys
        // its live reads on a growing cadence instead of every interval.
        // Any other payload (red, green, conflicting, degraded, settled)
        // restores the base interval, so a wake stays one tick away.
        let pending = payload.get("verdict").and_then(Value::as_str) == Some("pending")
            && payload.get("settled").and_then(Value::as_bool) != Some(true);
        pending_ticks = if pending {
            pending_ticks.saturating_add(1)
        } else {
            0
        };
        let nap = if pending_ticks > 0 {
            (interval * 2f64.powi(pending_ticks - 1)).min(interval.max(PENDING_CAP))
        } else {
            interval
        };
        if now() + nap > deadline {
            let (stdout, stderr) = emit_tick(&payload, &lines, calls, ticks);
            let verdict = payload
                .get("verdict")
                .and_then(Value::as_str)
                .unwrap_or("None");
            let stderr = format!(
                "{stderr}wait: still not {until} after {}s; last verdict {verdict}. \
                 Re-arm the wait or read the PR.\n",
                timeout as i64
            );
            // A red with no live verdict times out pending, never red.
            let code = if rc == 0 || stale_red { 2 } else { rc };
            return (code, stdout, stderr);
        }
        sleeper(nap);
    }
}

fn conflict_receipt(pr: u64, head: &str) -> String {
    format!(
        "wait: PR {pr} is CONFLICTING at {head}. Integrate the \
         base (`fno do pr push`), then re-arm the wait.\n"
    )
}

/// The review loop: wake when a NEW review posts past the first-read
/// baseline. An unreadable tick is no-answer, never "no new review", so an
/// API blip cannot fake a wake.
pub(crate) fn wait_review(
    pr: u64,
    timeout: f64,
    interval: f64,
    mut counter: impl FnMut() -> Option<i64>,
    mut sleeper: impl FnMut(f64),
    now: impl Fn() -> f64,
    calls: impl Fn() -> usize,
) -> (i32, String, String) {
    let interval = interval.max(MIN_INTERVAL);
    let deadline = now() + timeout.max(0.0);
    let mut baseline: Option<i64> = None;
    let mut last: Option<i64> = None;
    let mut ticks = 0usize;
    loop {
        ticks += 1;
        if let Some(count) = counter() {
            last = Some(count);
            if baseline.is_none() {
                baseline = Some(count);
            } else if count > baseline.unwrap_or(0) {
                let b = baseline.unwrap_or(0);
                let stderr = format!(
                    "wait: {} new review(s) on PR {pr} ({b} -> {count}).\n{}",
                    count - b,
                    spend_note(calls(), ticks, "review")
                );
                return (0, String::new(), stderr);
            }
        }
        if now() + interval > deadline {
            let observed = match last {
                None => "no read succeeded".to_string(),
                Some(n) => format!("last count {n}"),
            };
            let stderr = format!(
                "wait: still no new review after {}s; {observed}. \
                 Re-arm the wait or read the PR.\n",
                timeout as i64,
            );
            return (2, String::new(), stderr);
        }
        sleeper(interval);
    }
}

/// The merge-slot loop: wake the moment the slot is free for this PR, so a
/// ready PR does not sleep out a heartbeat while the slot sits idle. `busy`
/// is a local claims read: `Some(true)` another merge holds the slot or the
/// door lock, `Some(false)` free, `None` unreadable (no-answer, never free).
pub(crate) fn wait_slot(
    pr: u64,
    timeout: f64,
    interval: f64,
    mut busy: impl FnMut() -> Option<bool>,
    mut sleeper: impl FnMut(f64),
    now: impl Fn() -> f64,
) -> (i32, String, String) {
    let interval = interval.max(MIN_INTERVAL);
    let deadline = now() + timeout.max(0.0);
    loop {
        if busy() == Some(false) {
            let stderr = format!("wait: the merge slot is free for PR {pr}; retry the merge.\n");
            return (0, String::new(), stderr);
        }
        if now() + interval > deadline {
            let stderr = format!(
                "wait: the merge slot stayed busy for {}s. Re-arm the wait or read the PR.\n",
                timeout as i64,
            );
            return (2, String::new(), stderr);
        }
        sleeper(interval);
    }
}

/// The lock file one live wait holds: keyed by session, repo, PR and
/// `--until` mode, so a second wait of the same shape from the same session
/// meets it while a different mode (a `review` wait beside a `settled` one)
/// does not. The flock dies with its holder, so a killed wait leaves nothing
/// to clean up.
fn wait_lock_path(
    dir: &Path,
    session: &str,
    slug: &str,
    pr: u64,
    until: &str,
) -> std::path::PathBuf {
    let key: String = format!("{session}-{slug}-{pr}-{until}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join("pr-wait").join(format!("{key}.lock"))
}

/// The live wait that already holds the lock, as the receipt names it.
#[derive(Debug)]
struct WaitHeld {
    pr: u64,
    until: String,
    pid: String,
}

impl std::fmt::Display for WaitHeld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let pid = if self.pid.is_empty() {
            "unknown"
        } else {
            &self.pid
        };
        writeln!(
            f,
            "fno do pr wait: this session already runs a wait on PR {} --until {} \
             (pid {pid}). Nothing starts a second one. End the turn on the first wait's \
             <watching> tag; it wakes this session when it exits. A different --until \
             mode is allowed.",
            self.pr, self.until
        )
    }
}

/// Take the one-wait-per-shape lock, or name the wait that holds it. `Ok(None)`
/// is the no-guard answer: no session id or no lock dir means nothing to key
/// on, and a wait never fails for want of a guard. A holder `orphaned` proves
/// to be outside this session's host wakes nobody when it exits, so its lock
/// file is replaced and the process is left to end at its own bound.
fn single_wait_guard(
    dir: Option<&Path>,
    session: Option<&str>,
    slug: &str,
    pr: u64,
    until: &str,
    orphaned: &dyn Fn(u32) -> bool,
) -> Result<Option<crate::gh_budget::FileLock>, WaitHeld> {
    let (Some(dir), Some(session)) = (dir, session) else {
        return Ok(None);
    };
    let path = wait_lock_path(dir, session, slug, pr, until);
    let holder = || {
        std::fs::read_to_string(&path)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let mut replaced = false;
    loop {
        match crate::gh_budget::FileLock::try_acquire_with(&path, 1, 0) {
            Ok(lock) => return Ok(Some(lock)),
            // An unwritable lock dir is no reason to refuse the wait: only the
            // "locked elsewhere" error from `FileLock` means a live holder.
            Err(err) if !err.contains("locked elsewhere") => return Ok(None),
            Err(_) => {
                let pid = holder();
                // The second read drops a race with another taker: the file
                // must still name the orphan when it is unlinked.
                if !replaced
                    && pid.parse::<u32>().is_ok_and(orphaned)
                    && holder() == pid
                    && std::fs::remove_file(&path).is_ok()
                {
                    replaced = true;
                    continue;
                }
                return Err(WaitHeld {
                    pr,
                    until: until.to_string(),
                    pid,
                });
            }
        }
    }
}

/// The process that hears a background command exit: the nearest harness
/// ancestor. `session_identity_from_table` answers a different question and
/// refuses a `claude bg-spare` row, the very host a background session runs
/// in.
#[derive(Debug, PartialEq)]
enum WaitHost {
    Pid(u32),
    /// Every ancestor was read and none is a harness: the host is gone.
    Detached,
    Unreadable,
}

fn wait_host(
    table: &BTreeMap<u32, ProcRow>,
    hidden: &dyn Fn(u32) -> Option<(u32, String)>,
    start_pid: u32,
) -> WaitHost {
    const MAX_DEPTH: usize = 25;
    let mut pid = start_pid;
    for _ in 0..MAX_DEPTH {
        let row = table.get(&pid).map(|r| (r.ppid, r.command.clone()));
        let Some((ppid, command)) = row.or_else(|| hidden(pid)) else {
            return WaitHost::Unreadable;
        };
        if crate::self_identity::harness_name_of_command(&command).is_some() {
            return WaitHost::Pid(pid);
        }
        if ppid == 0 || ppid == pid {
            return WaitHost::Detached;
        }
        pid = ppid;
    }
    WaitHost::Unreadable
}

/// Whether `holder` runs outside `me`'s host, so its exit wakes another host
/// or nobody. A start-time compare cannot say this: Claude forks a spare
/// before the session that later binds to it, so a fresh host can be older
/// than the orphan. An unreadable side proves nothing.
fn holder_is_orphan(
    table: &BTreeMap<u32, ProcRow>,
    hidden: &dyn Fn(u32) -> Option<(u32, String)>,
    me: u32,
    holder: u32,
) -> bool {
    let WaitHost::Pid(host) = wait_host(table, hidden, me) else {
        return false;
    };
    match wait_host(table, hidden, holder) {
        WaitHost::Pid(other) => other != host,
        WaitHost::Detached => true,
        WaitHost::Unreadable => false,
    }
}

/// How long past `--timeout` the whole command may run: room for one slow
/// read that began inside the bound.
const WAIT_GRACE: Duration = Duration::from_secs(60);

/// The read in progress, shared so the bound can name the one that hung.
#[derive(Clone)]
struct Step(Arc<Mutex<&'static str>>);

impl Step {
    fn new(name: &'static str) -> Self {
        Step(Arc::new(Mutex::new(name)))
    }

    fn set(&self, name: &'static str) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = name;
    }

    fn name(&self) -> &'static str {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Run `work` on a second thread and answer within `timeout` plus `grace`.
/// The loops read their deadline only between reads, so a read that never
/// returns would hold them for good. Past the limit the caller returns, the
/// process ends, and its wait lock ends with it.
fn bounded_wait(
    timeout: f64,
    grace: Duration,
    step: &Step,
    work: impl FnOnce() -> (i32, String, String) + Send + 'static,
) -> (i32, String, String) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // The receiver is gone once the limit passed; nobody reads this.
        tx.send(work()).ok();
    });
    let limit = Duration::try_from_secs_f64(timeout)
        .unwrap_or(Duration::MAX)
        .saturating_add(grace);
    let why = match rx.recv_timeout(limit) {
        Ok(answer) => return answer,
        Err(mpsc::RecvTimeoutError::Timeout) => format!(
            "{} never came back; stopped {}s past the {}s timeout",
            step.name(),
            grace.as_secs(),
            timeout as i64
        ),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            format!("the wait died during {}", step.name())
        }
    };
    (
        2,
        String::new(),
        format!("wait: {why}. Re-arm the wait or read the PR.\n"),
    )
}

/// One armed wait past its argument checks.
struct WaitCall<'a> {
    cwd: &'a Path,
    pr: u64,
    until: &'a str,
    timeout: f64,
    interval: f64,
    /// The repo the session node's rows pin for this PR, when one does.
    slug_override: Option<String>,
    step: &'a Step,
}

fn sleep_secs(s: f64) {
    std::thread::sleep(Duration::from_secs_f64(s));
}

fn elapsed_clock() -> impl Fn() -> f64 + Copy {
    let start = Instant::now();
    move || start.elapsed().as_secs_f64()
}

/// The `status-wait` door op: `{cwd, pr, until, timeout, interval}`.
/// Durations parse from the CLI's raw strings (`15m`, `60`).
pub(crate) fn run_wait(payload: &Value) -> (i32, String, String) {
    let cwd_str = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
    // The flag arguments validate first: a usage error answers before the
    // resolve spends a read.
    let field = |key: &str, default: f64| -> f64 {
        match payload.get(key) {
            Some(Value::String(s)) => parse_duration(s),
            Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
            _ => default,
        }
    };
    let timeout = field("timeout", 900.0);
    let interval = field("interval", 60.0);
    if timeout <= 0.0 || interval <= 0.0 {
        return (
            2,
            String::new(),
            "fno do pr wait: --timeout/--interval must parse (30m, 90s, 1h)\n".into(),
        );
    }
    let until = payload
        .get("until")
        .and_then(Value::as_str)
        .unwrap_or("settled");
    if !matches!(until, "settled" | "red" | "green" | "review" | "slot") {
        return (
            2,
            String::new(),
            "fno do pr wait: --until must be one of settled/red/green/review/slot\n".into(),
        );
    }
    let step = Step::new("the PR lookup");
    let worker_step = step.clone();
    let payload = payload.clone();
    let cwd = PathBuf::from(cwd_str);
    let until = until.to_string();
    bounded_wait(timeout, WAIT_GRACE, &step, move || {
        armed_wait(&payload, &cwd, &until, timeout, interval, &worker_step)
    })
}

/// Resolve the PR, take the one-wait lock and run the loop `until` names.
fn armed_wait(
    payload: &Value,
    cwd: &Path,
    until: &str,
    timeout: f64,
    interval: f64,
    step: &Step,
) -> (i32, String, String) {
    // The bare spelling (pr 0) resolves the current branch's PR once, up
    // front, over the same branch-scoped read bare `pr info` uses; a resolve
    // failure is a usage refusal naming the explicit spelling, never a
    // 404-per-tick loop against PR 0.
    let pr = match super::lists::operand_pr_number(payload, cwd, "fno do pr wait") {
        Ok(pr) => pr,
        Err(reason) => return (2, String::new(), format!("{}\n", reason.text)),
    };
    // The session node's PR repo pins every PR read: the repo the node's
    // rows record for THIS pr, so a cross-repo additional_prs row pins its
    // own repo and a number no row names keeps the ambient origin (the
    // cutover shape: repo A checkout, repo B node).
    let slug_override: Option<String> = super::cache::payload_repo(payload)
        .or_else(|| crate::gate::loopcheck::pr_read::session_node_pr_repo(cwd, pr));
    let guard_slug = slug_override
        .clone()
        .or_else(|| super::cache::git_slug(cwd))
        .unwrap_or_default();
    let session = crate::claims::ambient_session_candidates()
        .into_iter()
        .next();
    let locks = crate::agents_config::machine_locks_dir();
    let orphaned = |holder: u32| {
        holder_is_orphan(
            &crate::self_identity::ancestry_table(),
            &crate::proc_table::hidden_process,
            std::process::id(),
            holder,
        )
    };
    let _one_wait = match single_wait_guard(
        locks.as_deref(),
        session.as_deref(),
        &guard_slug,
        pr,
        until,
        &orphaned,
    ) {
        Ok(guard) => guard,
        Err(held) => return (7, String::new(), held.to_string()),
    };
    let call = WaitCall {
        cwd,
        pr,
        until,
        timeout,
        interval,
        slug_override,
        step,
    };
    match until {
        "slot" => call.slot(),
        "review" => call.review(),
        _ => match resolve_expect_head(payload) {
            ExpectHead::None => call.status(None),
            ExpectHead::Sha(sha) => call.status(Some(&sha)),
            ExpectHead::LocalUnresolved => (
                4,
                String::new(),
                "fno do pr wait: --expect-head HEAD cannot resolve in this checkout; \
                 run it from the worktree that holds the commit\n"
                    .into(),
            ),
        },
    }
}

impl WaitCall<'_> {
    fn slot(&self) -> (i32, String, String) {
        self.step.set("the merge slot read");
        let (cwd, pr) = (self.cwd, self.pr);
        // The base ref resolves once; an unresolved one retries per tick.
        let pinned = self
            .slug_override
            .clone()
            .or_else(|| super::cache::git_slug(cwd));
        let mut base: Option<String> = None;
        let busy = || {
            if base.is_none() {
                let slug = pinned.clone().or_else(|| super::cache::git_slug(cwd))?;
                base = pr_base_ref(&RealGhProbe, cwd, &slug, pr);
            }
            let held = crate::authorized_merge::merge_slot_holder(cwd, base.as_deref()?)
                .is_some_and(|m| m != pr);
            Some(held || !crate::merge_command::merge_lock_is_free(cwd))
        };
        wait_slot(
            pr,
            self.timeout,
            self.interval,
            busy,
            sleep_secs,
            elapsed_clock(),
        )
    }

    fn review(&self) -> (i32, String, String) {
        self.step.set("the review read");
        let (cwd, pr) = (self.cwd, self.pr);
        // The slug resolves once, not per tick; an unresolvable slug retries
        // per tick, so a transient failure never wedges the wait. The node
        // pin outranks the ambient origin on both the first resolve and the
        // per-tick retry.
        let pinned = self
            .slug_override
            .clone()
            .or_else(|| super::cache::git_slug(cwd));
        let probe = crate::pr_status::cache::CountingProbe {
            inner: RealGhProbe,
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        // A review at a conflicting head is wasted: the rebase that clears
        // the conflict moves the head, and coverage is keyed by head. One
        // probe up front refuses at once, as the status waits do. An
        // unreadable probe rides on into the loop.
        if let Some(slug) = pinned.as_deref() {
            if let Some(head) = conflicting_open_head(&probe, cwd, slug, pr) {
                return (5, String::new(), conflict_receipt(pr, &head));
            }
        }
        let counter = || {
            // No hold skip: the read chain (app-token swap, GraphQL route)
            // answers through a live hold, so a rate-limited tick still
            // counts reviews instead of riding out to hold expiry.
            let slug = match &pinned {
                Some(s) => s.clone(),
                None => match self
                    .slug_override
                    .clone()
                    .or_else(|| super::cache::git_slug(cwd))
                {
                    Some(s) => s,
                    None => return None,
                },
            };
            review_count(&probe, cwd, &slug, pr)
        };
        let calls = || probe.calls.load(Ordering::SeqCst);
        wait_review(
            pr,
            self.timeout,
            self.interval,
            counter,
            sleep_secs,
            elapsed_clock(),
            calls,
        )
    }

    fn status(&self, expect_head: Option<&str>) -> (i32, String, String) {
        let (cwd, pr, step) = (self.cwd, self.pr, self.step);
        let cwd_str = cwd.to_string_lossy();
        let clock = elapsed_clock();
        // The resume spread keys on the repo and PR: resolved once here, and
        // the hold state carried across ticks so the live->clear edge fires
        // the phase sleep exactly once.
        let slug = super::cache::git_slug(cwd);
        let mut prev_hold_live =
            crate::gh_budget::snapshot(&crate::gh_budget::ledger_path(), now_ms())
                .backoff_remaining_s
                > 0;
        let mut poll = || {
            step.set("the local head and cache read");
            // The hold read here only spaces the fleet's first post-hold read
            // (the transition beat below): it no longer gates the tick's reads.
            // The route chain answers through a live hold, so the old skip
            // manufactured "no answer" while the app-token and GraphQL routes
            // were still untried. Retrying on a fixed interval is what
            // sustained the 2026-10-18 secondary-refusal herd, so the spread
            // beat stays.
            let hold_live = crate::gh_budget::snapshot(&crate::gh_budget::ledger_path(), now_ms())
                .backoff_remaining_s
                > 0;
            if prev_hold_live && !hold_live {
                if let Some(s) = &slug {
                    // The spread never spends past the caller's deadline: a hold
                    // clearing on the last scheduled tick would otherwise sleep
                    // a full interval and read after the timeout expired.
                    let remaining = (self.timeout - clock()).max(0.0);
                    let phase =
                        resume_phase(&s.replace('/', "--"), pr, self.interval).min(remaining);
                    if phase > 0.0 {
                        sleep_secs(phase);
                    }
                }
            }
            prev_hold_live = hold_live;
            // The cache tick: a young row minted for the local HEAD answers
            // with no gh call - the head guard is the sha local git read for
            // free. One exception: a settled-plateau serve re-checks the head's
            // newest run (one conditional listing read, a 304 when unchanged),
            // so a row minted before a same-head re-fire cannot replay its
            // green. A miss (no row, expired, a pushed head) falls to the
            // network path below, same as today.
            if let Some(sha) = local_head_sha(cwd) {
                if let Some((code, payload, lines, calls)) =
                    super::cache::fresh_tick(cwd, pr, Some(&sha), self.slug_override.as_deref())
                {
                    return (code, payload, lines, calls);
                }
            }
            // No hold gate on the head read: the route chain answers through a
            // live hold, so the tick reads the head it would have skipped and
            // the cache serves the row minted for THAT answer. The spread beat
            // above still spaces the fleet's first post-hold read.
            step.set("the live head read");
            let (head, head_calls) =
                super::cache::head_read_in(cwd, pr, self.slug_override.as_deref());
            let block = head.unwrap_or_else(|| json!({"head_sha": ""}));
            step.set("the live status read");
            let (code, payload, lines, tick_calls) = super::cache::cached_status_in(
                &cwd_str,
                pr,
                false,
                Some(&block),
                true,
                self.slug_override.as_deref(),
            );
            (code, payload, lines, tick_calls + head_calls)
        };
        let on_red = |payload: &Value| {
            step.set("the red-run cancel");
            let head = payload.get("head").and_then(Value::as_str).unwrap_or("");

            cancel_in_flight("gh", cwd, pr, head, self.slug_override.as_deref())
        };
        let (code, stdout, mut stderr) = wait_status(
            pr,
            self.until,
            expect_head,
            self.timeout,
            self.interval,
            &mut poll,
            on_red,
            sleep_secs,
            clock,
        );
        // An unsettled or red end can be the CI tier's own cancel. Say so,
        // or the reader hunts for a failure that is not there.
        #[derive(serde::Deserialize, Default)]
        struct LastTick {
            head: Option<String>,
        }
        if matches!(code, 1 | 2) {
            step.set("the slot pause read");
            // A tick that prints no JSON names no head, so no pause is read.
            let tick: LastTick = serde_json::from_str(&stdout).unwrap_or_default();
            let head = tick.head.unwrap_or_default();
            if let Some(note) = crate::ci_tier::slot_pause(cwd, pr, &head) {
                stderr.push_str(&format!("wait: {note}\n"));
            }
        }
        (code, stdout, stderr)
    }
}

/// Whether the red holds no live verdict: the one rule behind every red
/// cancel (the wait, the daemon's `ci_cadence` arm and the push guard).
///
/// A cancelled check is no result, so a red made only of cancelled checks
/// reads pending here. The ci-required aggregate only sums up the rows
/// beside it, so those rows decide. When none of them failed, the aggregate
/// is out of date while anything runs, or once a rerun has passed after it.
/// Otherwise: whether every failure in the live `latest` rows predates its
/// run's current attempt. A rerun keeps the run id and restarts the run
/// clock, so a failed job that completed before `run_started_at` is the old
/// attempt's. Two windows serve that red: a cached status row minted
/// before the rerun, and the check-runs list before the rerun mints its
/// jobs. Live rows with no failure at all are stale too: the red was the
/// cache's. With nothing left in flight an old failure is final, as after
/// a partial rerun. A failed row with no completion time or no listed run
/// is never stale.
pub(crate) fn red_is_stale(latest: &[Value], runs: &[Value]) -> bool {
    #[derive(serde::Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct Row {
        name: Option<String>,
        workflow: Option<String>,
        bucket: Option<String>,
        link: Option<String>,
        completed_at: Option<String>,
    }
    #[derive(serde::Deserialize, Default)]
    #[serde(default)]
    struct Run {
        id: Option<u64>,
        status: Option<String>,
        conclusion: Option<String>,
        run_attempt: Option<u64>,
        run_started_at: Option<String>,
        updated_at: Option<String>,
    }
    let rows: Vec<Row> = latest.iter().map(crate::lenient_de::parse).collect();
    let runs: Vec<Run> = runs.iter().map(crate::lenient_de::parse).collect();
    let run_of = |row: &Row| {
        let id = crate::pr_push::run_id(row.link.as_deref()?)?;
        runs.iter().find(|run| run.id == Some(id))
    };
    // A cancelled attempt can leave its jobs reading `fail`, though the run
    // itself concluded `cancelled`: a ghost, no result, so it is no failure.
    let (aggregate, failed): (Vec<&Row>, Vec<&Row>) = rows
        .iter()
        .filter(|row| row.bucket.as_deref() == Some("fail"))
        .filter(|row| run_of(row).and_then(|run| run.conclusion.as_deref()) != Some("cancelled"))
        .partition(|row| is_aggregate(row.name.as_deref(), row.workflow.as_deref()));
    // A queued rerun shows in the runs listing before it mints a check row.
    let in_flight = rows.iter().any(|row| {
        !matches!(
            row.bucket.as_deref(),
            Some("pass" | "fail" | "skipping" | "cancel")
        )
    }) || runs
        .iter()
        .any(|run| run.status.as_deref() != Some("completed"));
    if failed.is_empty() {
        let rerun_passed_after = |done: &str| {
            runs.iter().any(|run| {
                run.run_attempt.unwrap_or(1) > 1
                    && run.conclusion.as_deref() == Some("success")
                    && run.updated_at.as_deref().is_some_and(|at| at > done)
            })
        };
        return in_flight
            || aggregate.iter().all(|row| {
                row.completed_at
                    .as_deref()
                    .is_some_and(|done| !done.is_empty() && rerun_passed_after(done))
            });
    }
    in_flight
        && failed.iter().all(|row| {
            let done = row.completed_at.as_deref().unwrap_or("");
            run_of(row)
                .and_then(|run| run.run_started_at.as_deref())
                .is_some_and(|attempt_start| !done.is_empty() && done < attempt_start)
        })
}

/// Whether a check row is the ci-required aggregate, by its job name or its
/// workflow file. The aggregate fails seconds after a hold label lands, and
/// the runs listing can lag the check-runs listing then: the row's workflow
/// falls back to its check-suite id, so the file test alone would miss it.
fn is_aggregate(name: Option<&str>, workflow: Option<&str>) -> bool {
    name == Some(super::AGGREGATE_JOB)
        || workflow.is_some_and(|file| file.ends_with("/ci-required.yml"))
}

/// Whether every failed row is the ci-required aggregate itself.
fn hold_only_red(latest: &[Value]) -> bool {
    let failed: Vec<crate::pr_status::de::RowTail> = latest
        .iter()
        .map(crate::lenient_de::parse::<crate::pr_status::de::RowTail>)
        .filter(|row| row.bucket.as_deref() == Some("fail"))
        .collect();
    !failed.is_empty()
        && failed
            .iter()
            .all(|row| is_aggregate(row.name.as_deref(), row.workflow.as_deref()))
}

/// The tail of the line `cancel_in_flight` returns when main carries every
/// failing check, so the daemon's wake can say nothing was cancelled.
pub(crate) const MAIN_CARRIED_NOTE: &str = "also fails on main; no run cancelled";

/// Cancel the Actions runs still testing a red `head`, one line per run;
/// None when the live rows show the red belongs to an earlier attempt, or
/// when the red is the pr-hold label speaking through the ci-required
/// aggregate with no real failing row beside it - a red no commit on this
/// branch heals, so the wait keeps polling until the hold releases. The
/// same aggregate-only red over runs the CI tier paused is None too.
/// A red whose every failing check also fails on main cancels nothing and
/// returns one line saying so; an unreadable main keeps the cancel.
/// A failed read or cancel is printed, never hidden. The cancel lands one
/// `ci_wait_cancel` row naming its cause: the failing checks, the head,
/// the PR, and each run's result.
pub(crate) fn cancel_in_flight(
    gh_bin: &str,
    cwd: &Path,
    pr: u64,
    head: &str,
    repo: Option<&str>,
) -> Option<Vec<String>> {
    if let (Some(asked), Some(local)) = (repo, super::cache::git_slug(cwd)) {
        if !crate::backlog::pr_link::same_repo_slug(
            asked,
            &local,
            &crate::backlog::pr_link::repo_alias_map(Some(cwd)),
        ) {
            return Some(Vec::new());
        }
    }
    let short: String = head.chars().take(8).collect();
    // pr.cancel_red_run = false leaves the runs in flight everywhere: the
    // wait reads the red verdict as final and cancels nothing (a sharded
    // suite wants every failure from its one run). The gate sits above the
    // staleness read, so even a rerun-in-progress red exits red.
    let cancel_red_run = crate::agents_config::config_lookup(cwd, &["pr", "cancel_red_run"])
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if !cancel_red_run {
        return Some(vec![format!(
            "wait: red at {short}; pr.cancel_red_run=false leaves the runs in flight"
        )]);
    }
    if head.is_empty() {
        return Some(vec![
            "wait: red, but the status names no head; no run cancelled".into(),
        ]);
    }
    let rows = match crate::pr_push::read_checks_rows(gh_bin, cwd, head) {
        Ok(rows) => rows,
        Err(e) => {
            return Some(vec![format!(
                "wait: cancel FAILED: cannot read the runs on {short}: {e}"
            )])
        }
    };
    // The evals gate is not CI: its row carries no run link, so left in the
    // failed set it can never read stale-attempt, and a gate red beside a
    // stale CI red would cancel the fresh rerun answering that red.
    // An outside hold is the same class: its red is external truth the PR
    // cannot heal, so left in the failed set it would cancel the PR's own
    // fresh runs over a defect no commit fixes. An outside-hold-only red
    // then reads stale (failed empty -> red_is_stale), and the wait keeps
    // polling until the deploy clears it. A body hold is the same class
    // again: its red fixes in the PR body, so the failed set drops it and
    // the fresh code runs keep flying. A real failing check beside either
    // hold still cancels as today. The shared rule with the push's
    // in-flight read lives in `cancellable_rows`.
    let rows = crate::pr_status::cancellable_rows(rows);
    let latest = crate::check_supersession::latest_per_name(&Value::Array(rows));
    // An unreadable runs listing proves no attempt old: the law's cancel runs.
    let listing = crate::pr_push::head_runs(gh_bin, cwd, head).unwrap_or_default();
    let live = latest.as_array().map(Vec::as_slice).unwrap_or(&[]);
    if red_is_stale(live, &listing) {
        return None;
    }
    // Nothing runs and the aggregate alone is red. Two reds are not final
    // and no commit on this branch heals them: a live pr-hold label, which
    // would red a rerun too, and a slot pause, whose runs the tier cancelled
    // and reruns. Keep polling. A label read that answers empty is no hold.
    if hold_only_red(live)
        && (crate::pr_admission::hold_label_live(gh_bin, cwd, pr)
            || crate::ci_tier::slot_pause_in(cwd, pr, head, &listing).is_some())
    {
        return None;
    }
    let pending: Vec<&Value> = latest
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            !matches!(
                row.get("bucket").and_then(Value::as_str).unwrap_or(""),
                "pass" | "fail" | "skipping" | "cancel"
            )
        })
        .collect();
    let runs = cancellable_runs(&pending, &listing);
    if runs.is_empty() {
        return Some(vec![format!(
            "wait: red at {short}; no run in flight to cancel"
        )]);
    }
    let cause: Vec<&str> = latest
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter(|row| row.get("bucket").and_then(Value::as_str) == Some("fail"))
                .filter_map(|row| row.get("name").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    // A red main carries too is no red this push heals, the class the
    // outside hold already is: cancelling would only hide the PR's other
    // shards. An unreadable main proves nothing, so the cancel runs.
    let cause_names: Vec<String> = cause.iter().map(|name| (*name).to_string()).collect();
    if crate::loopcheck::main_head_failing_checks(gh_bin, cwd)
        .is_some_and(|main| crate::loopcheck::is_pre_existing_main_red(&cause_names, &main))
    {
        return Some(vec![format!(
            "wait: red at {short}; {} {MAIN_CARRIED_NOTE}",
            cause.join(", ")
        )]);
    }
    let mut results = Vec::new();
    let mut cancelled = Vec::new();
    for id in &runs {
        match crate::pr_push::cancel_run(gh_bin, cwd, *id, "ci_wait") {
            Ok(_) => {
                results.push(json!({"run": id, "ok": true}));
                cancelled.push(format!("wait: red at {short}; cancelled run {id}"));
            }
            Err(e) => {
                results.push(json!({"run": id, "ok": false, "error": e}));
                cancelled.push(format!(
                    "wait: red at {short}; cancel of run {id} FAILED: {e}"
                ));
            }
        }
    }
    journal_cancel(cwd, pr, head, &cause, &results);
    Some(cancelled)
}

/// Check names of artifact jobs a merge gate reads: a paint PR's merge
/// needs the bell panel snapshot shots, and a red elsewhere on the head
/// does not make them worth re-running.
const SPARED_ARTIFACT_JOBS: [&str; 1] = ["bell panel snapshot shots"];

/// The pending runs a red may cancel. The cancel endpoint speaks runs, so a
/// run that hosts a pending artifact job stays alive whole: cancelling it
/// would kill the shots with it. A hand-started (`workflow_dispatch`) run
/// stays alive too.
fn cancellable_runs(pending: &[&Value], listing: &[Value]) -> Vec<u64> {
    let spared: Vec<&Value> = pending
        .iter()
        .copied()
        .filter(|row| {
            let tail = crate::lenient_de::parse::<crate::pr_status::de::RowTail>(row);
            SPARED_ARTIFACT_JOBS.contains(&tail.name.as_deref().unwrap_or(""))
        })
        .collect();
    let spared_runs = crate::pr_push::pending_run_ids(&spared);
    let dispatched = crate::pr_push::dispatch_run_ids(listing);
    crate::pr_push::pending_run_ids(pending)
        .into_iter()
        .filter(|id| !spared_runs.contains(id) && !dispatched.contains(id))
        .collect()
}

/// One `ci_wait_cancel` row per cancel action, best-effort: the stderr
/// lines reach the waiting session only, and the journal is the record
/// every other session reads. A missing home (tests) or a failed write
/// leaves the cancel itself untouched.
fn journal_cancel(cwd: &Path, pr: u64, head: &str, cause: &[&str], results: &[Value]) {
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return;
    };
    let row = json!({
        "slug": crate::pr_status::cache::git_slug(cwd),
        "pr": pr,
        "head": head,
        "cause": cause,
        "runs": results,
        "session_id": crate::claims::resolve_identity().0,
    });
    let path = crate::daemon::global_events_path(&home);
    if let Err(e) = crate::events::EventEmitter::new(path, "rust").emit("ci_wait_cancel", &row) {
        eprintln!("wait: the ci_wait_cancel row did not land ({e})");
    }
}

/// Reviews on `pr` via one conditional REST read; None when the read fails
/// (no-answer, never "no new review"). per_page=100 is load-bearing: gh api
/// fetches ONE page, so at the default 30 the count saturates and a 31st
/// review can never wake the wait. No `--jq`: the conditional door refuses
/// jq'd shapes, so the plain array read rides gh_etag and a 304 serves the
/// stored body at no core cost on every unchanged tick.
fn review_count<P: GhProbe>(probe: &P, cwd: &Path, slug: &str, pr: u64) -> Option<i64> {
    let args = vec![
        "api".to_string(),
        format!("repos/{slug}/pulls/{pr}/reviews?per_page=100"),
    ];
    let (ok, stdout, _) = probe.run_gh(cwd, &args).ok()?;
    if !ok {
        return None;
    }
    let body: Value = serde_json::from_str(&stdout).ok()?;
    body.as_array().map(|a| a.len() as i64)
}

/// The first 8 chars of the head sha when the PR is open and GitHub reports
/// it conflicting (`mergeable_state` "dirty"); None otherwise, and None when
/// the read fails (no-answer, never "conflicting"). `mergeable` is null
/// while GitHub computes it, so only the settled "dirty" state refuses.
fn conflicting_open_head<P: GhProbe>(probe: &P, cwd: &Path, slug: &str, pr: u64) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct PullRead {
        state: String,
        mergeable_state: String,
        head: PullHead,
    }
    #[derive(serde::Deserialize)]
    struct PullHead {
        sha: String,
    }
    let args = vec!["api".to_string(), format!("repos/{slug}/pulls/{pr}")];
    let (ok, stdout, _) = probe.run_gh(cwd, &args).ok()?;
    if !ok {
        return None;
    }
    let read: PullRead = serde_json::from_str(&stdout).ok()?;
    if read.state != "open" || read.mergeable_state != "dirty" {
        return None;
    }
    Some(read.head.sha.chars().take(8).collect())
}

/// The PR's base branch via one REST read; None when the read fails.
fn pr_base_ref<P: GhProbe>(probe: &P, cwd: &Path, slug: &str, pr: u64) -> Option<String> {
    let args = vec!["api".to_string(), format!("repos/{slug}/pulls/{pr}")];
    let (ok, stdout, _) = probe.run_gh(cwd, &args).ok()?;
    if !ok {
        return None;
    }
    let body: Value = serde_json::from_str(&stdout).ok()?;
    body.pointer("/base/ref")?.as_str().map(str::to_string)
}

#[cfg(test)]
#[path = "wait_tests.rs"]
mod tests;
