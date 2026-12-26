//! The ci_tier arm: open PRs run CI in tiers of 6, opt-in per repo with
//! `ci_tier.enabled`. The rules and their reasons live in
//! docs/architecture/pr-heal.md, "The CI tier".

use crate::backlog::row_facts::RowFacts;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::paths::AgentsHome;

const INTERVAL: Duration = Duration::from_secs(180);
const SIZE: usize = 6;
const SPARE_PASS_SHARE: f64 = 0.8;
const HEARTBEAT_MS: i64 = 10 * 60_000;
/// How fresh a pass row must be to prove a keeper ran on this machine: the
/// hold/rerun remedy and `do ci tier`'s live flag read it.
pub(crate) const FRESH_MS: i64 = 20 * 60_000;
const DAY_MS: i64 = 24 * 3_600_000;
pub(crate) const PASS_EVENT: &str = "ci_tier_pass";
const HELD_EVENT: &str = "ci_tier_held";
const WAKE_EVENT: &str = "ci_tier_wake";

#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
}

/// Sorts a PR into line: main-repair, not draft, priority, then age.
pub(crate) type Rank = (bool, bool, u8, u64);

/// One head's runs, latest per workflow. `recancelled` names the cancelled
/// runs whose rerun was taken away again inside FRESH_MS: proof a keeper is
/// live somewhere in the fleet, readable from the runs list alone.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Head {
    pub in_flight: Vec<u64>,
    pub cancellable_in_flight: Vec<u64>,
    pub cancelled: Vec<u64>,
    pub recancelled: Vec<u64>,
    /// The ci-required run, when it finished red.
    pub aggregate_red: Option<u64>,
    pub failed: bool,
    pub passed: usize,
    pub total: usize,
}

impl Head {
    /// The red ci-required run, when every other latest run passed.
    fn stale_aggregate(&self) -> Option<u64> {
        self.aggregate_red.filter(|_| self.passed + 1 == self.total)
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Plan {
    pub active: Vec<u64>,
    pub cancel: Vec<(u64, Vec<u64>)>,
    pub rerun: Vec<(u64, Vec<u64>)>,
}

pub(crate) fn word<'a>(v: &'a Value, pointer: &str) -> &'a str {
    v.pointer(pointer).and_then(Value::as_str).unwrap_or("")
}

fn id(run: &Value) -> u64 {
    run.get("id").and_then(Value::as_u64).unwrap_or(0)
}

/// The gate's workflow file name (`merge_queue.gate_workflow`) names its
/// runs: GitHub derives the run name from the file stem, and the run path
/// ends with the file name.
fn is_gate(run: &Value, gate: &str) -> bool {
    let stem = gate.strip_suffix(".yml").unwrap_or(gate);
    word(run, "/name") == stem || word(run, "/path").ends_with(gate)
}

/// A run GitHub fired itself, on no workflow file: default-setup code
/// scanning names its path `dynamic/...` and its event `dynamic`. GitHub
/// refuses run and job retry for one, so a cancelled dynamic run comes back
/// only by a new push, which restarts every check on the head. The tier
/// never cancels what it cannot rerun, so a dynamic run is left out of the
/// fold: no cancel, no rerun, no slot.
fn is_dynamic(run: &Value) -> bool {
    word(run, "/event") == "dynamic"
}

/// Fold one head's `workflow_runs` to its latest run per workflow. A
/// merge-queue-gate run is left out: the tier never cancels or reruns one.
/// So is a dynamic run.
pub(crate) fn head_of(runs: &[Value], gate: &str) -> Head {
    let now_ms = crate::ci_cadence::millis_now();
    let mut latest: BTreeMap<&str, &Value> = BTreeMap::new();
    for run in runs.iter().filter(|r| !is_gate(r, gate) && !is_dynamic(r)) {
        let slot = latest.entry(word(run, "/name")).or_insert(run);
        if id(run) > id(slot) {
            *slot = run;
        }
    }
    let mut head = Head {
        total: latest.len(),
        ..Head::default()
    };
    for run in latest.into_values() {
        match (word(run, "/status"), word(run, "/conclusion")) {
            ("completed", "success" | "skipped" | "neutral") => head.passed += 1,
            ("completed", "cancelled") => {
                head.cancelled.push(id(run));
                if recancelled_after_rerun(run, now_ms) {
                    head.recancelled.push(id(run));
                }
            }
            // The ci-required aggregate's own red is a pr-hold label, the
            // aggregate's timeout or a job since rerun: a real failure also
            // fails the code run itself. Read as failed, a held head's
            // cancelled code runs would never rerun, and its code CI would
            // never finish.
            ("completed", _) if word(run, "/name") == crate::pr_status::AGGREGATE_JOB => {
                head.aggregate_red = Some(id(run));
            }
            ("completed", _) => head.failed = true,
            _ => {
                let run_id = id(run);
                head.in_flight.push(run_id);
                if word(run, "/name") != crate::pr_status::AGGREGATE_JOB {
                    head.cancellable_in_flight.push(run_id);
                }
            }
        }
    }
    head
}

/// A rerun taken away again inside FRESH_MS: `run_attempt` over one names a
/// rerun, a fresh `updated_at` names the re-cancel. The proof rides the
/// runs list, so it holds fleet-wide where the journal never does.
fn recancelled_after_rerun(run: &Value, now_ms: i64) -> bool {
    if run
        .pointer("/run_attempt")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        <= 1
    {
        return false;
    }
    word(run, "/updated_at")
        .parse::<chrono::DateTime<chrono::FixedOffset>>()
        .map(|ts| now_ms - ts.timestamp_millis() < FRESH_MS)
        .unwrap_or(false)
}

