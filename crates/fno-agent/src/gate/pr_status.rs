//! One PR-status owner: the REST reader, the verdict, the failure detail,
//! and the job-log cache that heal and the status command share.
//!
//! Ported from the Python legs this module retires (`fno.pr._rest`
//! `fetch_pr_rest`, `fno.pr._status` `verdict_for`, `fno.pr._failures`
//! `collect_failures`); the port protocol and the golden fixtures it must
//! replay live in docs/architecture/dual-implementation-inventory.md and
//! crates/fno-agent/tests/fixtures/pr_status/. Every gh read rides the
//! `GhProbe` seam so tests run offline.

use crate::org_board::prs::{classify_check, terminal_facts_landed};
use crate::pr_status_facts::{failure_cause, runs_listing_args, zero_job_scan, GhProbe, GhReply};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[path = "pr_status_de.rs"]
pub(crate) mod de;

use crate::lenient_de::parse;

/// The rollup contexts that project review coverage, not generic CI; the
/// verdict drops them before classifying (the Python `_status` filter).
pub(crate) const COVERAGE_STATUS_CONTEXTS: [&str; 2] =
    ["fno/review-coverage", "fno/review-coverage-unavailable"];

/// The evals gate posts this StatusContext at a head. A red gate is an eval
/// fact, not a CI failure: it rides beside the verdict (`evals_gate_fact`)
/// and the merge gate reads it there, never through the CI verdict, so a
/// waiting worker's fail-fast cannot cancel the head's CI runs over it.
pub(crate) const EVALS_GATE_CONTEXT: &str = "evals/gate";

/// Conclusions that prove a result EXISTS: pass states plus fail states minus
/// the two taken-away conclusions (CANCELLED, STALE). A cancelled run is red
/// AND unsettled; the exit code is always the verdict's.
const SETTLED_STATES: [&str; 8] = [
    "SUCCESS",
    "NEUTRAL",
    "SKIPPED",
    "FAILURE",
    "TIMED_OUT",
    "ACTION_REQUIRED",
    "STARTUP_FAILURE",
    "ERROR",
];

/// Cap on failing checks detailed per status read; the truncation is itself
/// reported, never silent (`_failures.MAX_DETAILED_FAILURES`).
pub(crate) const MAX_DETAILED_FAILURES: usize = 5;

/// A failed REST read, carrying the machine-consumable rate-limit class the
/// cache arms its backoff on (`_rest.RestReason`).
#[derive(Debug, Clone)]
pub(crate) struct RestReason {
    pub text: String,
    pub rate_limit_class: String,
}

impl RestReason {
    pub(crate) fn new(text: impl Into<String>, rate_limit_class: &str) -> Self {
        RestReason {
            text: text.into(),
            rate_limit_class: rate_limit_class.to_string(),
        }
    }
}

fn s_str<'a>(check: &'a Value, key: &str) -> &'a str {
    check.get(key).and_then(Value::as_str).unwrap_or("")
}

fn alt_conclusion(check: &Value) -> String {
    let conclusion = s_str(check, "conclusion");
    if !conclusion.is_empty() {
        return conclusion.to_uppercase();
    }
    s_str(check, "state").to_uppercase()
}

/// A rollup entry's pass/fail/pending class, mirroring
/// `org_board::prs::classify_check` with the same case handling.
pub(crate) fn has_settled_marker(check: &Value) -> bool {
    let status = s_str(check, "status").to_uppercase();
    if !status.is_empty() && status != "COMPLETED" {
        return terminal_facts_landed(check)
            && SETTLED_STATES.contains(&alt_conclusion(check).as_str());
    }
    SETTLED_STATES.contains(&alt_conclusion(check).as_str())
}

/// Drop the projections that are not generic CI (review coverage, the evals
/// gate) before classifying. The evals gate is a commit status like coverage,
/// so the same shape drops it. An `advisory` row (a GitHub-native workflow no
/// retry can reach) never reads red and never cancels a sibling run.
pub(crate) fn generic_ci_rollup(rollup: &[Value]) -> Vec<Value> {
    rollup
        .iter()
        .filter(|check| {
            let context = s_str(check, "context");
            let name = s_str(check, "name");
            let excluded = |value: &str| {
                COVERAGE_STATUS_CONTEXTS.contains(&value) || value == EVALS_GATE_CONTEXT
            };
            let advisory = parse::<de::CheckRunTail>(check).advisory == Some(true);
            !excluded(context) && !excluded(name) && !advisory
        })
        .cloned()
        .collect()
}

/// The evals gate's fact at this head, read from the WHOLE rollup (the call
/// sites that classify generic CI have already dropped it). Supersession is
/// the shared rule (`latest_per_name` keys statuses by context); `None` when
/// the daemon never posted one. The description rides: each red names its
/// cause and its clearing command (evals_gate.rs).
pub(crate) fn evals_gate_fact(rollup: &[Value]) -> Option<Value> {
    let deduped = crate::check_supersession::latest_per_name(&Value::Array(rollup.to_vec()));
    let row = deduped
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| s_str(row, "context") == EVALS_GATE_CONTEXT)?;
    Some(json!({
        "state": s_str(row, "state"),
        "description": s_str(row, "description"),
    }))
}

/// The rows a live cancel may answer, in the `read_checks_rows` shape: the
/// evals gate and the review-coverage statuses are not CI (their red holds
/// the merge, it never reds a verdict), an outside hold's red is
/// external truth no commit on this repo can heal, and a body hold's red
/// fixes in the PR body (the edit re-runs the guards while the head's
/// code runs keep testing the code that would merge). The wait's cancel
/// read and the push's in-flight read share the rule, so neither door
/// cancels the PR's own runs over a red those rows carry.
pub(crate) fn cancellable_rows(rows: Vec<Value>) -> Vec<Value> {
    rows.into_iter()
        .filter(|row| {
            let run: de::CheckRunTail = parse(row);
            let name = run.name.as_ref().and_then(Value::as_str).unwrap_or("");
            name != EVALS_GATE_CONTEXT
                && !COVERAGE_STATUS_CONTEXTS.contains(&name)
                && !crate::outside_holds::is_outside_hold(name)
                && !crate::body_holds::is_body_hold(name)
        })
        .collect()
}

/// Conclusions that prove a check genuinely failed, for the infra-kill
/// shape. A CANCELLED row classifies pending upstream (no result), and this
/// list keeps that shape's own reading explicit.
const REAL_FAIL_STATES: [&str; 5] = [
    "FAILURE",
    "TIMED_OUT",
    "STARTUP_FAILURE",
    "ACTION_REQUIRED",
    "ERROR",
];

/// True when every non-green row is a CANCELLED take-away: no real failure,
/// nothing still running. That is the infra-kill signature - a platform that
/// takes runners away reds nothing and finishes nothing - and the gate that
/// decides the payload carries GitHub's incident word. Empty rollups and
/// in-progress rows read false: the shape must be settled-and-taken-away.
pub(crate) fn cancelled_only(rollup: &[Value]) -> bool {
    let deduped = crate::check_supersession::latest_per_name(&Value::Array(rollup.to_vec()));
    let deduped = deduped.as_array().cloned().unwrap_or_default();
    let mut cancelled = 0;
    for check in &deduped {
        let raw = alt_conclusion(check);
        if raw == "CANCELLED" {
            cancelled += 1;
            continue;
        }
        if !has_settled_marker(check) {
            return false;
        }
        if REAL_FAIL_STATES.contains(&raw.as_str()) {
            return false;
        }
    }
    cancelled > 0
}

/// The ci-required aggregate's job name, which is also its check-run name.
pub(crate) const AGGREGATE_JOB: &str = "ci-required";

/// Whether a rollup row is the ci-required aggregate. The name matches in
/// both read paths; the workflow file matches only REST rows whose runs
/// listing resolved (parse_graphql_pr carries no workflow field), so the
/// name arm is the one a rate-limit hold can rely on.
pub(crate) fn is_ci_required_row(check: &Value) -> bool {
    s_str(check, "name").eq_ignore_ascii_case(AGGREGATE_JOB)
        || s_str(check, "workflow").ends_with("/ci-required.yml")
}

/// Whether the rollup carries the aggregate as a settled SUCCESS: GitHub's
/// own AND of the required set. Its success anchors green while a sibling
/// row still reads pending - the twin of wait.rs hold_only_red, which trusts
/// the same row to excuse a hold-only red. NEUTRAL and SKIPPED classify as
/// pass in the shared classifier but anchor nothing: a skipped AND never
/// evaluated the required set.
fn ci_required_settled_success(deduped: &[Value]) -> bool {
    deduped.iter().any(|check| {
        is_ci_required_row(check) && alt_conclusion(check) == "SUCCESS" && has_settled_marker(check)
    })
}

