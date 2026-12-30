//! The ci_cadence arm: after `fno do pr push` lands a commit, the daemon
//! reads that PR's CI at 1, 15, 30 and 55 minutes, so no worker has to
//! remember to look.
//!
//! The push writes one `pr_push_landed` row. Each tick folds the recent rows,
//! keeps the newest push per branch, and reads the cached PR status at the
//! largest offset not yet journaled. A red whose every failing check sits on
//! heal's flake ledger is rerun once (or waited on while its runs still
//! test). A red whose every failing check names an outside hold
//! (`outside_holds::CHECKS`) is a hold: nothing is cancelled, nobody is
//! woken, and the later offsets keep reading - the deploy that clears it
//! turns the same read green. A red whose every failing check names a
//! PR-body hold (`body_holds::CHECKS`) is a body fix: nothing is
//! cancelled and the pushing session is woken with the closure remedy
//! (`fno do pr closure-trailer`), while the head's code runs keep
//! testing the code that a body edit would merge. Only a refused wake
//! is not final, so the later offsets keep trying it. A red made only of
//! the ci-required aggregate, over runs the CI tier cancelled, is a slot
//! pause: the pushing session is told once, and the later offsets keep
//! reading. Any other red is real: the head's in-flight
//! runs are cancelled to free the shared runners, and the pushing session
//! is woken with the failing checks and the `fno do pr logs` line that
//! prints the log. A green,
//! a newer head, a closed PR or a delivered wake ends the series. Every read,
//! cancel and wake rides an existing reader: the status cache,
//! `wait::cancel_in_flight`, and burn-watch's mail/resume lane.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::paths::AgentsHome;
use crate::pr_status_facts::{GhProbe, RealGhProbe};

const INTERVAL: Duration = Duration::from_secs(60);
const WINDOW_MS: i64 = 2 * 60 * 60 * 1000;
const MAX_EVENTS: u32 = 10_000;
const RERUN_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const OFFSETS_S: [i64; 4] = [60, 900, 1800, 3300];
pub(crate) const PUSH_EVENT: &str = "pr_push_landed";
pub(crate) const CHECK_EVENT: &str = "ci_cadence_check";
/// Outcomes after which nothing on that push needs reading again.
const FINAL: &[&str] = &["green", "superseded", "woke", "red_no_session"];

#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Push {
    pub ts_ms: i64,
    pub branch: String,
    pub sha: String,
    pub cwd: String,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Check {
    pub branch: String,
    pub sha: String,
    pub offset_s: i64,
    pub outcome: String,
}

/// The checks due now: per branch, only the newest push, and for it the
/// largest elapsed offset not yet journaled. A daemon that was down reads
/// once at the latest offset instead of replaying the missed ones.
pub(crate) fn due(pushes: &[Push], checks: &[Check], now_ms: i64) -> Vec<(Push, i64)> {
    let mut newest: BTreeMap<(&str, &str), &Push> = BTreeMap::new();
    for push in pushes {
        let slot = newest
            .entry((push.cwd.as_str(), push.branch.as_str()))
            .or_insert(push);
        if push.ts_ms > slot.ts_ms {
            *slot = push;
        }
    }
    newest
        .into_values()
        .filter_map(|push| {
            let mine: Vec<&Check> = checks
                .iter()
                .filter(|c| c.sha == push.sha && c.branch == push.branch)
                .collect();
            if mine.iter().any(|c| FINAL.contains(&c.outcome.as_str())) {
                return None;
            }
            let elapsed_s = now_ms.saturating_sub(push.ts_ms) / 1000;
            let offset = OFFSETS_S.into_iter().filter(|o| *o <= elapsed_s).max()?;
            let done = mine.iter().map(|c| c.offset_s).max();
            done.map_or(true, |d| offset > d)
                .then(|| (push.clone(), offset))
        })
        .collect()
}