/// The tier for one pass over ranked PRs and their heads. `approved` names
/// the PRs whose visual approval is pinned to the head under test: their CI
/// cannot restart by a push, so the tier never cancels one and reruns its
/// cancelled runs at once, outside the slot count.
pub(crate) fn plan(
    ranked: &[(Rank, Head)],
    slots: usize,
    approved: &HashSet<u64>,
    holders: &HashSet<u64>,
) -> Plan {
    let mut plan = Plan::default();
    let mut ordered: Vec<_> = ranked.iter().collect();
    ordered.sort_by_key(|(rank, head)| {
        (
            rank.0,
            !(holders.contains(&rank.3) && !head.in_flight.is_empty()),
            *rank,
        )
    });
    for ((.., pr), head) in ordered {
        let idle = head.cancellable_in_flight.is_empty();
        let rerunnable =
            !head.failed && head.cancellable_in_flight.is_empty() && !head.cancelled.is_empty();
        if idle && (head.cancelled.is_empty() || head.failed) {
            continue;
        }
        if approved.contains(pr) {
            if rerunnable {
                plan.rerun.push((*pr, head.cancelled.clone()));
            }
            continue;
        }
        if plan.active.len() < slots {
            plan.active.push(*pr);
            if rerunnable {
                plan.rerun.push((*pr, head.cancelled.clone()));
            }
        } else if !idle
            && !head.cancellable_in_flight.is_empty()
            && (head.passed as f64) < SPARE_PASS_SHARE * head.total as f64
        {
            // A head at 80 percent passed finishes instead.
            plan.cancel.push((*pr, head.cancellable_in_flight.clone()));
        }
    }
    plan
}

fn pages(root: &Path, path: &str) -> Result<Vec<Value>, String> {
    crate::pr_push::gh_api_pages_conditional("gh", root, path)
}

pub(crate) fn runs_of(root: &Path, query: &str) -> Result<Vec<Value>, String> {
    let path = format!("repos/{{owner}}/{{repo}}/actions/runs?{query}&per_page=100");
    Ok(pages(root, &path)?
        .iter()
        .filter_map(|page| page.get("workflow_runs").and_then(Value::as_array))
        .flatten()
        .cloned()
        .collect())
}

/// The bound node's main-repair tag and priority; untagged p2 when none.
/// The binding keys matter: the daemon's own revert PR names its repair
/// node only by branch and `Fixes` trailer, never by `pr_number`.
fn node_rank(pull: &Value, entries: &[Value]) -> (bool, u8) {
    let number = pull.get("number").and_then(Value::as_i64).unwrap_or(0);
    let body = pull.get("body").and_then(Value::as_str);
    let url = pull.get("html_url").and_then(Value::as_str);
    let keys =
        crate::org_board::prs::pr_binding_keys(number, word(pull, "/head/ref"), url, body, entries);
    let mut ids = keys
        .branch
        .iter()
        .chain(&keys.backrefs)
        .chain(&keys.trailer);
    let bound = |nid: &String| {
        let id = Some(nid.as_str());
        entries.iter().find(|e| RowFacts::id_of(e) == id)
    };
    let Some(node) = ids.find_map(bound) else {
        return (false, 2);
    };
    let priority = word(node, "/priority").strip_prefix('p');
    let tag = crate::authorized_merge::MAIN_REPAIR_TAG;
    (
        crate::authorized_merge::node_carries_tag(node, tag),
        priority.and_then(|p| p.parse().ok()).unwrap_or(2),
    )
}

type Repo = (Vec<(Rank, Head)>, Vec<Value>, usize, Vec<(u64, String)>);

/// The open PRs, ranked, each with its head's runs; the same order as
/// `{pr, branch}` rows; and the gate runs in flight.
fn read_repo(root: &Path) -> Result<Repo, String> {
    let entries = crate::gc_sweep::graph_snapshot::advisory(|| {
        crate::gc_sweep::graph_snapshot::working_rows(&crate::org_board::scope::graph_json_path(
            root,
        ))
    })
    .map_err(|e| e.0)?;
    let mut prs = Vec::new();
    for page in pages(root, "repos/{owner}/{repo}/pulls?state=open&per_page=100")? {
        for pull in page.as_array().into_iter().flatten() {
            let number = pull.get("number").and_then(Value::as_u64).unwrap_or(0);
            let (repair, priority) = node_rank(pull, &entries);
            let draft = pull.get("draft").and_then(Value::as_bool) == Some(true);
            let sha = word(pull, "/head/sha").to_string();
            let branch = word(pull, "/head/ref").to_string();
            prs.push(((!repair, draft, priority, number), sha, branch));
        }
    }
    prs.sort();
    let gate = crate::merge_queue::gate_workflow(root);
    let (mut ranked, mut order, mut shas) = (Vec::new(), Vec::new(), Vec::new());
    for (pr, sha, branch) in prs {
        order.push(json!({"pr": pr.3, "branch": branch}));
        ranked.push((
            pr,
            head_of(&runs_of(root, &format!("head_sha={sha}"))?, &gate),
        ));
        shas.push((pr.3, sha));
    }
    let mut gates = HashSet::new();
    for status in ["queued", "in_progress"] {
        let runs = runs_of(root, &format!("status={status}"))?;
        gates.extend(runs.iter().filter(|r| is_gate(r, &gate)).map(id));
    }
    Ok((ranked, order, gates.len(), shas))
}