/// The pure verdict: (word, exit code, counts). Empty rollup reads unknown
/// and so does an all-StatusContext one - zero real check-runs never reads
/// green (docs/architecture/pr-status-verdict.md).
pub(crate) fn verdict_for(rollup: &[Value]) -> (String, i32, Value) {
    let deduped = crate::check_supersession::latest_per_name(&Value::Array(rollup.to_vec()));
    let deduped = deduped.as_array().cloned().unwrap_or_default();
    let mut counts = json!({
        "total": deduped.len(),
        "check_runs": 0,
        "statuses": 0,
        "fail_check_runs": 0,
        "fail_statuses": 0,
        "pass": 0,
        "fail": 0,
        "pending": 0,
        "unsettled": 0,
        "unsettled_fail": 0,
        "aggregate_anchored": false,
    });
    // pending tracks the same bucket counts[kind] bumps, so the anchor below
    // never re-reads the map.
    let mut pending = 0_i64;
    for c in &deduped {
        let kind = classify_check(c);
        counts[kind] = json!(counts[kind].as_i64().unwrap_or(0) + 1);
        if kind == "pending" {
            pending += 1;
        }
        if !has_settled_marker(c) {
            counts["unsettled"] = json!(counts["unsettled"].as_i64().unwrap_or(0) + 1);
            if kind == "fail" {
                counts["unsettled_fail"] =
                    json!(counts["unsettled_fail"].as_i64().unwrap_or(0) + 1);
            }
        }
        if !s_str(c, "name").is_empty() {
            counts["check_runs"] = json!(counts["check_runs"].as_i64().unwrap_or(0) + 1);
            if kind == "fail" {
                counts["fail_check_runs"] =
                    json!(counts["fail_check_runs"].as_i64().unwrap_or(0) + 1);
            }
        } else if !s_str(c, "context").is_empty() {
            counts["statuses"] = json!(counts["statuses"].as_i64().unwrap_or(0) + 1);
            if kind == "fail" {
                counts["fail_statuses"] = json!(counts["fail_statuses"].as_i64().unwrap_or(0) + 1);
            }
        }
    }
    if deduped.is_empty() {
        return ("unknown".into(), 3, counts);
    }
    if counts["fail"].as_i64().unwrap_or(0) > 0 {
        return ("red".into(), 1, counts);
    }
    let anchored = pending > 0 && ci_required_settled_success(&deduped);
    if let Some(obj) = counts.as_object_mut() {
        obj.insert("aggregate_anchored".to_string(), Value::Bool(anchored));
    }
    if pending > 0 && !anchored {
        return ("pending".into(), 2, counts);
    }
    if counts["check_runs"].as_i64().unwrap_or(0) == 0 {
        return ("unknown".into(), 3, counts);
    }
    ("green".into(), 0, counts)
}

// ---------------------------------------------------------------------------
// The REST reader (fetch_pr_rest)
// ---------------------------------------------------------------------------

pub(crate) fn map_pr_state(pulls: &Value) -> String {
    let t: de::PullsTail = parse(pulls);
    if !t.merged.as_ref().map(Value::is_null).unwrap_or(true)
        && t.merged.as_ref().and_then(Value::as_bool) != Some(false)
        || t.merged_at.as_deref().is_some()
    {
        return "MERGED".into();
    }
    match t.state.as_deref().unwrap_or("") {
        "open" => "OPEN".into(),
        "closed" => "CLOSED".into(),
        _ => "UNKNOWN".into(),
    }
}

pub(crate) fn map_mergeable(value: &Value) -> String {
    match value {
        Value::Bool(true) => "MERGEABLE".into(),
        Value::Bool(false) => "CONFLICTING".into(),
        _ => "UNKNOWN".into(),
    }
}

fn probe_json<P: GhProbe>(probe: &P, cwd: &Path, path: &str) -> Result<Value, RestReason> {
    let args = vec!["api".to_string(), path.to_string()];
    reply_json(probe, cwd, path, probe.run_gh(cwd, &args))
}

/// `probe_json` over a reply the caller already collected, so a batched read
/// fails with the same reason a lone one does.
fn reply_json<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    path: &str,
    reply: GhReply,
) -> Result<Value, RestReason> {
    let (ok, stdout, stderr) = match reply {
        Ok(triple) => triple,
        Err(why) => return Err(RestReason::new(why, "")),
    };
    if !ok {
        return Err(rest_reason_for(probe, cwd, &stderr, read_label(path)));
    }
    serde_json::from_str::<Value>(&stdout).map_err(|e| {
        RestReason::new(
            format!("gh api {path} returned unparseable output: {e}"),
            "",
        )
    })
}

/// Explain a failed REST read, naming the class that changes what the caller
/// does next: back off (secondary), wait for reset (core), log in (auth),
/// pause (transport), or check the PR number (not found).
///
/// A secondary verdict opens the fleet backoff (the `_quota.record_refusal`
/// arm), so a refusal on one session parks the others on the same bucket.
pub(crate) fn rest_reason<P: GhProbe>(probe: &P, cwd: &Path, stderr: &str) -> RestReason {
    rest_reason_for(probe, cwd, stderr, "PR")
}

/// Open the fleet backoff for a secondary refusal. Only stderr carrying HTTP
/// 403/429 qualifies: the local `gh budget:` refusal says "rate limit" with
/// neither marker, and it must not park the fleet. The channel is
/// unattributed because the read rode the gh_run chain. A unit-test build
/// writes nothing unless FNO_GH_BUDGET_TEST_ARMED opts in: a stubbed refusal
/// must never land in the operator's live ledger.
fn record_secondary_refusal(stderr: &str) {
    if !crate::gh_budget::core_recording_armed() {
        return;
    }
    if !stderr.contains("HTTP 403") && !stderr.contains("HTTP 429") {
        return;
    }
    if let Err(e) =
        crate::gh_budget::record_refusal_real(crate::gh_budget::now_ms(), "secondary", "unknown")
    {
        eprintln!("gh budget: refusal not recorded: {e}");
    }
}

/// Which read of the PR a REST path is: the label a not-found refusal names.
/// Only the `pulls/<n>` read says anything about the PR number.
fn read_label(path: &str) -> &'static str {
    let path = path.split('?').next().unwrap_or(path);
    if path.contains("/check-runs") {
        "check-runs"
    } else if path.ends_with("/status") {
        "status"
    } else {
        "PR"
    }
}

/// [`rest_reason`] for a named read. A 404 on a read other than the PR itself
/// is not about the PR number: the PR read already answered.
pub(crate) fn rest_reason_for<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    stderr: &str,
    read: &str,
) -> RestReason {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    // The proxy's admit banner rides ahead of gh's own stderr, and a Python
    // traceback opens with a header that names nothing: its cause is the
    // last line.
    let meaningful: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !crate::authorized_merge::is_proxy_noise_line(l))
        .collect();
    let fallback = match meaningful.first() {
        Some(first) if first.starts_with("Traceback ") => {
            meaningful.last().copied().unwrap_or(first)
        }
        Some(first) => first,
        None => lines
            .first()
            .copied()
            .unwrap_or("gh api failed with no message"),
    };
    let text = lines.join(" ");
    let matched = |pred: &dyn Fn(&str) -> bool| -> String {
        lines
            .iter()
            .copied()
            .find(|l| pred(l))
            .unwrap_or(fallback)
            .to_string()
    };
    if text.to_lowercase().contains("rate limit") {
        let base = matched(&|l| l.to_lowercase().contains("rate limit"));
        // A live fleet hold already names the class: GitHub is refusing this
        // account, so the exempt classify probe would be a network call that
        // sustains the refusal. The first refusal still probes (no hold
        // exists yet) - that is the read that OPENS the hold.
        let hold_live = {
            let now = crate::gh_budget::now_ms();
            crate::gh_budget::snapshot(&crate::gh_budget::ledger_path(), now).backoff_remaining_s
                > 0
        };
        if hold_live {
            return RestReason::new(
                format!(
                    "{base} | secondary rate limit (request rate, not budget: a fleet hold \
is already live, so the exempt classify probe is skipped)"
                ),
                "secondary",
            );
        }
        // The wording never decides: a measured secondary refusal read
        // "API rate limit exceeded" with no "secondary" anywhere. The one
        // exempt probe asks the CORE bucket - exhausted means core, healthy
        // or unreadable means secondary (back off rather than trust wording).
        let probe_read = probe
            .run_gh(cwd, &["api".to_string(), "rate_limit".to_string()])
            .ok()
            .filter(|(ok, _, _)| *ok)
            .and_then(|(_, stdout, _)| serde_json::from_str::<Value>(&stdout).ok());
        let remaining = probe_read.as_ref().and_then(|v| {
            v.pointer("/resources/core/remaining")
                .and_then(Value::as_i64)
        });
        let core_reset = probe_read
            .as_ref()
            .and_then(|v| v.pointer("/resources/core/reset").and_then(Value::as_i64));
        // No token on this machine: the refusal is this keychain's, not the
        // account's. Classed "" so no caller opens a shared hold, and the
        // keyless reading never reaches the shared core bucket.
        if probe_read
            .as_ref()
            .is_some_and(crate::gh_budget::is_anonymous_core)
        {
            return RestReason::new(
                format!(
                    "{base} | gh has no token here (keychain locked?): this is GitHub's \
anonymous 60-request bucket, not the account budget. Log gh in on this machine; no fleet \
hold is written."
                ),
                "",
            );
        }
        if remaining == Some(0) {
            crate::gh_budget::record_core_observation(0, core_reset.unwrap_or(0));
            return RestReason::new(
                format!(
                    "{base} | core REST quota exhausted (the live exempt bucket reads 0 \
core remaining)"
                ),
                "core",
            );
        }
        let budget = match remaining {
            Some(n) => format!("the live exempt bucket reads {n} core remaining"),
            None => "the exempt rate_limit endpoint itself was unreadable, so the bucket \
could not be checked; classified secondary rather than trust the wording"
                .to_string(),
        };
        record_secondary_refusal(stderr);
        return RestReason::new(
            format!("{base} | secondary rate limit (request rate, not budget: {budget})"),
            "secondary",
        );
    }
    if text.contains("gh auth login")
        || text.contains("401")
        || text.to_lowercase().contains("authentication")
    {
        return RestReason::new(
            format!(
                "{base} | this is an AUTHENTICATION failure (gh is not logged in). \
Run `gh auth login`. It is not a verdict about this PR, and any blocker derived \
from this read is not content.",
                base = matched(&|l| l.contains("gh auth login") || l.contains("401"))
            ),
            "",
        );
    }
    if text.to_lowercase().contains("not found") || text.split_whitespace().any(|w| w == "404") {
        let base = matched(&|l| {
            l.to_lowercase().contains("not found") || l.split_whitespace().any(|w| w == "404")
        });
        let text = if read == "PR" {
            format!(
                "{base} | not found. Check the PR number (and that this branch still has an \
open PR); this is not a verdict about any PR."
            )
        } else {
            format!(
                "{base} | not found on the {read} read for this PR's head commit. The PR read \
answered, so the PR number is right; read again. This is not a verdict about any PR."
            )
        };
        return RestReason::new(text, "");
    }
    RestReason::new(fallback, "")
}