#[derive(Debug, PartialEq)]
pub(crate) enum Verdict {
    Pending,
    Green,
    Superseded,
    FlakeWait,
    FlakeRerun(Vec<u64>),
    /// A red whose every failing check names an outside hold: no cancel, no
    /// wake, and the later offsets keep reading - the deploy that clears it
    /// turns the same read green.
    OutsideHold,
    /// A red whose every failing check names a PR-body hold
    /// (`body_holds::CHECKS`): the fix is a body edit, so no run is
    /// cancelled and the pusher is woken with the body remedy.
    BodyHold,
    Real,
}

/// One read's verdict. `failing` is (check name, run id) from the live rows
/// of the pushed head; `flakes` is the check names heal's ledger saw pass on
/// a rerun. A flake gets one rerun per head: a red after it is real.
pub(crate) fn decide(
    sha: &str,
    payload: &Value,
    failing: &[(String, Option<u64>)],
    in_flight: bool,
    flakes: &HashSet<String>,
    rerun_before: bool,
) -> Verdict {
    // A degraded serve proves nothing about this head, not even that it
    // moved on, so it never ends the series.
    if payload.get("stale_reason").is_some() {
        return Verdict::Pending;
    }
    let head = payload.get("head").and_then(Value::as_str).unwrap_or("");
    let open = payload.get("pr_state").and_then(Value::as_str) == Some("OPEN");
    if !open || (!head.is_empty() && head != sha) {
        return Verdict::Superseded;
    }
    if payload.get("green").and_then(Value::as_bool) == Some(true) {
        return Verdict::Green;
    }
    if payload.get("verdict").and_then(Value::as_str) != Some("red") || failing.is_empty() {
        return Verdict::Pending;
    }
    // The ci-required aggregate only sums up the rows beside it, so a red
    // with other failing rows is judged on those.
    let named: Vec<&(String, Option<u64>)> = failing
        .iter()
        .filter(|(name, _)| name != crate::pr_status::AGGREGATE_JOB)
        .collect();
    let failing: Vec<&(String, Option<u64>)> = if named.is_empty() {
        failing.iter().collect()
    } else {
        named
    };
    // An outside hold: every failing check names a row whose fix lands
    // outside this PR. Cancelling the head's own runs would stop the tests
    // that are not the problem, and waking the pusher to "fix it" is advice
    // with no object. The hold is journaled as outcome outside_hold and the
    // later offsets keep reading: the deploy that clears it turns the same
    // read green and ends the series normally.
    if failing
        .iter()
        .all(|(name, _)| crate::outside_holds::is_outside_hold(name))
    {
        return Verdict::OutsideHold;
    }
    // A body hold: every failing check is a PR-body guard whose fix is a
    // body edit. The head's code runs are already testing the code a
    // body edit would merge, so cancelling them throws away green
    // evidence. Wake the pusher with the body remedy instead: nothing
    // is cancelled, and a refused wake is not final, so the later
    // offsets keep trying it.
    if failing
        .iter()
        .all(|(name, _)| crate::body_holds::is_body_hold(name))
    {
        return Verdict::BodyHold;
    }
    if rerun_before || !failing.iter().all(|(name, _)| flakes.contains(name)) {
        return Verdict::Real;
    }
    if in_flight {
        return Verdict::FlakeWait;
    }
    let mut runs: Vec<u64> = failing.iter().filter_map(|(_, run)| *run).collect();
    runs.sort_unstable();
    runs.dedup();
    if runs.is_empty() {
        Verdict::Real
    } else {
        Verdict::FlakeRerun(runs)
    }
}

/// The failing names for a wake line: at most three, then a count.
fn named_failing(failing: &[&str]) -> String {
    let mut named = failing
        .iter()
        .take(3)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if failing.len() > 3 {
        named.push_str(&format!(" and {} more", failing.len() - 3));
    }
    named
}

/// One line in short sentences: mail send refuses a newline and style-checks
/// the body, so the log stays behind `fno do pr logs` instead of riding here.
pub(crate) fn wake_text(
    pr: u64,
    sha: &str,
    offset_s: i64,
    failing: &[&str],
    cancel_enabled: bool,
) -> String {
    let cancel_note = if cancel_enabled {
        "The daemon cancelled the runs still in flight."
    } else {
        "The runs still in flight were left running (pr.cancel_red_run=false)."
    };
    format!(
        "{} {cancel_note} Read the log with `fno do pr logs {pr}`. Then fix it, commit, and run `fno do pr push --force-ci-cancel`.",
        wake_frame(pr, sha, offset_s, failing)
    )
}