/// POST `action` on each run; the journal records what gh refused. A cancel
/// journals its caller first: `actor` names the arm.
pub(crate) fn act(root: &Path, list: &[(u64, Vec<u64>)], action: &str, actor: &str) -> Vec<Value> {
    let post = |run: &u64| {
        let sent = if action == "cancel" {
            crate::pr_push::cancel_run("gh", root, *run, actor)
        } else {
            let path = format!("repos/{{owner}}/{{repo}}/actions/runs/{run}/{action}");
            crate::pr_push::gh_api("gh", root, &path, &["-X", "POST"]).map(|_| ())
        };
        match sent {
            Ok(_) => json!({"run": run, "ok": true}),
            Err(e) => json!({"run": run, "ok": false, "error": e}),
        }
    };
    list.iter()
        .map(|(pr, runs)| json!({"pr": pr, "runs": runs.iter().map(post).collect::<Vec<_>>()}))
        .collect()
}

/// Stamp who cancelled each rerun the pass row carries. GitHub's runs API
/// names no cancel actor, so the ledger attributes what its rows can prove:
/// `tier` is this journal's own cancel, `unattributed` is a keeper on
/// another machine or a hand cancel.
fn attribute_reruns(posts: Vec<Value>, ours: &HashSet<u64>) -> Vec<Value> {
    posts
        .into_iter()
        .map(|mut post| {
            if let Some(runs) = post.pointer_mut("/runs").and_then(Value::as_array_mut) {
                for run in runs {
                    let id = run.pointer("/run").and_then(Value::as_u64).unwrap_or(0);
                    let by = if ours.contains(&id) {
                        "tier"
                    } else {
                        "unattributed"
                    };
                    run["cancelled_by"] = json!(by);
                }
            }
            post
        })
        .collect()
}

/// This repo's rows of one kind since `since_ms`, oldest first.
fn rows_of(path: &Path, kind: &str, slug: &str, since_ms: i64) -> Result<Vec<Value>, String> {
    let query = crate::event_store::EventQuery {
        since_ms: Some(since_ms),
        ..crate::event_store::EventQuery::of_types(&[kind])
    };
    let text = crate::event_store::journal_text_checked(path, &query)?;
    let rows = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok());
    Ok(rows
        .filter(|r| r.pointer("/data/slug").and_then(Value::as_str) == Some(slug))
        .collect())
}

fn session_waits_for_wake(
    holds: &[Value],
    wakes: &[Value],
    session: &str,
    pr: u64,
    head: &str,
) -> bool {
    holds.iter().any(|held| {
        if word(held, "/data/session_id") != session
            || held.pointer("/data/pr").and_then(Value::as_u64) != Some(pr)
            || head.is_empty()
            || word(held, "/data/head") != head
        {
            return false;
        }
        let Some(held_ms) = crate::ci_cadence::ts_ms(held) else {
            return false;
        };
        let branch = word(held, "/data/branch");
        !branch.is_empty()
            && !wakes.iter().any(|wake| {
                word(wake, "/data/branch") == branch
                    && wake
                        .pointer("/data/held_ms")
                        .and_then(Value::as_i64)
                        .is_some_and(|ms| ms >= held_ms)
            })
    })
}

pub(crate) fn session_push_wait(
    path: &Path,
    root: &Path,
    slug: &str,
    session: &str,
    pr: u64,
    head: &str,
    now: i64,
) -> bool {
    if session.is_empty() || session == "unknown" || !tier_on(root) {
        return false;
    }
    if newest_pass_row(path, slug, FRESH_MS)
        .ok()
        .flatten()
        .is_none()
    {
        return false;
    }
    let since = now - 7 * DAY_MS;
    match (
        rows_of(path, HELD_EVENT, slug, since),
        rows_of(path, WAKE_EVENT, slug, since),
    ) {
        (Ok(holds), Ok(wakes)) => session_waits_for_wake(&holds, &wakes, session, pr, head),
        _ => false,
    }
}

/// The runs GitHub accepted an act on, from one list of this tier's own pass
/// rows. `/data/cancelled` is no longer the rerun gate: it attributes each
/// rerun the pass row carries.
fn landed(passes: &[Value], list: &str) -> HashSet<u64> {
    let acts = passes.iter().flat_map(|r| r.pointer(list));
    let runs = acts.flat_map(|c| c.as_array().cloned().unwrap_or_default());
    let posts = runs.flat_map(|pr| pr["runs"].as_array().cloned().unwrap_or_default());
    let landed = posts.filter(|p| p["ok"] == json!(true));
    landed.filter_map(|p| p["run"].as_u64()).collect()
}

/// The runs another row names as cancelled at this slug: the first set
/// folds `look_hold_cancel` and `ci_wait_cancel` rows, the second names
/// only the `ci_wait_cancel` rows. A look hold owns its rerun, and a wait
/// cancel answered a red the head already carries. The rerun ledger reads
/// the sets beside the journal's own cancels: a run a wait row AND the
/// journal's own cancel both name stays on the ledger, because the tier
/// only cancels live runs, so where both name one run the wait's claim is
/// the later, no-op claim on a run already going down. A run a look row
/// names keeps the look's ownership either way.
pub(crate) fn named_cancels(
    path: &Path,
    slug: &str,
    since_ms: i64,
) -> Result<(HashSet<u64>, HashSet<u64>), String> {
    let mut named = HashSet::new();
    let mut wait_named = HashSet::new();
    for kind in ["look_hold_cancel", "ci_wait_cancel"] {
        for row in rows_of(path, kind, slug, since_ms)? {
            for post in row
                .pointer("/data/runs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                if post.get("ok").and_then(Value::as_bool) == Some(true) {
                    if let Some(run) = post.get("run").and_then(Value::as_u64) {
                        named.insert(run);
                        if kind == "ci_wait_cancel" {
                            wait_named.insert(run);
                        }
                    }
                }
            }
        }
    }
    Ok((named, wait_named))
}