/// The assembled pr_json every caller reads: the keys `run_status` read on
/// the Python side, byte-shape-identical (docs/architecture/
/// pr-status-verdict.md). `slug` is resolved once by the cache layer; the
/// reader never runs git. `known_pulls` is the payload the caller (the cache
/// layer's head read) already fetched; Some reuses it, None reads live.
pub(crate) fn read_pr<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    slug: &str,
    pr: u64,
    known_pulls: Option<&Value>,
) -> Result<Value, RestReason> {
    let owned;
    let pulls = match known_pulls {
        Some(pulls) if pulls.is_object() => pulls,
        _ => {
            owned = probe_json(probe, cwd, &format!("repos/{slug}/pulls/{pr}"))?;
            &owned
        }
    };
    let Some(sha) = pulls
        .pointer("/head/sha")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return Err(RestReason::new("the PR read carried no head sha", ""));
    };
    let head_ref = pulls
        .pointer("/head/ref")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let pulls_view: de::PullsTail = parse(pulls);

    // Page 1 of check-runs, the runs listing and the legacy status read need
    // only the head sha, so they go out together; later check-run pages
    // follow only when total_count asks for them.
    let first_path = format!("repos/{slug}/commits/{sha}/check-runs?per_page=100&page=1");
    let status_path = format!("repos/{slug}/commits/{sha}/status");
    let first = vec!["api".to_string(), first_path.clone()];
    let status_args = vec!["api".to_string(), status_path.clone()];
    let mut replies = probe
        .run_gh_batch(cwd, &[first, runs_listing_args(slug, &sha), status_args])
        .into_iter();
    let (first_reply, runs_reply, status_reply) =
        match (replies.next(), replies.next(), replies.next()) {
            (Some(a), Some(b), Some(c)) => (a, b, c),
            _ => return Err(RestReason::new("a batched gh read returned short", "")),
        };

    // Check-run pages: total_count bounds the loop; a runner that omits it
    // stops after page 1.
    let mut check_runs: Vec<Value> = Vec::new();
    let mut page = 1;
    let mut payload = reply_json(probe, cwd, &first_path, first_reply)?;
    loop {
        let page_view: de::CheckRunsPageTail = parse(&payload);
        let Some(rows) = page_view.check_runs.as_ref().and_then(Value::as_array) else {
            return Err(RestReason::new(
                "gh api check-runs carried malformed check_runs",
                "",
            ));
        };
        check_runs.extend(rows.iter().cloned());
        let total = page_view.total_count;
        match total {
            Some(total) if check_runs.len() < total as usize && page < 10 => page += 1,
            _ => break,
        }
        payload = probe_json(
            probe,
            cwd,
            &format!("repos/{slug}/commits/{sha}/check-runs?per_page=100&page={page}"),
        )?;
    }

    // The zero-job scan: the runs listing, the timed-out relabel, and the
    // shared rule, in process now instead of through the op door.
    let scan = zero_job_scan(probe, cwd, slug, runs_reply, &check_runs)
        .map_err(|e| RestReason::new(e, ""))?;
    let mut run_names: BTreeMap<String, String> = BTreeMap::new();
    let mut dynamic_runs: BTreeSet<String> = BTreeSet::new();
    for run in &scan.listing {
        let rv: de::RunTail = parse(run);
        if let (Some(id), Some(name)) = (rv.id, rv.name) {
            run_names.insert(id.to_string(), name);
            if is_dynamic_workflow_path(s_str(run, "path")) {
                dynamic_runs.insert(id.to_string());
            }
        }
    }
    let actions_run_re = actions_run_re();
    let mut rollup: Vec<Value> = scan
        .check_runs
        .iter()
        .map(|cr| {
            let details_url = s_str(cr, "details_url");
            let run_id = actions_run_re
                .captures(details_url)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string());
            let workflow = run_id
                .as_ref()
                .and_then(|id| run_names.get(id))
                .cloned()
                .unwrap_or_default();
            let crv: de::CheckRunTail = parse(cr);
            let mut row = json!({
                "name": crv.name.clone().unwrap_or(Value::Null),
                "status": crv.status.clone().unwrap_or(json!("")),
                "conclusion": crv.conclusion.clone().unwrap_or(json!("")),
                "startedAt": crv.started_at.clone().unwrap_or(json!("")),
                "detailsUrl": details_url,
                "workflow": workflow,
            });
            if let Some(timeout) = crv.timeout.as_ref() {
                row["timeout"] = timeout.clone();
            }
            if run_id.is_some_and(|id| dynamic_runs.contains(&id)) {
                row["advisory"] = json!(true);
            }
            row
        })
        .collect();
    rollup.extend(scan.rows);

    // GitHub lists a run before it mints its first job, so a read in that
    // window holds only the rows already finished and would answer green
    // while the ci-required run has yet to start. A run still going with no
    // check run of its own reads pending until its jobs appear.
    let linked: BTreeSet<String> = scan
        .check_runs
        .iter()
        .filter_map(|cr| {
            actions_run_re
                .captures(s_str(cr, "details_url"))
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string())
        })
        .collect();
    for run in &scan.listing {
        let rv: de::RunTail = parse(run);
        let (Some(id), Some(name)) = (rv.id, rv.name) else {
            continue;
        };
        let id = id.to_string();
        let status = s_str(run, "status");
        if status.is_empty()
            || status == "completed"
            || linked.contains(&id)
            || dynamic_runs.contains(&id)
        {
            continue;
        }
        rollup.push(json!({
            "name": format!("{name} (no job yet)"),
            "status": status.to_uppercase(),
            "conclusion": "",
            "startedAt": s_str(run, "created_at"),
            "detailsUrl": s_str(run, "html_url"),
            "workflow": name,
        }));
    }

    // Legacy StatusContexts: a separate check class, so a failed read is
    // always loud - green CheckRuns do not prove an unread context is green.
    let status_payload = reply_json(probe, cwd, &status_path, status_reply)?;
    let statuses_view: de::StatusesTail = parse(&status_payload);
    let Some(status_rows) = statuses_view.statuses.as_ref().and_then(Value::as_array) else {
        return Err(RestReason::new(
            "gh api status carried malformed statuses",
            "",
        ));
    };
    for sc in status_rows {
        let scv: de::StatusRowTail = parse(sc);
        rollup.push(json!({
            "context": scv.context.clone().unwrap_or(Value::Null),
            "state": s_str(sc, "state").to_uppercase(),
            "createdAt": scv.created_at.clone().unwrap_or(json!("")),
            "targetUrl": scv.target_url.clone().unwrap_or(json!("")),
            // The evals gate fact quotes it: a red names cause and clearing
            // command here.
            "description": scv.description.clone().unwrap_or(json!("")),
        }));
    }

    // A stale refs/pull/N/head (GitHub can leave it behind a branch push
    // after a repo transfer) makes the conflict read answer against an old
    // head. When mergeable says NO, ask the pull ref once; a divergence
    // travels as pull_head_stale so the verdict names the remedy, not a
    // fake conflict.
    let mut pull_head_stale: Value = Value::Null;
    if pulls_view.mergeable.as_ref() == Some(&json!(false)) {
        let read = probe.run_gh(
            cwd,
            &[
                "api".to_string(),
                format!("repos/{slug}/git/refs/pull/{pr}/head"),
            ],
        );
        if let Ok((true, stdout, _)) = read {
            let row: Value = serde_json::from_str(&stdout).unwrap_or(Value::Null);
            let ref_sha = row.pointer("/object/sha").and_then(Value::as_str);
            if let Some(ref_sha) = ref_sha.filter(|s| !s.is_empty() && *s != sha) {
                pull_head_stale = json!({"ref_sha": ref_sha, "head_sha": sha});
            }
        }
    }

    Ok(json!({
        "number": pulls_view.number.clone().unwrap_or(Value::Null),
        "state": map_pr_state(&pulls),
        "draft": pulls_view.draft.is_some_and(|v| v),
        "statusCheckRollup": rollup,
        "headRefOid": sha,
        "headRefName": head_ref,
        "mergeable": map_mergeable(pulls_view.mergeable.as_ref().unwrap_or(&Value::Null)),
        "mergeStateStatus": pulls_view.mergeable_state.clone().unwrap_or(Value::Null),
        "baseRefName": pulls.pointer("/base/ref").cloned().unwrap_or(Value::Null),
        // The stale-pull-ref story the merge blocker names (null = not stale
        // or unread).
        "pull_head_stale": pull_head_stale,
        // The fields facts_from_pulls needs, so the walk parses facts from
        // this projection instead of spawning `fno do pr info`.
        "html_url": pulls_view.html_url.clone().unwrap_or(Value::Null),
        "body": pulls_view.body.clone().unwrap_or(Value::Null),
        "auto_merge": pulls_view.auto_merge.clone().unwrap_or(Value::Null),
        "comments": pulls.pointer("/comments").cloned().unwrap_or(Value::Null),
        // The raw listing rerun recovery and the workflow mapping share.
        "workflowRuns": scan.listing,
    }))
}