/// The frame every daemon CI wake line shares: the PR, the short head,
/// the elapsed minutes, and the failing names.
fn wake_frame(pr: u64, sha: &str, offset_s: i64, failing: &[&str]) -> String {
    let short: String = sha.chars().take(8).collect();
    let named = named_failing(failing);
    format!(
        "Automatic CI notice from the fno daemon. PR {pr} is red at {short}, {} minutes after your push. Failing: {named}.",
        offset_s / 60
    )
}

/// The body-fix variant of `wake_text`: a red whose every failing check
/// names a PR-body hold. Nothing was cancelled (the head's code runs keep
/// testing the code the edit merges), so the line names the body remedy:
/// `fno do pr closure-trailer` prints the exact `Fixes` line, and appending
/// it re-runs the guards with no new commit.
pub(crate) fn body_hold_wake_text(pr: u64, sha: &str, offset_s: i64, failing: &[&str]) -> String {
    format!(
        "{} Nothing was cancelled: the fix is a PR body edit, so the runs still testing the head keep running. Run `fno do pr closure-trailer` and append the printed Fixes line to the PR body.",
        wake_frame(pr, sha, offset_s, failing)
    )
}

/// The main-carried variant of `wake_text`: every failing check also fails
/// on main, so no run was cancelled and a push to this branch cannot heal
/// the red.
pub(crate) fn main_carried_wake_text(
    pr: u64,
    sha: &str,
    offset_s: i64,
    failing: &[&str],
) -> String {
    format!(
        "{} Nothing was cancelled: main fails the same checks, so the runs still testing the head keep running. Fix main or wait for it, and read the log with `fno do pr logs {pr}` for any failure that is the PR's own.",
        wake_frame(pr, sha, offset_s, failing)
    )
}

/// The slot-pause variant of `wake_text`: `note` is `ci_tier::slot_pause`'s
/// line, so the wake and `fno do pr wait` say the same thing.
pub(crate) fn slot_pause_wake_text(
    pr: u64,
    sha: &str,
    offset_s: i64,
    failing: &[&str],
    note: &str,
) -> String {
    format!("{} {note}", wake_frame(pr, sha, offset_s, failing))
}

pub(crate) fn millis_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub(crate) fn ts_ms(row: &Value) -> Option<i64> {
    row.get("ts")
        .and_then(Value::as_str)
        .and_then(|stamp| chrono::DateTime::parse_from_rfc3339(stamp).ok())
        .map(|stamp| stamp.timestamp_millis())
}

fn read_rows(path: &Path, now_ms: i64) -> Result<(Vec<Push>, Vec<Check>), String> {
    let query = crate::event_store::EventQuery {
        since_ms: Some(now_ms.saturating_sub(WINDOW_MS)),
        limit: Some(MAX_EVENTS),
        ..crate::event_store::EventQuery::of_types(&[PUSH_EVENT, CHECK_EVENT])
    };
    let text = crate::event_store::journal_text_checked(path, &query)?;
    let (mut pushes, mut checks) = (Vec::new(), Vec::new());
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let (Some(ts), Some(data)) = (ts_ms(&row), row.get("data")) else {
            continue;
        };
        let text = |key: &str| {
            data.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        match row.get("type").and_then(Value::as_str) {
            Some(PUSH_EVENT) if ts >= now_ms.saturating_sub(WINDOW_MS) => pushes.push(Push {
                ts_ms: ts,
                branch: text("branch"),
                sha: text("sha"),
                cwd: text("cwd"),
                session_id: Some(text("session_id")).filter(|s| !s.is_empty()),
            }),
            Some(CHECK_EVENT) => checks.push(Check {
                branch: text("branch"),
                sha: text("sha"),
                offset_s: data.get("offset_s").and_then(Value::as_i64).unwrap_or(0),
                outcome: text("outcome"),
            }),
            _ => {}
        }
    }
    pushes.retain(|p| !p.sha.is_empty() && !p.branch.is_empty() && !p.cwd.is_empty());
    Ok((pushes, checks))
}