/// Whether a cancelled run stays on the rerun ledger: any run no hold row
/// names, wherever the cancel was made. The runs API names no cancel actor,
/// so a cancel outside this journal's own rows is a keeper on another
/// machine or a hand cancel, and it reruns at the head's tier turn. A wait
/// cancel answered a red the head already carries, so a rerun would burn a
/// slot on a known red - except a run this journal's own cancel took away
/// (the wait-named slice of `named_cancels`). A look hold reruns its own
/// when the look clears.
fn rerunnable(run: u64, named: &HashSet<u64>) -> bool {
    !named.contains(&run)
}

/// The rerun-ledger gate. A run the journal's own cancel took away stays
/// on the ledger when the wait row also names it; a run only a foreign row
/// names stays off it.
fn stays_on_ledger(
    run: u64,
    named: &HashSet<u64>,
    wait_named: &HashSet<u64>,
    ours: &HashSet<u64>,
) -> bool {
    rerunnable(run, named) || (wait_named.contains(&run) && ours.contains(&run))
}

fn wait_cause_is_clear(cause: &[String], checks: &[Value]) -> bool {
    let causes: Vec<_> = cause
        .iter()
        .filter(|name| name.as_str() != crate::pr_status::AGGREGATE_JOB)
        .collect();
    !causes.is_empty()
        && causes.iter().all(|name| {
            checks.iter().any(|row| {
                word(row, "/name") == name.as_str()
                    && matches!(word(row, "/bucket"), "pass" | "skipping")
            })
        })
}