/// One PR read through the route chain. REST first; a rate-limited refusal
/// answers through the GraphQL route inside the same call; a total failure
/// names each route it tried and carries no wait-out guidance.
pub(crate) fn read_pr_routes<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    slug: &str,
    pr: u64,
    known_pulls: Option<&Value>,
) -> Result<Value, RestReason> {
    match read_pr(probe, cwd, slug, pr, known_pulls) {
        Ok(v) => Ok(v),
        Err(reason) if !reason.rate_limit_class.is_empty() => {
            match graphql_pr_read(probe, cwd, slug, pr) {
                Ok(mut v) => {
                    if let Some(map) = v.as_object_mut() {
                        map.insert("transport".into(), json!("graphql"));
                    }
                    Ok(v)
                }
                Err(gql) => Err(RestReason::new(
                    format!(
                        "{} | routes tried: rest (both auth buckets), graphql: {}",
                        reason.text, gql.text
                    ),
                    &reason.rate_limit_class,
                )),
            }
        }
        Err(e) => Err(e),
    }
}

/// The GraphQL route for one PR read: one rollup query mapped to the same
/// pr_json shape the REST read produces, so every caller composes the same
/// answer from either transport.
fn graphql_pr_read<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    slug: &str,
    pr: u64,
) -> Result<Value, RestReason> {
    let Some((owner, repo)) = slug.split_once('/') else {
        return Err(RestReason::new(
            "graphql: slug does not split into owner/repo",
            "",
        ));
    };
    let query = format!(
        "query{{repository(owner:\"{owner}\",name:\"{repo}\"){{pullRequest(number:{pr}){{\
number state merged mergedAt url body autoMergeRequest isDraft comments{{totalCount}} \
headRefOid headRefName baseRefName mergeable mergeStateStatus \
statusCheckRollup(first:100){{totalCount nodes{{\
__typename \
... on CheckRun{{name status conclusion startedAt detailsUrl}} \
... on StatusContext{{context state createdAt targetUrl description}}\
}}}}}}}}}}"
    );
    let argv = vec![
        "api".to_string(),
        "graphql".to_string(),
        "-f".to_string(),
        format!("query={query}"),
    ];
    let (ok, stdout, stderr) = probe
        .run_gh(cwd, &argv)
        .map_err(|e| RestReason::new(format!("graphql: {e}"), ""))?;
    if !ok {
        let reason = rest_reason(probe, cwd, &stderr);
        return Err(RestReason::new(
            format!("graphql: {}", reason.text),
            &reason.rate_limit_class,
        ));
    }
    parse_graphql_pr(&stdout, pr)
}

/// Map the one-rollup-query reply to the pr_json shape. `pull_head_stale`
/// stays null (the REST-only conflict probe), and `workflowRuns` stays null
/// too (the Actions listing has no GraphQL equivalent in this query; null =
/// never read, so the unmeasured fact has no evidence and adds nothing -
/// an empty array would read as "no runs" and strand every GraphQL-routed
/// PR). The verdict still composes: state, head, mergeable and the rollup
/// are all present. A rollup larger than the query's 100-node page names the
/// truncation in `rollup_truncated` rather than understating silently.
fn parse_graphql_pr(stdout: &str, pr: u64) -> Result<Value, RestReason> {
    let v: Value = serde_json::from_str(stdout)
        .map_err(|e| RestReason::new(format!("graphql: unparseable reply: {e}"), ""))?;
    let pull = v
        .pointer("/data/repository/pullRequest")
        .ok_or_else(|| RestReason::new("graphql: reply names no repository", ""))?;
    if pull.is_null() {
        return Err(RestReason::new(
            format!("graphql: no pull request {pr} in this repo"),
            "",
        ));
    }
    let nodes = pull
        .pointer("/statusCheckRollup/nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rollup: Vec<Value> = nodes
        .iter()
        .filter_map(|node| {
            let nv: de::NodeTail = parse(node);
            let kind = s_str(node, "__typename");
            if kind == "CheckRun" {
                Some(json!({
                    "name": nv.name.clone().unwrap_or(Value::Null),
                    "status": nv.status.clone().unwrap_or(json!("")),
                    "conclusion": nv.conclusion.clone().unwrap_or(json!("")),
                    "startedAt": nv.startedAt.clone().unwrap_or(json!("")),
                    "detailsUrl": nv.detailsUrl.clone().unwrap_or(json!("")),
                }))
            } else if kind == "StatusContext" {
                Some(json!({
                    "context": nv.context.clone().unwrap_or(Value::Null),
                    "state": nv.state.clone().unwrap_or(json!("")),
                    "createdAt": nv.createdAt.clone().unwrap_or(json!("")),
                    "targetUrl": nv.targetUrl.clone().unwrap_or(json!("")),
                    "description": nv.description.clone().unwrap_or(json!("")),
                }))
            } else {
                None
            }
        })
        .collect();
    let pull_view: de::PullFullTail = parse(pull);
    let merged = pull_view.merged.as_ref().and_then(Value::as_bool) == Some(true)
        || pull_view.mergedAt.as_deref().is_some_and(|s| !s.is_empty());
    let state = if merged {
        "MERGED".to_string()
    } else {
        pull_view.state.as_deref().unwrap_or("").to_uppercase()
    };
    let total = pull
        .pointer("/statusCheckRollup/totalCount")
        .and_then(Value::as_i64)
        .unwrap_or(0) as usize;
    let mut out = json!({
        "number": pr,
        "state": state,
        "draft": pull_view.isDraft.is_some_and(|v| v),
        "statusCheckRollup": rollup,
        "headRefOid": pull_view.headRefOid.as_deref().unwrap_or(""),
        "headRefName": pull_view.headRefName.as_deref().unwrap_or(""),
        "mergeable": pull_view.mergeable.as_deref().unwrap_or("UNKNOWN"),
        "mergeStateStatus": pull_view.mergeStateStatus.clone().unwrap_or(Value::Null),
        "baseRefName": pull_view.baseRefName.clone().unwrap_or(Value::Null),
        "pull_head_stale": Value::Null,
        "html_url": pull_view.url.clone().unwrap_or(Value::Null),
        "body": pull_view.body.clone().unwrap_or(Value::Null),
        "auto_merge": pull_view.autoMergeRequest.clone().unwrap_or(Value::Null),
        "comments": pull.pointer("/comments/totalCount").cloned().unwrap_or(Value::Null),
        // Null = the listing was never read (see the fn doc): the unmeasured
        // fact reads null as no-evidence, never as "no runs".
        "workflowRuns": Value::Null,
    });
    if total > nodes.len() {
        if let Some(map) = out.as_object_mut() {
            map.insert(
                "rollup_truncated".into(),
                json!({"total": total, "shown": nodes.len()}),
            );
        }
    }
    Ok(out)
}

/// A GitHub-native workflow (CodeQL default setup) has no file in the repo:
/// its run path starts `dynamic/`. GitHub refuses a rerun of a cancelled one,
/// so a cancel there would pin the PR red for good.
fn is_dynamic_workflow_path(path: &str) -> bool {
    path.starts_with("dynamic/")
}

fn actions_run_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/actions/runs/(\d+)").unwrap())
}

// ---------------------------------------------------------------------------
// Failure detail (collect_failures) and the shared job-log cache
// ---------------------------------------------------------------------------

fn ts_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{4}-\d{2}-\d{2}T[\d:.]+Z?\s*").unwrap())
}

fn content(line: &str) -> String {
    let no_ts = ts_re().replace(line.trim_end(), "");
    no_ts.trim().to_string()
}

/// The step name on the first `step failed, stopping (fail-fast)` line;
/// fail-fast breaks at the first failure, so the first match is THE failure.
pub(crate) fn failing_step(log: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE
        .get_or_init(|| Regex::new(r"step failed, stopping \(?fail-fast\)?:\s*(.+?)\s*$").unwrap());
    log.lines()
        .map(content)
        .find_map(|line| re.captures(&line).map(|c| c[1].to_string()))
}

/// The failing step's cause, from the one owner: the failure-cause scan that
/// Python reached through the op door, called in process now.
pub(crate) fn first_error(
    log: &str,
    step: Option<&str>,
    window: Option<&Vec<Value>>,
) -> Option<String> {
    let payload = json!({
        "log": log,
        "step": step,
        "window": window,
    });
    let out = failure_cause(&payload);
    parse::<de::CauseTail>(&out).cause
}

/// Planned smoke steps with no completion line; None on a log with no
/// `smoke: planned:` prologue (an honest unknown beats a fabricated empty).
pub(crate) fn unreached_runner_steps(log: &str) -> Option<Vec<String>> {
    static PLANNED: OnceLock<Regex> = OnceLock::new();
    static DONE: OnceLock<Regex> = OnceLock::new();
    let planned_re = PLANNED.get_or_init(|| Regex::new(r"^smoke: planned:\s*(.+?)\s*$").unwrap());
    let done_re = DONE
        .get_or_init(|| Regex::new(r"^smoke: (?:pass|fail)\s+\d+(?:\.\d+)?s\s+(.+?)\s*$").unwrap());
    let mut planned: Vec<String> = Vec::new();
    let mut done: Vec<String> = Vec::new();
    for raw in log.lines() {
        let line = content(raw);
        if let Some(c) = planned_re.captures(&line) {
            planned.push(c[1].to_string());
        }
        if let Some(c) = done_re.captures(&line) {
            done.push(c[1].to_string());
        }
    }
    if planned.is_empty() {
        return None;
    }
    Some(
        planned
            .into_iter()
            .filter(|name| !done.contains(name))
            .collect(),
    )
}