/// Check names heal's flake ledger saw fail and then pass on a rerun, in the
/// repo at `cwd` only: a row with no repo, or another repo's, proves nothing.
pub(crate) fn flake_checks(path: &Path, cwd: &Path) -> HashSet<String> {
    let Some(repo) = crate::pr_status::cache::git_slug(cwd).map(|s| s.replace('/', "--")) else {
        return HashSet::new();
    };
    crate::event_store::journal_text(path, &["pr_heal_flake"])
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|row| row.pointer("/data/repo").and_then(Value::as_str) == Some(repo.as_str()))
        .filter(|row| {
            row.pointer("/data/failure_evidence")
                .and_then(Value::as_bool)
                == Some(true)
        })
        .filter_map(|row| {
            row.pointer("/data/check")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

/// The open PR whose head is `branch`; None when no open PR has it.
fn open_pr(cwd: &Path, slug: &str, branch: &str) -> Result<Option<u64>, String> {
    let owner = slug.split('/').next().unwrap_or(slug);
    let args = vec![
        "api".to_string(),
        format!(
            "repos/{slug}/pulls?state=open&head={owner}:{}&per_page=2",
            crate::claims::encode_key(branch)
        ),
    ];
    let (ok, stdout, _) = RealGhProbe.run_gh(cwd, &args)?;
    if !ok {
        return Err("pulls lookup failed".into());
    }
    let rows: Value =
        serde_json::from_str(&stdout).map_err(|e| format!("unparseable pulls list: {e}"))?;
    Ok(rows
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|pr| pr.pointer("/head/ref").and_then(Value::as_str) == Some(branch))
        })
        .and_then(|pr| pr.get("number"))
        .and_then(Value::as_u64))
}

/// The facts [`decide`] reads, from the PR's head read. A head that moved, or
/// a PR that is not open, ends the series and needs no CI read. None is a read
/// that failed, which says nothing about the PR.
fn facts(
    sha: &str,
    head: Option<Value>,
    ci: impl FnOnce(&Value) -> Option<Value>,
) -> Option<Value> {
    let head = head?;
    let word = |pointer: &str| head.pointer(pointer).and_then(Value::as_str).unwrap_or("");
    if word("/head_sha") == sha && word("/state") == "OPEN" {
        return ci(&head);
    }
    Some(json!({"head": word("/head_sha"), "pr_state": word("/state")}))
}