/// The checks the ci-required log names as its failure, from the block
/// `scripts/ci/ci-required.sh` prints. Empty when a line names no failed
/// check: a rerun of a job clears neither a pr-hold label nor a refused read.
fn aggregate_causes(log: &str) -> Vec<String> {
    let Some((_, block)) = log.rsplit_once("ci-required: FAILED at ") else {
        return Vec::new();
    };
    block
        .lines()
        .skip(1)
        // The runner stamps each line with its time and one space.
        .filter_map(|line| line.split_once(' '))
        .map_while(|(_, text)| text.strip_prefix("  "))
        .map(|row| {
            let (name, conclusion) = row.rsplit_once(": ")?;
            matches!(
                conclusion,
                "failure" | "timed_out" | "action_required" | "startup_failure"
            )
            .then(|| name.to_string())
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// The causes in `log`, when the aggregate is the only check at the head
/// that is not green and each cause now passes. A failed check turns green
/// only through a rerun, so that pass is the proof of one.
fn cleared_causes(log: &str, checks: &[Value]) -> Option<Vec<String>> {
    let causes = aggregate_causes(log);
    (only_aggregate_red(checks) && wait_cause_is_clear(&causes, checks)).then_some(causes)
}

fn only_aggregate_red(checks: &[Value]) -> bool {
    checks
        .iter()
        .filter(|row| word(row, "/name") != crate::pr_status::AGGREGATE_JOB)
        .all(|row| matches!(word(row, "/bucket"), "pass" | "skipping"))
}

/// The live read behind `cleared_causes`. The log is read last: only a head
/// that is green beside its aggregate pays for it, and `job_log` caches it.
fn aggregate_cleared(root: &Path, slug: &str, sha: &str) -> Option<Vec<String>> {
    let read = |e: String| eprintln!("ci-tier: {slug}: ci-required at {sha} unread: {e}");
    let runs = runs_of(root, &format!("head_sha={sha}"))
        .map_err(read)
        .ok()?;
    let rows = crate::pr_push::read_checks_rows("gh", root, sha)
        .map_err(read)
        .ok()?;
    let latest = crate::check_supersession::latest_per_name(&Value::Array(
        crate::pr_status::generic_ci_rollup(&rows),
    ));
    let mut checks = latest.as_array().cloned().unwrap_or_default();
    if !only_aggregate_red(&checks) {
        return None;
    }
    let link = checks
        .iter()
        .find(|row| word(row, "/name") == crate::pr_status::AGGREGATE_JOB)
        .map(|row| word(row, "/link").to_string())?;
    let job = crate::pr_push::job_id(&link)?;
    let (owner, repo) = slug.split_once('/')?;
    let probe = crate::pr_status_facts::RealGhProbe;
    let key = slug.replace('/', "--");
    let log = crate::pr_status::job_log(&probe, root, &key, owner, repo, &job)
        .map_err(read)
        .ok()?;
    // The aggregate names a failed run by its workflow name, beside its jobs.
    checks.extend(
        runs.iter()
            .filter(|run| word(run, "/conclusion") == "success")
            .map(|run| json!({"name": word(run, "/name"), "bucket": "pass"})),
    );
    cleared_causes(&log, &checks)
}

/// Rerun each ci-required run a cleared flake left red. The pass rows are
/// the once-guard: a run with an accepted rerun on record never gets a
/// second one, and GitHub refuses any rerun past their 30-day window.
fn rerun_stale_aggregates(
    root: &Path,
    slug: &str,
    path: &Path,
    stale: Vec<(u64, u64, &str)>,
    now: i64,
) -> Vec<Value> {
    let mut posts = Vec::new();
    for (pr, run, sha) in stale {
        let Some(causes) = aggregate_cleared(root, slug, sha) else {
            continue;
        };
        // An unreadable journal cannot prove this is the first rerun.
        let since = now - crate::look_hold::WINDOW_MS;
        let first = rows_of(path, PASS_EVENT, slug, since)
            .is_ok_and(|rows| !landed(&rows, "/data/aggregate").contains(&run));
        if !first {
            continue;
        }
        let mut acts = act(root, &[(pr, vec![run])], "rerun", "ci_tier");
        for post in acts.iter_mut().filter_map(Value::as_object_mut) {
            post.insert("cause".into(), json!(causes));
        }
        posts.append(&mut acts);
    }
    posts
}

/// The PR a push of `branch` must wait for, and the refusal sentence. A
/// push waits only when the pass row is under 20 minutes old, its tier is
/// full, and the branch's PR ranks below every PR in the tier.
pub(crate) fn hold_reason(pass_row: &Value, branch: &str, now_ms: i64) -> Option<(u64, String)> {
    let ts = crate::ci_cadence::ts_ms(pass_row)?;
    if now_ms - ts >= FRESH_MS {
        return None;
    }
    let data = pass_row.get("data")?;
    let slots = data.get("slots").and_then(Value::as_u64)? as usize;
    let active: Vec<u64> = data["active"]
        .as_array()?
        .iter()
        .filter_map(Value::as_u64)
        .collect();
    let ranked: Vec<(u64, &str)> = data["ranked"]
        .as_array()?
        .iter()
        .map(|r| (r["pr"].as_u64().unwrap_or(0), word(r, "/branch")))
        .collect();
    let at = ranked.iter().position(|(_, b)| *b == branch)?;
    let pr = ranked[at].0;
    let last_member = ranked.iter().rposition(|(n, _)| active.contains(n));
    if active.len() < slots || active.contains(&pr) || last_member.is_some_and(|m| at < m) {
        return None;
    }
    let tier: Vec<String> = active.iter().map(|n| format!("#{n}")).collect();
    Some((
        pr,
        format!(
            "refusing: the CI tier is full ({}) and PR #{pr} ranks below every PR in it. \
             Nothing pushed. The daemon wakes this session when a slot frees; then run \
             fno do pr push again. To move PR #{pr} up the rank now, run \
             fno do ci tier promote {pr}.",
            tier.join(", ")
        ),
    ))
}

pub(crate) fn tier_on(root: &Path) -> bool {
    crate::agents_config::config_value_deep(root, &["ci_tier", "enabled"]).and_then(|v| v.as_bool())
        == Some(true)
}

/// The newest `ci_tier_pass` row of `slug` under `window_ms`, oldest pass
/// first, so `None` means the keeper has not passed here in the window.
pub(crate) fn newest_pass_row(
    path: &Path,
    slug: &str,
    window_ms: i64,
) -> Result<Option<Value>, String> {
    let now = crate::ci_cadence::millis_now();
    let mut rows = rows_of(path, PASS_EVENT, slug, now - window_ms)?;
    Ok(rows.pop())
}

/// The refusal for a push of `branch` from `cwd`, or None to push. A tier
/// that is off never holds. A held push writes one `ci_tier_held` row,
/// which the arm wakes from.
pub(crate) fn push_hold(cwd: &Path, branch: &str, git: &str) -> Option<String> {
    if !tier_on(cwd) {
        return None;
    }
    let home = AgentsHome::from_env_opt()?;
    let slug = crate::pr_status::cache::git_slug(cwd)?;
    let path = crate::daemon::global_events_path(&home);
    let now = crate::ci_cadence::millis_now();
    let passes = rows_of(&path, PASS_EVENT, &slug, now - FRESH_MS).ok()?;
    let (pr, sentence) = hold_reason(passes.last()?, branch, now)?;
    let head = crate::pr_push::run_labeled(
        "pr-push",
        git,
        &["rev-parse", "HEAD"],
        cwd,
        crate::pr_push::READ_TIMEOUT,
    )
    .ok()
    .filter(|(ok, _, _)| *ok)
    .map(|(_, out, _)| out.trim().to_string())
    .unwrap_or_default();
    if head.is_empty() {
        eprintln!("pr-push: could not read HEAD; this hold cannot park the session");
    }
    let (session_id, _) = crate::claims::resolve_identity();
    let row = json!({"slug": slug, "branch": branch, "pr": pr,
        "cwd": cwd.to_string_lossy(), "session_id": session_id, "head": head});
    let emitter = crate::events::EventEmitter::new(path, "rust");
    if let Err(e) = emitter.emit(HELD_EVENT, &row) {
        eprintln!("pr-push: the {HELD_EVENT} row did not land ({e}); no wake for this hold");
    }
    Some(sentence)
}

/// The status payload's tier fact for a cancelled-only head. `fresh` is a
/// `ci_tier_pass` row of this slug under FRESH_MS old: the row is the only
/// machine-local proof a keeper ran here recently, and a keeper on another
/// machine never writes this journal. `recancelled` is the fleet-visible
/// proof: runs whose rerun was taken away again inside FRESH_MS prove a
/// keeper live somewhere in the fleet. A live keeper reruns the cancelled
/// runs when the PR's tier slot frees, so the remedy is hold. Without
/// either proof, the orphaned runs would sit red forever, so the remedy is
/// the rerun itself; runs a look hold cancelled are not orphaned, because
/// the look arm reruns its own once the look clears.
pub(crate) fn stranded_fact_pure(
    enabled: bool,
    fresh: bool,
    cancelled: &[u64],
    look_named: &[u64],
    recancelled: &[u64],
) -> Value {
    let owned: HashSet<u64> = look_named.iter().copied().collect();
    let orphaned: Vec<u64> = cancelled
        .iter()
        .copied()
        .filter(|run| !owned.contains(run))
        .collect();
    let runs = json!(orphaned);
    if fresh {
        return json!({
            "live": true,
            "remedy": "hold",
            "enabled": enabled,
            "cancelled_runs": runs,
            "note": "the CI-tier keeper ran on this machine in the last 20 minutes; it reruns the cancelled runs when the PR's tier slot frees",
        });
    }
    if orphaned.is_empty() && !owned.is_empty() {
        return json!({
            "live": false,
            "remedy": "hold",
            "enabled": enabled,
            "cancelled_runs": json!([]),
            "note": "a look hold cancelled the runs at this head, and the look arm reruns its own once the look clears; hold for the look",
        });
    }
    // The re-cancel proof only counts on an orphaned run: a look-named
    // recancel is the look arm's own economy, not a keeper's.
    if recancelled.iter().any(|run| orphaned.contains(run)) {
        return json!({
            "live": true,
            "remedy": "hold",
            "enabled": enabled,
            "cancelled_runs": runs,
            "note": "the cancelled runs at this head were rerun and cancelled again in the last 20 minutes, so a keeper elsewhere in the fleet is live and re-cancels reruns. Hold: it reruns them when the PR's tier slot frees",
        });
    }
    let why = if enabled {
        "ci_tier.enabled is true but no ci_tier_pass row landed in the last 20 minutes"
    } else {
        "ci_tier.enabled is false and no ci_tier_pass row landed in the last 20 minutes"
    };
    json!({
        "live": false,
        "remedy": "rerun",
        "enabled": enabled,
        "cancelled_runs": runs,
        "note": format!("no CI-tier keeper ran on this machine in the last 20 minutes ({why}), so a tier hold never resolves here. Rerun each cancelled run: gh run rerun <run-id>. A rerun cancelled again within 20 minutes proves a keeper elsewhere is live: hold"),
    })
}

/// The line that names a slot pause at `sha`: runs this tier cancelled to
/// free slots, which a live keeper reruns at the PR's turn. None without a
/// fresh pass row, and none on a failed head, because neither one reruns.
pub(crate) fn pause_note(
    pr: u64,
    sha: &str,
    head: &Head,
    passes: &[Value],
    now_ms: i64,
) -> Option<String> {
    let last = passes.last().and_then(crate::ci_cadence::ts_ms)?;
    let ours = landed(passes, "/data/cancelled");
    let paused = head.cancelled.iter().filter(|r| ours.contains(*r)).count();
    if now_ms - last >= FRESH_MS || head.failed || paused == 0 {
        return None;
    }
    let short: String = sha.chars().take(8).collect();
    let plural = if paused == 1 { "" } else { "s" };
    Some(format!(
        "Slot pause: the CI tier cancelled {paused} CI run{plural} at {short} to free runner \
         slots. A cancelled run is not a failure. The tier reruns what it cancelled at the next \
         free slot for PR {pr}. Do not rerun it by hand. To move the PR up, run \
         `fno do ci tier promote {pr}`."
    ))
}

/// `pause_note` over the head's `runs` and this machine's journal. An
/// unreadable journal proves no pause, so the caller's red stands.
pub(crate) fn slot_pause_in(root: &Path, pr: u64, sha: &str, runs: &[Value]) -> Option<String> {
    if !tier_on(root) {
        return None;
    }
    let slug = crate::pr_status::cache::git_slug(root)?;
    let path = crate::daemon::global_events_path(&AgentsHome::from_env_opt()?);
    let now = crate::ci_cadence::millis_now();
    let passes = rows_of(&path, PASS_EVENT, &slug, now - DAY_MS).ok()?;
    let head = head_of(runs, &crate::merge_queue::gate_workflow(root));
    pause_note(pr, sha, &head, &passes, now)
}

/// `slot_pause_in` with its own read of the head's runs.
pub(crate) fn slot_pause(root: &Path, pr: u64, sha: &str) -> Option<String> {
    if sha.is_empty() || !tier_on(root) {
        return None;
    }
    let runs = runs_of(root, &format!("head_sha={sha}")).ok()?;
    slot_pause_in(root, pr, sha, &runs)
}

/// The run ids a look-hold cancel row names at this slug and sha, inside the
/// 30-day window the look arm reruns within. A wait cancel cannot appear
/// here: it answers a red the head carries, and a red head never reaches the
/// cancelled-only caller.
fn look_named_cancels(
    path: &Path,
    slug: &str,
    sha: &str,
    since_ms: i64,
) -> Result<HashSet<u64>, String> {
    let mut named = HashSet::new();
    for row in rows_of(path, crate::look_hold::CANCEL_EVENT, slug, since_ms)? {
        if word(&row, "/data/sha") != sha {
            continue;
        }
        for post in row
            .pointer("/data/runs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            if post.get("ok").and_then(Value::as_bool) == Some(true) {
                if let Some(run) = post.get("run").and_then(Value::as_u64) {
                    named.insert(run);
                }
            }
        }
    }
    Ok(named)
}

/// The live read behind `stranded_fact_pure`: the repo's config, this
/// machine's journal, and the head's cancelled runs. Every read fails open
/// to what it can prove; the caller gates on the cancelled-only shape.
pub(crate) fn stranded_fact(root: &Path, slug: &str, sha: &str) -> Value {
    let enabled = crate::agents_config::config_value_deep(root, &["ci_tier", "enabled"])
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let now = crate::ci_cadence::millis_now();
    let journal = AgentsHome::from_env_opt().map(|home| crate::daemon::global_events_path(&home));
    let fresh = journal
        .as_ref()
        .map(|path| {
            rows_of(path, PASS_EVENT, slug, now - FRESH_MS)
                .map(|rows| !rows.is_empty())
                .unwrap_or(false)
        })
        .unwrap_or(false);
    let look_named = journal
        .as_ref()
        .and_then(|path| {
            look_named_cancels(path, slug, sha, now - crate::look_hold::WINDOW_MS).ok()
        })
        .unwrap_or_default();
    let (cancelled, recancelled) = runs_of(root, &format!("head_sha={sha}"))
        .map(|runs| {
            let gate = crate::merge_queue::gate_workflow(root);
            let head = head_of(&runs, &gate);
            (head.cancelled, head.recancelled)
        })
        .unwrap_or_default();
    // Journal sets iterate in hash order; the fact's id arrays must not flap
    // between reads.
    let mut look_named: Vec<u64> = look_named.into_iter().collect();
    look_named.sort_unstable();
    stranded_fact_pure(enabled, fresh, &cancelled, &look_named, &recancelled)
}

/// Wake each held push once, when its hold clears against `pass_row`. A
/// wake covers every older hold of the same branch. With `off` set the tier
/// is switched off: every hold clears and no pass row is read.
fn wake_held(
    path: &Path,
    slug: &str,
    pass_row: &Value,
    now_ms: i64,
    off: bool,
) -> Result<(), String> {
    // A hold can outlast a day below a full tier.
    let since = now_ms - 7 * DAY_MS;
    let key = |r: &Value| {
        (
            word(r, "/data/branch").to_string(),
            crate::ci_cadence::ts_ms(r),
        )
    };
    let mut woken: BTreeMap<String, i64> = BTreeMap::new();
    for row in rows_of(path, WAKE_EVENT, slug, since)? {
        let held_at = row
            .pointer("/data/held_ms")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let slot = woken
            .entry(word(&row, "/data/branch").to_string())
            .or_default();
        *slot = (*slot).max(held_at);
    }
    let mut due: BTreeMap<String, (i64, Value)> = BTreeMap::new();
    for row in rows_of(path, HELD_EVENT, slug, since)? {
        let (branch, Some(ts)) = key(&row) else {
            continue;
        };
        if woken.get(&branch).is_some_and(|w| *w >= ts) {
            continue;
        }
        due.insert(branch, (ts, row));
    }
    let data = &pass_row["data"];
    let ranked: Vec<&str> = data["ranked"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| word(p, "/branch"))
        .collect();
    let active = data["active"].as_array().map_or(0, Vec::len);
    let slots = data["slots"].as_u64().unwrap_or(0) as usize;
    // Every woken session pushes before the next pass, so wake in rank
    // order and only as many as the free slots, at least one.
    let mut budget = if off {
        usize::MAX
    } else {
        slots.saturating_sub(active).max(1)
    };
    let mut order: Vec<_> = due.into_iter().collect();
    order.sort_by_key(|(b, _)| ranked.iter().position(|r| r == b));
    let emitter = crate::events::EventEmitter::new(path.to_path_buf(), "daemon");
    for (branch, (held_ms, held)) in order {
        if !off && hold_reason(pass_row, &branch, now_ms).is_some() {
            continue;
        }
        let open = off || ranked.contains(&branch.as_str());
        if open && budget == 0 {
            continue;
        }
        let pr = held.pointer("/data/pr").cloned().unwrap_or(Value::Null);
        // A closed PR clears its hold too; its session has nothing to push.
        let mut row = json!({"slug": slug, "branch": branch, "pr": pr, "held_ms": held_ms,
            "closed": !open});
        let sid = held.pointer("/data/session_id").and_then(Value::as_str);
        if let Some(sid) = sid.filter(|_| open) {
            budget -= 1;
            let text = if off {
                format!(
                    "The CI tier is off, so PR #{pr} ({branch}) no longer waits. Run fno do pr \
                     push again to push the commits it held."
                )
            } else {
                format!(
                    "The CI tier has a free slot for PR #{pr} ({branch}). Run fno do pr push \
                     again to push the commits it held."
                )
            };
            let mut runner = crate::burn_watch::run_command;
            let (delivered, via) =
                crate::burn_watch::wake_with_text(sid, false, &text, "ci-tier", &mut runner);
            if !crate::burn_watch::wake_reached(delivered, via) {
                // No wake row, so the next pass retries this hold.
                eprintln!("ci-tier: {slug}: wake for {branch} failed via {via}");
                continue;
            }
            row["session_id"] = json!(sid);
            row["via"] = json!(via);
        }
        emitter
            .emit(WAKE_EVENT, &row)
            .map_err(|e| format!("{WAKE_EVENT} row did not land: {e}"))?;
    }
    Ok(())
}

/// The PRs whose head carries a pinned visual approval. Only a head with
/// runs to act on reads the gate, and a head with no paint path costs one
/// cached files read.
fn approved_heads(
    root: &Path,
    slug: &str,
    ranked: &[(Rank, Head)],
    shas: &[(u64, String)],
) -> HashSet<u64> {
    static PAINT: std::sync::OnceLock<crate::look_hold::PaintCache> = std::sync::OnceLock::new();
    let paint = PAINT.get_or_init(Default::default);
    let open = |head: &Head| !head.in_flight.is_empty() || !head.cancelled.is_empty();
    ranked
        .iter()
        .zip(shas)
        .filter(|((_, head), _)| open(head))
        .filter(|(_, (pr, sha))| crate::look_hold::approved_at_head(paint, root, slug, *pr, sha))
        .map(|(_, (pr, _))| *pr)
        .collect()
}

fn pass_repo(root: &Path, slug: &str, path: &Path) -> Result<(), String> {
    let (mut ranked, order, gates, shas) = read_repo(root)?;
    let now = crate::ci_cadence::millis_now();
    let passes = rows_of(path, PASS_EVENT, slug, now - DAY_MS)?;
    let ours = landed(&passes, "/data/cancelled");
    let (named, wait_named) = named_cancels(path, slug, now - DAY_MS)?;
    let wait_rows = rows_of(path, "ci_wait_cancel", slug, now - DAY_MS)?;
    let stale = ranked
        .iter()
        .zip(&shas)
        .filter_map(|((_, head), (pr, sha))| Some((*pr, head.stale_aggregate()?, sha.as_str())))
        .collect();
    let aggregate = rerun_stale_aggregates(root, slug, path, stale, now);
    for ((_, head), (pr, sha)) in ranked.iter_mut().zip(&shas) {
        let has_wait_run = head.cancelled.iter().any(|run| wait_named.contains(run));
        if !head.failed && has_wait_run {
            if let Ok(rows) = crate::pr_push::read_checks_rows("gh", root, sha) {
                let latest = crate::check_supersession::latest_per_name(&Value::Array(rows));
                let checks = latest.as_array().cloned().unwrap_or_default();
                let causes: std::collections::HashMap<u64, Vec<String>> = wait_rows
                    .iter()
                    .filter(|row| {
                        row.pointer("/data/pr").and_then(Value::as_u64) == Some(*pr)
                            && word(row, "/data/head") == sha
                    })
                    .flat_map(|row| {
                        let cause = row
                            .pointer("/data/cause")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect::<Vec<_>>();
                        row.pointer("/data/runs")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter(|post| post["ok"] == json!(true))
                            .filter_map(|post| post["run"].as_u64())
                            .map(move |run| (run, cause.clone()))
                    })
                    .collect();
                head.cancelled.retain(|run| {
                    stays_on_ledger(*run, &named, &wait_named, &ours)
                        || causes
                            .get(run)
                            .is_some_and(|cause| wait_cause_is_clear(cause, &checks))
                });
                continue;
            }
        }
        head.cancelled
            .retain(|run| stays_on_ledger(*run, &named, &wait_named, &ours));
    }
    // Each merge-queue-gate run in flight holds one slot.
    let slots = SIZE.saturating_sub(gates);
    let approved = approved_heads(root, slug, &ranked, &shas);
    let holders: HashSet<u64> = passes
        .last()
        .filter(|row| crate::ci_cadence::ts_ms(row).is_some_and(|ts| now - ts < FRESH_MS))
        .and_then(|row| row.pointer("/data/active"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .collect();
    let plan = plan(&ranked, slots, &approved, &holders);
    let cancelled = act(root, &plan.cancel, "cancel", "ci_tier");
    // A full rerun: a cancelled run has no failed job for rerun-failed-jobs.
    let rerun = attribute_reruns(act(root, &plan.rerun, "rerun", "ci_tier"), &ours);
    let data = json!({"slug": slug, "slots": slots, "gates": gates, "active": plan.active,
        "ranked": order, "cancelled": cancelled, "rerun": rerun, "aggregate": aggregate});
    let pass_row = json!({"ts": chrono::Utc::now().to_rfc3339(), "data": data});
    // pr push reads the newest row, so a changed tier and a 10-minute
    // heartbeat both write one.
    let last = passes.last();
    let changed = last.is_none_or(|r| {
        r.pointer("/data/active") != Some(&data["active"])
            || r.pointer("/data/ranked") != Some(&data["ranked"])
            || r.pointer("/data/slots") != Some(&data["slots"])
    });
    let stale = last
        .and_then(crate::ci_cadence::ts_ms)
        .is_none_or(|ts| now - ts >= HEARTBEAT_MS);
    let acted = [&cancelled, &rerun, &aggregate]
        .iter()
        .any(|posts| !posts.is_empty());
    if changed || stale || acted {
        crate::events::EventEmitter::new(path.to_path_buf(), "daemon")
            .emit(PASS_EVENT, &data)
            .map_err(|e| format!("{PASS_EVENT} row did not land: {e}"))?;
    }
    wake_held(path, slug, &pass_row, now, false)
}

pub(crate) fn run_pass(home: &AgentsHome) -> Result<(), String> {
    let path = crate::daemon::global_events_path(home);
    let mut slugs = HashSet::new();
    let mut off: Vec<String> = Vec::new();
    for root in crate::daemon::worktree_sweep::registry_repo_roots(home) {
        let root = Path::new(&root);
        let Some(slug) = crate::pr_status::cache::git_slug(root) else {
            continue;
        };
        if !tier_on(root) {
            off.push(slug);
            continue;
        }
        // Two clones of one repo are one tier.
        if !slugs.insert(slug.clone()) {
            continue;
        }
        if let Err(e) = pass_repo(root, &slug, &path) {
            eprintln!("ci-tier: {slug}: {e}");
        }
    }
    // A push held before the switch went off must not wait on a pass that
    // will never come. A repo with any clone still on keeps its tier.
    let now = crate::ci_cadence::millis_now();
    let mut done = HashSet::new();
    for slug in off.into_iter().filter(|s| !slugs.contains(s)) {
        if done.insert(slug.clone()) {
            if let Err(e) = wake_held(&path, &slug, &Value::Null, now, true) {
                eprintln!("ci-tier: {slug}: {e}");
            }
        }
    }
    Ok(())
}

pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    {
        let mut last = arm.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        let busy = last.is_some_and(|t| t.elapsed() < INTERVAL);
        if busy || arm.in_flight.swap(true, Ordering::SeqCst) {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "ci_tier", INTERVAL);
        if let Err(error) = run_pass(&home) {
            eprintln!("ci-tier: {error}");
        }
    });
}

#[cfg(test)]
#[path = "ci_tier_tests.rs"]
mod tests;