/// The step whose conclusion is `failure`, or None.
fn failed_job_step(steps: &[Value]) -> Option<String> {
    steps
        .iter()
        .find(|s| s_str(s, "conclusion").to_lowercase() == "failure")
        .and_then(|s| parse::<de::StepRowTail>(s).name)
}

/// Steps after the failed one whose OWN conclusion is `skipped`: the work
/// fail-fast never reached. `Post *` and `Complete job` are GitHub cleanup,
/// never counted; no failed step yields [] (position says nothing).
pub(crate) fn unreached_job_steps(steps: &[Value]) -> Vec<String> {
    let failed_at = steps
        .iter()
        .position(|s| s_str(s, "conclusion").to_lowercase() == "failure");
    let Some(failed_at) = failed_at else {
        return Vec::new();
    };
    steps[failed_at + 1..]
        .iter()
        .filter_map(|s| {
            let name = s_str(s, "name");
            if name.is_empty() || name.starts_with("Post ") || name == "Complete job" {
                return None;
            }
            if s_str(s, "conclusion").to_lowercase() != "skipped" {
                return None;
            }
            Some(name.to_string())
        })
        .collect()
}

pub(crate) fn check_name(check: &Value) -> String {
    let name = s_str(check, "name");
    if !name.is_empty() {
        return name.to_string();
    }
    let context = s_str(check, "context");
    if !context.is_empty() {
        return context.to_string();
    }
    "(unnamed check)".to_string()
}

/// The URL an Actions check names its work by: the details URL, or the
/// target URL when the check run carries no details.
fn check_details_url(check: &Value) -> String {
    let details = s_str(check, "detailsUrl");
    if !details.is_empty() {
        details
    } else {
        s_str(check, "targetUrl")
    }
}

/// (owner, repo, job_id) from a CheckRun's detailsUrl, else None: a
/// StatusContext carries a targetUrl no jobs API can serve.
pub(crate) fn job_ref(check: &Value) -> Option<(String, String, String)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^https?://[^/]+/([^/]+)/([^/]+)/actions/runs/\d+/job/(\d+)").unwrap()
    });
    re.captures(&check_details_url(check))
        .map(|c| (c[1].to_string(), c[2].to_string(), c[3].to_string()))
}

/// The (owner, repo, run id) an Actions check names. One read of the run's
/// jobs answers for every job of the attempt, so the undetailed tail of a
/// red is proved with one read instead of one per job.
fn run_ref(check: &Value) -> Option<(String, String, String)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^https?://[^/]+/([^/]+)/([^/]+)/actions/runs/(\d+)/job/\d+").unwrap()
    });
    re.captures(&check_details_url(check))
        .map(|c| (c[1].to_string(), c[2].to_string(), c[3].to_string()))
}

/// One completed attempt's log, cached by job id: `<cache>/job-<slug-key>-<job_id>.json`
/// holds `{ts, log}`. A job id names one attempt, so the file never needs a
/// TTL; the gc reaper's window bounds it. A failed read is never cached.
pub(crate) fn job_log<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    slug_key: &str,
    owner: &str,
    repo: &str,
    job_id: &str,
) -> Result<String, String> {
    let dir = crate::agents_config::pr_status_cache_dir(cwd)
        .ok_or_else(|| "no pr-status cache dir".to_string())?;
    let path: PathBuf = dir.join(format!("job-{slug_key}-{job_id}.json"));
    if let Ok(row) = std::fs::read_to_string(crate::state_layout_home::cache_read(&path)) {
        if let Ok(parsed) = serde_json::from_str::<Value>(&row) {
            if let Some(log) = parse::<de::LogTail>(&parsed).log.as_deref() {
                // Rows written before the strip carry raw ANSI; the strip is
                // idempotent, so normalizing the hit costs nothing on clean text.
                return Ok(crate::claude_ask::strip_ansi_csi(log).into_owned());
            }
        }
    }
    let endpoint = format!("repos/{owner}/{repo}/actions/jobs/{job_id}/logs");
    let args = vec![
        "api".to_string(),
        "--allow-escape-sequences".to_string(),
        endpoint.clone(),
    ];
    let (mut ok, mut stdout, mut stderr) = probe.run_gh(cwd, &args)?;
    if !ok && stderr.to_lowercase().contains("unknown flag") {
        let plain = vec!["api".to_string(), endpoint];
        (ok, stdout, stderr) = probe.run_gh(cwd, &plain)?;
    }
    if !ok {
        return Err(if stderr.trim().is_empty() {
            "gh error".to_string()
        } else {
            stderr.trim().to_string()
        });
    }
    // Actions logs carry ANSI color on nearly every line; strip once here so
    // the failing-test scans and every cache consumer read clean text.
    let log = crate::claude_ask::strip_ansi_csi(&stdout).into_owned();
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::File::create(&path) {
        let _ = f.write_all(json!({"ts": ts, "log": log}).to_string().as_bytes());
    }
    Ok(log)
}

/// The escape refusal's remedy, for the one caller class that still meets
/// it: a gh build without `--allow-escape-sequences` refuses escape-laden
/// log output on stdout, and the raw bytes only reach such a caller through
/// the flag or a file redirect.
pub(crate) fn escape_refusal_remedy(stderr: &str, endpoint: &str) -> Option<String> {
    if !stderr.to_lowercase().contains("terminal escape sequences") {
        return None;
    }
    Some(format!(
        " fetch the raw log to a file: gh api {endpoint} --allow-escape-sequences > ci-log.txt"
    ))
}

/// Detail entries for the failing rollup rows, loudest facts first. The log
/// answers first; the job object's steps[] only when the log cannot. A row
/// that is not an Actions job is named with no log claim; a fetch failure
/// names its class rather than vanishing. Capped at MAX_DETAILED_FAILURES
/// with an explicit truncation entry. `known` maps job id -> a prior entry
/// for the SAME job, replayed with no read (a job id is minted per attempt).
pub(crate) fn collect_failures<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    slug_key: &str,
    failing: &[Value],
    known: &BTreeMap<String, Value>,
) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for check in failing.iter().take(MAX_DETAILED_FAILURES) {
        let mut entry = json!({"check": check_name(check)});
        let cv: de::CheckRunTail = parse(check);
        if let Some(timeout) = cv.timeout.as_ref().and_then(Value::as_str) {
            entry["first_error"] = json!(timeout);
        }
        let Some((owner, repo, job_id)) = job_ref(check) else {
            entry["detail"] = json!("not an Actions job (commit status); no job log to read");
            out.push(entry);
            continue;
        };
        entry["job_id"] = json!(job_id);
        if let Some(prior) = known.get(&job_id) {
            out.push(prior.clone());
            continue;
        }
        let log_text = job_log(probe, cwd, slug_key, &owner, &repo, &job_id);
        match log_text {
            Err(why) => {
                let remedy = escape_refusal_remedy(
                    &why,
                    &format!("repos/{owner}/{repo}/actions/jobs/{job_id}/logs"),
                )
                .unwrap_or_default();
                entry["detail"] =
                    json!(format!("log unavailable: {}{remedy}", truncate(&why, 160)));
                // A 404 log is what a job that never started reads: the job
                // object's steps block is the proof. An empty array means
                // GitHub started no step, so the park gate may treat the red
                // as one no commit fixes. An unreadable or missing steps
                // block writes nothing, and the red stays fixable.
                if fetch_job_steps(probe, cwd, &owner, &repo, &job_id)
                    .is_some_and(|rows| rows.is_empty())
                {
                    mark_no_steps(&mut entry);
                }
            }
            Ok(log) if log.is_empty() => {
                // No log text (an empty log): the job object still names WHICH
                // step failed beside the consequence the unreached steps spell out.
                let steps = fetch_job_steps(probe, cwd, &owner, &repo, &job_id);
                if steps.as_ref().is_some_and(|rows| rows.is_empty()) {
                    mark_no_steps(&mut entry);
                }
                let steps = steps.unwrap_or_default();
                let unreached = unreached_job_steps(&steps);
                if !unreached.is_empty() {
                    entry["unreached_steps"] = json!(unreached);
                }
                if let Some(step) = failed_job_step(&steps) {
                    if parse::<de::EntryProbe>(&entry).step.is_none() {
                        entry["step"] = json!(step);
                    }
                }
            }
            Ok(log) => {
                if let Some(step) = failing_step(&log) {
                    entry["step"] = json!(step);
                    if let Some(err) = first_error(&log, Some(&step), None) {
                        if parse::<de::EntryProbe>(&entry).first_error.is_none() {
                            entry["first_error"] = json!(err);
                        }
                    }
                }
                match unreached_runner_steps(&log) {
                    Some(runner_unreached) if !runner_unreached.is_empty() => {
                        entry["unreached_steps"] = json!(runner_unreached);
                    }
                    Some(_) => {}
                    None => {
                        // No runner lines: a plain multi-step job, so the
                        // GitHub steps after the failed one are the unreached work.
                        let steps =
                            fetch_job_steps(probe, cwd, &owner, &repo, &job_id).unwrap_or_default();
                        let unreached = unreached_job_steps(&steps);
                        if !unreached.is_empty() {
                            entry["unreached_steps"] = json!(unreached);
                        }
                        if let Some(step) = failed_job_step(&steps) {
                            let ev = parse::<de::EntryProbe>(&entry);
                            if ev.step.is_none() {
                                entry["step"] = json!(step);
                            }
                            if ev.first_error.is_none() {
                                if let Some(err) = first_error(&log, Some(&step), Some(&steps)) {
                                    entry["first_error"] = json!(err);
                                }
                            }
                        }
                    }
                }
            }
        }
        out.push(entry);
    }
    if failing.len() > MAX_DETAILED_FAILURES {
        // The real zero-step red fails more checks than the cap details, so
        // the truncation row must carry the proof too or the park stays
        // refused exactly where it hurts. One read per run proves the whole
        // undetailed tail: every undetailed failing check must name an
        // Actions job whose steps array is present and empty. A non-Actions
        // check, a job the run's jobs response omits, or a failed read keeps
        // the red fixable.
        let mut entry = json!({"check": format!(
            "({} more failing check(s) not detailed)",
            failing.len() - MAX_DETAILED_FAILURES
        )});
        if undetailed_jobs_ran_no_steps(probe, cwd, failing) {
            mark_no_steps(&mut entry);
        }
        out.push(entry);
    }
    out
}