/// Read one push at one offset and act. Returns the outcome word and the
/// fields its journal row carries.
fn check_one(
    push: &Push,
    offset_s: i64,
    checks: &[Check],
    journal: &Path,
    runner: crate::burn_watch::Runner<'_>,
) -> (&'static str, Map<String, Value>) {
    let mut fields = Map::new();
    let cwd = Path::new(&push.cwd);
    if !cwd.is_dir() {
        fields.insert("reason".into(), json!("checkout gone"));
        return ("superseded", fields);
    }
    let Some(slug) = crate::pr_status::cache::git_slug(cwd) else {
        fields.insert("reason".into(), json!("no repo slug"));
        return ("unreadable", fields);
    };
    let pr = match open_pr(cwd, &slug, &push.branch) {
        Ok(Some(pr)) => pr,
        Ok(None) => {
            fields.insert("reason".into(), json!("no open PR"));
            return ("superseded", fields);
        }
        Err(e) => {
            fields.insert("reason".into(), json!(e));
            return ("unreadable", fields);
        }
    };
    fields.insert("pr".into(), json!(pr));
    // The session node's PR repo pins the reads, the same pin the wait
    // applies: the repo the node's rows record for this push row's pr, so a
    // cross-repo additional_prs row pins its own repo and a number no row
    // names keeps the ambient origin.
    let node_repo = crate::gate::loopcheck::pr_read::session_node_pr_repo(cwd, pr);
    let (head, _) = crate::pr_status::cache::head_read_in(cwd, pr, node_repo.as_deref());
    let payload = facts(&push.sha, head, |head| {
        // A watcher often holds a fresh row for this head. Without one, CI is
        // read alone: the full status read also builds the merge preview.
        let repo = node_repo.as_deref();
        if let Some((_, row, _, _)) =
            crate::pr_status::cache::fresh_tick(cwd, pr, Some(&push.sha), repo)
        {
            return Some(row);
        }
        let slug = repo.filter(|r| !r.is_empty()).unwrap_or(&slug);
        let ci = crate::pr_status::cache::ci_read(cwd, slug, pr, head.pointer("/pulls"))?;
        let green = ci.verdict == "green";
        Some(json!({"head": ci.head, "pr_state": "OPEN", "verdict": ci.verdict, "green": green}))
    });
    let Some(payload) = payload else {
        fields.insert("reason".into(), json!("GitHub did not answer"));
        return ("unreadable", fields);
    };
    let (mut failing, mut in_flight) = (Vec::new(), false);
    if payload.get("verdict").and_then(Value::as_str) == Some("red") {
        match crate::pr_push::read_checks_rows("gh", cwd, &push.sha) {
            Ok(rows) => {
                let latest = crate::check_supersession::latest_per_name(&Value::Array(rows));
                for row in latest.as_array().into_iter().flatten() {
                    let link = row.get("link").and_then(Value::as_str).unwrap_or("");
                    match row.get("bucket").and_then(Value::as_str).unwrap_or("") {
                        "fail" => failing.push((
                            row.get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            crate::pr_push::run_id(link),
                        )),
                        "pass" | "skipping" | "cancel" => {}
                        _ => in_flight = true,
                    }
                }
            }
            Err(e) => {
                fields.insert("reason".into(), json!(e));
                return ("unreadable", fields);
            }
        }
    }
    let rerun_before = checks
        .iter()
        .any(|c| c.sha == push.sha && c.branch == push.branch && c.outcome == "flake_rerun");
    let names: Vec<&str> = failing.iter().map(|(n, _)| n.as_str()).collect();
    // Only a red weighs the flake ledger, and the fold reads all of it.
    let mut flakes = HashSet::new();
    if !names.is_empty() {
        fields.insert("failing".into(), json!(names));
        flakes = flake_checks(journal, cwd);
    }
    match decide(
        &push.sha,
        &payload,
        &failing,
        in_flight,
        &flakes,
        rerun_before,
    ) {
        Verdict::Pending => ("pending", fields),
        Verdict::Green => ("green", fields),
        Verdict::Superseded => ("superseded", fields),
        Verdict::FlakeWait => ("flake_wait", fields),
        Verdict::OutsideHold => ("outside_hold", fields),
        Verdict::BodyHold => {
            // No cancel: the head's code runs are already testing the
            // code a body edit would merge. Wake the pusher with the
            // body remedy only.
            let Some(sid) = push.session_id.as_deref() else {
                return ("red_no_session", fields);
            };
            let text = body_hold_wake_text(pr, &push.sha, offset_s, &names);
            let (delivered, via) =
                crate::burn_watch::wake_with_text(sid, false, &text, "ci-cadence", runner);
            fields.insert("session_id".into(), json!(sid));
            fields.insert("delivered".into(), json!(delivered));
            fields.insert("via".into(), json!(via));
            if delivered || via == "durable" {
                ("woke", fields)
            } else {
                ("wake_failed", fields)
            }
        }
        Verdict::FlakeRerun(runs) => {
            fields.insert("runs".into(), json!(runs));
            for run in &runs {
                let id = run.to_string();
                // Only a rerun gh accepted spends the head's one rerun.
                match crate::pr_push::run_labeled(
                    "ci-cadence",
                    "gh",
                    &["run", "rerun", &id, "--failed"],
                    cwd,
                    RERUN_TIMEOUT,
                ) {
                    Ok((true, _, _)) => {}
                    Ok((false, _, err)) | Err(err) => {
                        fields.insert(
                            "reason".into(),
                            json!(format!("rerun {id}: {}", err.trim())),
                        );
                        return ("unreadable", fields);
                    }
                }
            }
            ("flake_rerun", fields)
        }
        Verdict::Real => {
            // Only the aggregate is red. When the tier paused the runs under
            // it, there is no failure to fix. The outcome is not final: a
            // later offset still reads the reruns.
            let aggregate_only = names.iter().all(|n| *n == crate::pr_status::AGGREGATE_JOB);
            let pause = aggregate_only
                .then(|| crate::ci_tier::slot_pause(cwd, pr, &push.sha))
                .flatten();
            if let Some(note) = pause {
                let told = checks.iter().any(|c| {
                    c.sha == push.sha && c.branch == push.branch && c.outcome == "slot_pause"
                });
                let Some(sid) = push.session_id.as_deref().filter(|_| !told) else {
                    return ("slot_pause", fields);
                };
                let text = slot_pause_wake_text(pr, &push.sha, offset_s, &names, &note);
                let (delivered, via) =
                    crate::burn_watch::wake_with_text(sid, false, &text, "ci-cadence", runner);
                fields.insert("session_id".into(), json!(sid));
                fields.insert("delivered".into(), json!(delivered));
                fields.insert("via".into(), json!(via));
                return if delivered || via == "durable" {
                    ("slot_pause", fields)
                } else {
                    ("wake_failed", fields)
                };
            }
            let Some(cancelled) = crate::pr_status::wait::cancel_in_flight(
                "gh",
                cwd,
                pr,
                &push.sha,
                node_repo.as_deref(),
            ) else {
                return ("stale_red", fields);
            };
            fields.insert("cancelled".into(), json!(cancelled));
            let Some(sid) = push.session_id.as_deref() else {
                return ("red_no_session", fields);
            };
            let cancel_enabled =
                crate::agents_config::config_lookup(cwd, &["pr", "cancel_red_run"])
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
            let text = if cancelled
                .iter()
                .any(|line| line.ends_with(crate::pr_status::wait::MAIN_CARRIED_NOTE))
            {
                main_carried_wake_text(pr, &push.sha, offset_s, &names)
            } else {
                wake_text(pr, &push.sha, offset_s, &names, cancel_enabled)
            };
            let (delivered, via) =
                crate::burn_watch::wake_with_text(sid, false, &text, "ci-cadence", runner);
            fields.insert("session_id".into(), json!(sid));
            fields.insert("delivered".into(), json!(delivered));
            fields.insert("via".into(), json!(via));
            if delivered || via == "durable" {
                ("woke", fields)
            } else {
                ("wake_failed", fields)
            }
        }
    }
}

pub(crate) fn run_pass(home: &AgentsHome) -> Result<(), String> {
    let now_ms = millis_now();
    let path = crate::daemon::global_events_path(home);
    let (pushes, checks) = read_rows(&path, now_ms)?;
    let due = due(&pushes, &checks, now_ms);
    if due.is_empty() {
        return Ok(());
    }
    let emitter = crate::events::EventEmitter::new(path.clone(), "daemon");
    let mut runner = crate::burn_watch::run_command;
    for (push, offset_s) in due {
        let (outcome, mut fields) = check_one(&push, offset_s, &checks, &path, &mut runner);
        fields.insert("branch".into(), json!(push.branch));
        fields.insert("sha".into(), json!(push.sha));
        fields.insert("offset_s".into(), json!(offset_s));
        fields.insert("outcome".into(), json!(outcome));
        emitter
            .emit_fields(CHECK_EVENT, fields)
            .map_err(|e| format!("ci_cadence_check row did not land: {e}"))?;
    }
    Ok(())
}

pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    {
        let mut last = arm
            .last_tick
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if last.is_some_and(|tick| tick.elapsed() < INTERVAL)
            || arm.in_flight.swap(true, Ordering::SeqCst)
        {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "ci_cadence", INTERVAL);
        if let Err(error) = run_pass(&home) {
            eprintln!("ci-cadence: {error}");
        }
    });
}

#[cfg(test)]
#[path = "ci_cadence_tests.rs"]
mod tests;