/// The Actions job object's steps, or None when the read failed or the job
/// carried no steps block: "ran no steps" and "unreadable" are different
/// facts, and only an empty array proves no step ran.
fn fetch_job_steps<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    owner: &str,
    repo: &str,
    job_id: &str,
) -> Option<Vec<Value>> {
    let args = vec![
        "api".to_string(),
        format!("repos/{owner}/{repo}/actions/jobs/{job_id}"),
    ];
    let Ok((ok, stdout, _)) = probe.run_gh(cwd, &args) else {
        return None;
    };
    if !ok {
        return None;
    }
    serde_json::from_str::<Value>(&stdout)
        .ok()
        .and_then(|job| parse::<de::StepsTail>(&job).steps)
        .and_then(|s| s.as_array().cloned())
}

/// Records the zero-step proof on a failure entry.
fn mark_no_steps(entry: &mut Value) {
    if let Some(fields) = entry.as_object_mut() {
        fields.insert("steps_ran".to_string(), json!(0));
    }
}

/// Whether every failing check past the detail cap names an Actions job
/// whose steps array is present and empty. One red spans several workflow
/// runs, so the checks group by run and each run is read once. The
/// truncation row speaks for checks it does not name, so its proof is
/// never weaker than the detailed rows': any non-Actions check, a job the
/// run's jobs response omits, or a failed read reads false.
fn undetailed_jobs_ran_no_steps<P: GhProbe>(probe: &P, cwd: &Path, failing: &[Value]) -> bool {
    let mut runs: BTreeMap<(String, String, String), Vec<String>> = BTreeMap::new();
    for check in failing.iter().skip(MAX_DETAILED_FAILURES) {
        let (Some(run), Some((_, _, job_id))) = (run_ref(check), job_ref(check)) else {
            return false;
        };
        runs.entry(run).or_default().push(job_id);
    }
    !runs.is_empty()
        && runs.into_iter().all(|((owner, repo, run_id), job_ids)| {
            let Some(jobs) = fetch_run_jobs(probe, cwd, &owner, &repo, &run_id) else {
                return false;
            };
            job_ids.iter().all(|job_id| {
                jobs.iter().any(|job| {
                    job.id.is_some_and(|id| id.to_string() == *job_id)
                        && job
                            .steps
                            .as_ref()
                            .and_then(Value::as_array)
                            .is_some_and(|rows| rows.is_empty())
                })
            })
        })
}

/// The run's jobs, or None when the read failed: one read names the run's
/// jobs, each with its steps block. It reads one page of 100 on purpose: in
/// a run with more jobs, a failed job past the first page reads as missing,
/// so the proof refuses and the red stays fixable.
fn fetch_run_jobs<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    owner: &str,
    repo: &str,
    run_id: &str,
) -> Option<Vec<de::JobRowTail>> {
    let args = vec![
        "api".to_string(),
        format!("repos/{owner}/{repo}/actions/runs/{run_id}/jobs?per_page=100"),
    ];
    let Ok((ok, stdout, _)) = probe.run_gh(cwd, &args) else {
        return None;
    };
    if !ok {
        return None;
    }
    serde_json::from_str::<Value>(&stdout)
        .ok()
        .and_then(|body| parse::<de::JobsTail>(&body).jobs)
}

fn truncate(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// The live read behind the cache: `run_status`'s whole flow, returning the
/// exit code, the payload, and the stderr lines. `prior` is the same-head
/// previous payload; detail and rerun facts are reused within one head only.
pub(crate) fn status_payload<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    pr: u64,
    prior: Option<&Value>,
    slug: &str,
    known_pulls: Option<&Value>,
    hold_probe: Option<seams::HoldVerdict>,
) -> (i32, Value, Vec<String>) {
    let pr_json = match read_pr_routes(probe, cwd, slug, pr, known_pulls) {
        Ok(pr_json) => pr_json,
        Err(reason) => return compose::error_payload(&pr.to_string(), &reason),
    };
    let pj: de::ProjectionTail = parse(&pr_json);
    let rollup = pj
        .statusCheckRollup
        .as_ref()
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let generic_rollup = generic_ci_rollup(&rollup);
    let (verdict, _code, counts) = verdict_for(&generic_rollup);
    let green = verdict == "green";
    let head_sha = pj.headRefOid.as_deref().unwrap_or("").to_string();
    let is_terminal = matches!(
        pj.state.as_deref().unwrap_or("").to_uppercase().as_str(),
        "MERGED" | "CLOSED"
    );
    let latest_rows: Vec<Value> =
        crate::check_supersession::latest_per_name(&Value::Array(generic_rollup.clone()))
            .as_array()
            .cloned()
            .unwrap_or_default();

    // A job id is minted per attempt, so a known id is the same completed job.
    let prior_payload = prior.unwrap_or(&Value::Null);
    let mut known: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(failures) = parse::<de::PriorTail>(prior_payload)
        .failures
        .as_ref()
        .and_then(Value::as_array)
    {
        for f in failures {
            if let Some(id) = parse::<de::JobIdTail>(f).job_id {
                known.insert(id, f.clone());
            }
        }
    }

    // Only SETTLED fails: a CANCELLED or STALE latest run is a taken-away
    // run, not a concluded failure - its instruction is already the "push
    // again or rerun" note, and a detail entry would read as a diagnosed
    // defect that does not exist.
    let failures: Value = if verdict == "red" {
        let failing: Vec<Value> = latest_rows
            .iter()
            .filter(|c| classify_check(c) == "fail" && has_settled_marker(c))
            .cloned()
            .collect();
        let slug_key = slug.replace('/', "--");
        Value::Array(collect_failures(probe, cwd, &slug_key, &failing, &known))
    } else {
        Value::Null
    };

    let foreign_checkout = cache::git_slug(cwd).is_some_and(|local| {
        !crate::backlog::pr_link::same_repo_slug(
            &local,
            slug,
            &crate::backlog::pr_link::repo_alias_map(Some(cwd)),
        )
    });
    // A terminal PR has no would-merge left: the review probes are live
    // reads a closed PR can still burn. Skip all of them; the report prints
    // the no-pending answers rather than `unknown`, because nothing was
    // failed, it was deliberately not asked.
    let (reviews_input, coverage, lane, hold, activity, hold_state) = if is_terminal
        || foreign_checkout
    {
        (
            json!({
                "optional_reviews": [],
                "optional_reviews_unresolved": 0,
                "optional_reviews_resolved_unchanged": 0,
            }),
            json!({
                "coverage": "not_asked",
                "reviewed_count": null,
                "self_attested_count": 0,
                "head_sha": null,
                "stale_verdicts": [],
                "note": "not asked: PR is terminal (merged or closed); this says nothing about coverage at merge time",
            }),
            false,
            Value::Null,
            json!({
                "blocker": "",
                "detail": "",
                "hold": null,
                "worktree": {
                    "probed": false,
                    "path": null,
                    "dirty": null,
                    "head": null,
                    "note": "not asked: PR is terminal",
                },
            }),
            None,
        )
    } else {
        let branch = pj.headRefName.as_deref().unwrap_or("");
        // The reviews read is the only probe that needs the gh transport. The
        // lane, coverage, hold and activity reads take the cwd alone, so they
        // run beside it: a cold read is a chain of one-second spawns, and the
        // chain is the cost.
        let inherited = crate::runtime::arm_pass::Pass::capture();
        let (reviews_input, (coverage, lane, hold_state), activity) = std::thread::scope(|scope| {
            let activity = scope.spawn(crate::runtime::arm_pass::inherit_work(|| {
                reviews::review_activity(cwd, branch, &head_sha)
            }));
            let local = scope.spawn(|| {
                let _pass = inherited
                    .clone()
                    .map(crate::runtime::arm_pass::Pass::inherit);
                let lane = reviews::review_lane(cwd, pr, Some(&head_sha));
                let coverage = reviews::read_review_coverage(cwd, pr, Some(&head_sha), lane, false);
                // The cache layer passes the probe it already ran for the key
                // material; a degraded path (no slug, no cache dir) probes here.
                let hold_state =
                    hold_probe.or_else(|| Some(seams::hold_verdict(cwd, pr, Some(&pr_json))));
                (coverage, lane, hold_state)
            });
            let reviews_input = reviews::optional_reviews(probe, cwd, pr, slug);
            let local = local.join().unwrap_or_else(|_| {
                (
                    reviews::coverage_unknown(),
                    true,
                    Some(seams::HoldVerdict::Unreadable),
                )
            });
            // A null activity reads as a probed clear, so a panic goes on.
            let activity = activity
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            (reviews_input, local, activity)
        });
        let hold = match hold_state.as_ref() {
            Some(seams::HoldVerdict::Held(reason)) => json!(reason),
            _ => Value::Null,
        };
        (reviews_input, coverage, lane, hold, activity, hold_state)
    };

    // GitHub's mergeStateStatus as named ready blockers; unasked on a
    // terminal PR and null mergeStateStatus.
    let github_merge = if foreign_checkout {
        Value::Null
    } else {
        github_merge_fact(cwd, pr, &verdict, &rollup, &pj, is_terminal)
    };

    // The unmeasured read: a head whose Actions runs listing names
    // no completed run is unmeasured, never green. PR 82 merged ready with
    // all 7 head runs queued; the rollup held only fno's own passing
    // statuses, so the verdict read unknown and unknown added no blocker.
    // The fact rides the receipt ask (the walk warns on it under
    // require_checks) and the compose inputs (the note names the way out).
    // Terminal PRs have no would-merge left: a merged PR's queued runs say
    // nothing.
    let ci_unmeasured: Option<String> = if is_terminal {
        None
    } else {
        crate::pr_status_facts::ci_unmeasured_reason(
            pr_json.pointer("/workflowRuns").unwrap_or(&Value::Null),
            &head_sha,
        )
    };
    // A cancelled or timed-out latest run has a branch-history story: which
    // run, which attempt, what the re-run shows.
    let mut branch_history = Value::Null;
    if verdict == "red"
        && !is_terminal
        && !foreign_checkout
        && latest_rows
            .iter()
            .any(|c| matches!(alt_conclusion(c).as_str(), "CANCELLED" | "TIMED_OUT"))
    {
        let op_payload = json!({
            "op": "status-branch-history",
            "cwd": cwd.to_string_lossy(),
            "branch": pj.headRefName.as_deref().unwrap_or(""),
            "rollup": generic_rollup,
            "workflow_runs": pj.workflowRuns.clone().unwrap_or(json!([])),
            "prior": parse::<de::PriorTail>(prior_payload)
                .branch_history
                .clone()
                .unwrap_or(Value::Null),
        });
        let out = crate::pr_status_facts::run_op("status-branch-history", &op_payload);
        if let Ok(parsed) = serde_json::from_str::<Value>(&out) {
            let has_line = parse::<de::LineTail>(&parsed)
                .line
                .as_deref()
                .map(|l| !l.is_empty())
                .unwrap_or(false);
            if has_line {
                branch_history = parsed;
            }
        }
    }

    // Rerun recovery rides green reads of live PRs (fail-open); a prior
    // green at the same head with the same check total replays instead of
    // re-probing.
    let rerun: Option<Value> = if green && !is_terminal {
        let prior_view = parse::<de::PriorTail>(prior_payload);
        let prior_green = prior_view.verdict.as_deref() == Some("green")
            && prior_view.head.as_ref() == Some(&json!(head_sha))
            && prior_view.rerun_recovered.is_some()
            && prior_payload
                .pointer("/checks/total")
                .and_then(Value::as_i64)
                == parse::<de::CountsTail>(&counts).total;
        if prior_green {
            Some(json!({
                "recovered": prior_view.rerun_recovered.as_ref().and_then(Value::as_bool).unwrap_or(false),
                "failed": prior_view.recovered_failures.clone().unwrap_or(json!([])),
            }))
        } else {
            let runs = pj
                .workflowRuns
                .as_ref()
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Some(seams::rerun_recovery(
                probe,
                cwd,
                slug,
                &head_sha,
                Some(&runs),
                None,
            ))
        }
    } else {
        None
    };

    // ONE merge decision: the probes this read already paid for ride the
    // ask, so the owner never spawns a second status read.
    let reviews_unresolved = parse::<de::ReviewsTail>(&reviews_input)
        .optional_reviews_unresolved
        .clone()
        .unwrap_or(Value::Null);
    let rerun_recovered_fact: Value = match &rerun {
        Some(r) => json!(parse::<de::RecoveredTail>(r).recovered.unwrap_or(false)),
        None => Value::Null,
    };
    let mut receipt_ask = json!({
        "cwd": cwd.to_string_lossy(),
        "pr": pr,
        "effect": "preview",
        "verdict": verdict,
        "counts": counts,
        "rerun_recovered": rerun_recovered_fact,
        "optional_reviews_unresolved": reviews_unresolved,
        "github_blockers": parse::<de::GithubMergeTail>(&github_merge)
            .blockers
            .as_ref()
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        "covered_head": head_sha,
    });
    // The gate row this read already has rides the ask, so the walk never
    // answers pending or red from a stale absence: present object = a row,
    // null = no row at this head. This is the seam the hole ran through: the
    // composer had the PENDING fact and never handed it to the decision. A
    // projection with no rollup key omits the key entirely, so the walk's
    // tri-state probes instead of asserting a no-row from a payload that
    // never said one.
    if let Some(rollup) = pj.statusCheckRollup.as_ref().and_then(Value::as_array) {
        receipt_ask["evals_gate"] = evals_gate_fact(rollup).unwrap_or(Value::Null);
    }
    // This read already paid the hold-check probe above; the preview reuses
    // the answer instead of spawning the command a second time. The key is
    // present only on a clean probe: a crashed or unasked probe must let the
    // walk's own fail-closed probe run.
    if let Some(seams::HoldVerdict::Clear | seams::HoldVerdict::Held(_)) = hold_state.as_ref() {
        receipt_ask["dispatch_hold_reason"] = hold.clone();
    }
    // The unmeasured fact rides the ask too: the walk warns on it under
    // require_checks, so the read names the fact the merge decision sees.
    if let Some(reason) = &ci_unmeasured {
        if let Some(map) = receipt_ask.as_object_mut() {
            map.insert("ci_unmeasured".into(), json!(reason));
        }
    }
    // The read's own PR projection rides the ask: the walk parses facts from
    // it instead of spawning `fno do pr info`. An old cache row without the
    // new fields simply omits the key and the walk spawns as before.
    let facts_ridable = pj
        .html_url
        .as_ref()
        .and_then(Value::as_str)
        .map(|s| !s.is_empty())
        .unwrap_or(false)
        && pj.body.as_ref().map(Value::is_string).unwrap_or(false);
    if facts_ridable {
        receipt_ask["facts"] = pr_json.clone();
    }
    // The review-activity probe this read already ran answers the walk's
    // review-hold question: same registry, same verdict words. A probed clear
    // rides as null; the terminal not-asked shape stays absent, so the walk
    // keeps its own probe there (it returns before holds anyway).
    if !is_terminal {
        let av: de::ActivityTail = parse(&activity);
        let blocker = av.blocker.as_deref().unwrap_or("");
        let detail = av.detail.as_deref().unwrap_or("");
        receipt_ask["review_hold_reason"] = if blocker.is_empty() {
            Value::Null
        } else if detail.is_empty() {
            json!(blocker)
        } else {
            json!(format!("{blocker}: {detail}"))
        };
    }
    // The grant's execution state waits on nothing the preview answers, and
    // it reads the manifest of every worktree, so it runs beside it.
    let (mut receipt, merge_execution) = std::thread::scope(|scope| {
        let execution = (!is_terminal && !foreign_checkout).then(|| {
            scope.spawn(crate::runtime::arm_pass::inherit_work(|| {
                seams::merge_execution(cwd, pr)
            }))
        });
        let receipt = if foreign_checkout {
            json!({"outcome": "blocked", "blockers": [{"code": "foreign_checkout", "class": "unknown", "detail": format!("local gates not asked: checkout {:?}, PR repo {slug}", cache::git_slug(cwd))}]})
        } else {
            crate::authorized_merge::preview_receipt_payload(&receipt_ask)
        };
        let execution = execution.map_or(Value::Null, |execution| {
            execution
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
        (receipt, execution)
    });
    let rv = parse::<de::ReceiptTail>(&receipt);
    if !rv.blockers.as_ref().map(Value::is_array).unwrap_or(false) {
        receipt["blockers"] = json!([{
            "code": "merge_decision_unknown",
            "class": "unknown",
            "detail": rv
                .detail
                .as_deref()
                .unwrap_or("authorized-merge receipt unreadable"),
        }]);
    }

    // The infra-kill receipt: only a cancelled-only take-away spends the
    // status-page read, and an unreachable page leaves the field out.
    let mut ci_tier_keeper = Value::Null;
    let platform_incident = if !is_terminal {
        let rollup = pj
            .statusCheckRollup
            .as_ref()
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if cancelled_only(&generic_ci_rollup(&rollup)) {
            // The cancelled-only shape is the tier story: a live keeper
            // reruns the taken-away runs, an absent one strands the head
            // red forever, so the remedy flips from hold to rerun.
            if !head_sha.is_empty() {
                ci_tier_keeper = crate::ci_tier::stranded_fact(cwd, slug, &head_sha);
            }
            seams::platform_incident()
        } else {
            Value::Null
        }
    } else {
        Value::Null
    };

    // The base name outlives the move below: the green memo write reads it
    // after `pr_json` has gone into the compose inputs.
    let base_ref_name = pj
        .baseRefName
        .as_ref()
        .and_then(Value::as_str)
        .unwrap_or("main")
        .to_string();
    // The head's newest run id and latest run start: settled cache rows
    // record them so their serve can bust when a same-head re-fire (a body
    // edit) mints a newer run, or a re-run restarts an older one, which the
    // key material never sees.
    let runs_fingerprint = runs_fingerprint::from_projection(
        pj.workflowRuns.as_ref().unwrap_or(&Value::Null),
        pj.statusCheckRollup.as_ref(),
    )
    .map(|f| serde_json::to_value(&f).unwrap_or(Value::Null))
    .unwrap_or(Value::Null);
    let inputs = compose::ComposeInputs {
        pr: pr.to_string(),
        pr_json,
        rerun_recovery: rerun.unwrap_or(Value::Null),
        branch_history,
        optional_reviews: reviews_input,
        coverage_row: coverage,
        hold_reason: hold,
        review_activity: activity,
        receipt,
        github_merge_blockers: github_merge,
        merge_authority: if foreign_checkout {
            Value::Null
        } else {
            seams::merge_authority(cwd)
        },
        merge_execution,
        failures,
        review_lane: lane,
        platform_incident,
        ci_tier_keeper,
        ci_unmeasured: json!(ci_unmeasured),
        runs_fingerprint,
    };
    let (code, mut payload, stderr) = compose::compose_payload(&inputs);
    if let Some(payload) = payload.as_object_mut().filter(|_| foreign_checkout) {
        payload.insert("ready".into(), json!(false));
        payload.insert("ready_blockers".into(), json!(["foreign_checkout"]));
        payload.insert("review_coverage".into(), json!({"coverage": "not_asked", "note": format!("checkout {:?}, PR repo {slug}", cache::git_slug(cwd))}));
        payload.insert(
            "review_activity".into(),
            json!({"worktree": {"probed": false, "note": "not asked: foreign_checkout"}}),
        );
    }

    // A green verdict at a head is a GitHub fact that never changes once
    // read: memo it so a later main-merge-only head move can carry it
    // (green_carry). A red or pending read writes nothing, and so does a
    // head whose code identity does not resolve - the carry only rides rows
    // with a recorded base and patch hash.
    if green && !is_terminal && !foreign_checkout && !head_sha.is_empty() {
        let base = base_ref_name.as_str();
        if let Some(identity) = crate::review_freshness::pr_code_diff_identity(
            "git",
            cwd,
            &crate::green_carry::qualified_base(base),
            &head_sha,
        ) {
            let prefix = crate::pr_status::memo::memo_prefix(slug, pr);
            let compose_view: de::ComposeTail = parse(&payload);
            let row = serde_json::json!({
                "ts": now_ms(),
                "base": base,
                "patch_hash": identity.hash,
                "optional_unresolved": compose_view.optional_reviews_unresolved.clone().unwrap_or(Value::Null),
                "rerun_recovered": compose_view.rerun_recovered.clone().unwrap_or(Value::Null),
                "rerun_failures": compose_view.recovered_failures.clone().unwrap_or(Value::Null),
            });
            crate::pr_status::memo::write(
                cwd,
                crate::pr_status::memo::GREEN_VERDICT,
                &format!("{prefix}{head_sha}"),
                &row,
                Some(&prefix),
            );
        }
    }
    (code, payload, stderr)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Serializes tests that point the process-global FNO_PR_STATUS_CACHE_DIR
/// env override at their own tempdir: cargo runs tests in parallel threads.
#[cfg(test)]
pub(crate) fn cache_env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
        std::sync::LazyLock::new(crate::claims::test_env_lock);
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

/// The `status-ci` door op: `read_pr`'s rollup mapped to the
/// name/state/bucket/startedAt/workflow rows the internal gh adapter and the
/// verify precondition read (`_internal_gh._checks`,
/// `_verify._failing_required`). `drop_coverage` removes the review-coverage
/// projections, the same rows the merge command's covered path ignores.
pub(crate) fn status_ci(payload: &Value) -> (i32, String, String) {
    let scv: de::StatusCiTail = parse(payload);
    let cwd_str = scv.cwd.as_deref().unwrap_or("");
    let pr = match lists::operand_pr_number(payload, Path::new(cwd_str), "fno do pr status") {
        Ok(pr) => pr,
        Err(reason) => {
            return (1, String::new(), format!("{}\n", reason.text));
        }
    };
    let drop_coverage = scv.drop_coverage.unwrap_or(false);
    let cwd = Path::new(cwd_str);
    // The payload's repo (the adapter parsed it off `--repo`) outranks the
    // ambient origin: a caller that pinned the repository must never be
    // answered from the checkout's own same-number PR.
    let Some(slug) = payload
        .pointer("/repo")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| cache::git_slug(cwd))
    else {
        return (
            1,
            String::new(),
            "status-ci: cannot resolve the repo slug\n".into(),
        );
    };
    let probe = cache::CountingProbe {
        inner: crate::pr_status_facts::RealGhProbe,
        calls: std::sync::atomic::AtomicUsize::new(0),
    };
    match status_ci_rows(&probe, cwd, &slug, pr, drop_coverage) {
        Err(reason) => (1, String::new(), format!("status-ci: {}\n", reason.text)),
        Ok(rows) => (
            0,
            format!("{}\n", serde_json::to_string(&rows).unwrap_or_default()),
            String::new(),
        ),
    }
}

/// The `status-ci` row mapping over one `read_pr`: name/state/bucket/
/// startedAt/workflow, the rows the internal gh adapter and the verify
/// precondition read.
pub(crate) fn status_ci_rows<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    slug: &str,
    pr: u64,
    drop_coverage: bool,
) -> Result<Vec<Value>, RestReason> {
    let pr_json = read_pr_routes(probe, cwd, slug, pr, None)?;
    let pj: de::ProjectionTail = parse(&pr_json);
    let rollup = pj
        .statusCheckRollup
        .as_ref()
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rollup = if drop_coverage {
        generic_ci_rollup(&rollup)
    } else {
        rollup
    };
    Ok(rollup
        .iter()
        .map(|check| {
            let raw = {
                let c = s_str(check, "conclusion");
                if c.is_empty() {
                    s_str(check, "state")
                } else {
                    c
                }
            };
            let bucket = match raw.to_uppercase().as_str() {
                "CANCELLED" => "cancel",
                "SKIPPED" | "NEUTRAL" => "skipping",
                _ => classify_check(check),
            };
            let name = {
                let n = s_str(check, "name");
                if n.is_empty() {
                    s_str(check, "context")
                } else {
                    n
                }
            };
            let started = {
                let st = s_str(check, "startedAt");
                if st.is_empty() {
                    s_str(check, "createdAt")
                } else {
                    st
                }
            };
            json!({
                "name": name,
                "state": raw,
                "bucket": bucket,
                "startedAt": started,
                "workflow": "",
            })
        })
        .collect())
}

pub(crate) mod cache;
pub(crate) mod compose;
pub(crate) mod gh_run;
pub(crate) mod lists;
pub(crate) mod logs;
pub(crate) mod memo;
pub(crate) mod reviews;
pub(crate) mod runs_fingerprint;
pub(crate) mod seams;
#[cfg(test)]
mod tests;
pub(crate) mod wait;
// The two client.rs's main execs through: the `gh` / `gh-adapter` transport
// arms, and the pr namespace dispatcher.
pub mod adapter;
pub mod proxy;
pub mod quota;

fn github_merge_fact(
    cwd: &Path,
    pr: u64,
    verdict: &str,
    rollup: &[Value],
    pj: &de::ProjectionTail,
    is_terminal: bool,
) -> Value {
    if is_terminal
        || pj
            .mergeStateStatus
            .as_ref()
            .map(Value::is_null)
            .unwrap_or(true)
    {
        Value::Null
    } else {
        let op_payload = json!({
            "op": "status-merge-blocker",
            "cwd": cwd.to_string_lossy(),
            "pr": pr,
            "ci_verdict": verdict,
            "mergeStateStatus": pj.mergeStateStatus.clone().unwrap_or(Value::Null),
            "baseRefName": pj.baseRefName.clone().unwrap_or(Value::Null),
            "mergeable": pj.mergeable.clone().unwrap_or(Value::Null),
            "pull_head_stale": pj.pull_head_stale.clone().unwrap_or(Value::Null),
            "rollup": rollup,
        });
        let out = crate::pr_status_facts::run_op("status-merge-blocker", &op_payload);
        serde_json::from_str(&out).unwrap_or_else(
            |e| json!({"blockers": ["github_merge_state_unknown"], "source": e.to_string()}),
        )
    }
}

/// The live CI facts used by the merge door, without a status preview or cache write.
pub(crate) fn merge_checks_payload<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    slug: &str,
    pr: u64,
) -> Result<(String, Value), RestReason> {
    let projection = read_pr_routes(probe, cwd, slug, pr, None)?;
    let pj: de::ProjectionTail = parse(&projection);
    let rollup = pj
        .statusCheckRollup
        .as_ref()
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (verdict, _, counts) = verdict_for(&generic_ci_rollup(&rollup));
    let head = pj.headRefOid.as_deref().unwrap_or("").to_string();
    let terminal = matches!(pj.state.as_deref(), Some("MERGED" | "CLOSED"));
    let github = github_merge_fact(cwd, pr, &verdict, &rollup, &pj, terminal);
    let blockers = parse::<de::GithubMergeTail>(&github)
        .blockers
        .unwrap_or(json!([]));
    let reviews = if terminal {
        json!({"optional_reviews_unresolved": 0})
    } else {
        reviews::optional_reviews(probe, cwd, pr, slug)
    };
    let runs = pj
        .workflowRuns
        .as_ref()
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rerun = if verdict == "green" && !terminal {
        seams::rerun_recovery(probe, cwd, slug, &head, Some(&runs), None)
    } else {
        Value::Null
    };
    #[derive(serde::Deserialize, Default)]
    struct Recovery {
        recovered: Option<bool>,
        failed: Option<Vec<String>>,
    }
    let recovery: Recovery = parse(&rerun);
    Ok((
        head.clone(),
        json!({
            "verdict": verdict,
            "checks": counts,
            "ready_blockers": blockers,
            "github_merge_state": github,
            "optional_reviews_unresolved": parse::<de::ReviewsTail>(&reviews).optional_reviews_unresolved.unwrap_or(Value::Null),
            "rerun_recovered": recovery.recovered,
            "recovered_failures": recovery.failed,
            "evals_gate": evals_gate_fact(&rollup),
            "ci_unmeasured": if terminal { None } else { crate::pr_status_facts::ci_unmeasured_reason(pj.workflowRuns.as_ref().unwrap_or(&Value::Null), &head) },
        }),
    ))
}
