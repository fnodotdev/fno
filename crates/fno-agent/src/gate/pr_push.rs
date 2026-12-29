//! `fno-agent pr-push` -- the one guarded push: fetch, resolve the remote's
//! default branch (an unknown base refuses with one line), integrate that
//! base only when GitHub reports a reason (the PR reads dirty, or its base
//! requires an up-to-date branch), preflight, read the in-flight state, push
//! exactly once, print one receipt. Every push site in `skills/ship` calls
//! this through `fno do pr push`. A green, mergeable PR is never moved by a
//! routine refresh (ruling 2026-09-28: each merge-only commit restarts CI
//! and voids a head-scoped merge grant).
//!
//! The in-flight guard is heal's, promoted. heal used to hold a private copy
//! of the re-read-and-push decision; this module is now the shared push
//! layer, heal calls [`guarded_push`] instead, and heal.rs shrinks under the
//! file-budget ratchet. Exit codes are heal's, so one table covers both
//! commands:
//! `--pr <N>` selects the local worktree on that PR's head branch.
//!
//! * `0` pushed
//! * `1` preflight red (heal already uses 1 for escalations; the meanings
//!   are per-command, the numbers shared)
//! * `2` a run in flight on a not-yet-red head (nothing pushed)
//! * `3` a refusal the caller must fix (protected, dirty, conflict,
//!   remote-only commits)
//! * `4` a read error (fetch failed, branch read failed, status read
//!   failed, check read failed, compare failed, push failed)
//!
//! When the remote head's latest rows already carry a failure, a run still
//! testing it holds a CI slot the fix waits behind. User law 2026-10-09:
//! the command cancels that run (the Actions run endpoints, best-effort),
//! journals the cancellation like a `--force-ci-cancel` bypass, and pushes.
//! A head with no red row is never cancelled: an all-green or clean run
//! still refuses with exit 2 and gets to finish.
//!
//! The fold is a merge, never a rebase: a rebase rewrites the pushed
//! commits, so the compare leg could refuse the commits the fold itself
//! produced, and the forced push a rebase needs cancels CI on the old head
//! and voids a head-pinned attestation. A merge keeps the remote commits as
//! true ancestors of HEAD, so the push is a plain fast-forward.
//!
//! A branch the CALLER rebased is pushed with `--force-with-lease` pinned to
//! the exact remote sha this run fetched, and only after a patch-equivalence
//! check proves the remote branch holds no commit the branch lacks, so the
//! lease can never drop a commit another writer pushed. A merge commit on the
//! remote side counts only when its tree equals the automatic merge of its
//! parents: a merge carrying hand-resolved content is refused, never
//! leased over. The git pre-push hook is unaffected: it refuses protected
//! branches by destination, and this command refuses them before anything
//! moves.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::gate::preflight_line::{timeout_line, PREFLIGHT_READ};

thread_local! {
    static PUSH_RECEIPT_TARGET: std::cell::RefCell<Option<(PathBuf, String)>> = const { std::cell::RefCell::new(None) };
    static PUSH_RECEIPT_CWD: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static PUSH_ATTEMPTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn mark_push_started() {
    PUSH_ATTEMPTED.with(|attempted| attempted.set(true));
}

/// A `gh` read. Generous next to the stop gate's 30s because a paginated
/// check-runs read on a busy PR is slower than a single rollup read.
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// One `git push`. It runs the repo's pre-push hook, whose drift and rustc-read
/// gates measured 26s to 41s wall on a machine at load 9, so the gh-read bound
/// above cut a healthy first push off. A bound hit kills the push, and the
/// remote tip then decides whether it had already landed.
const PUSH_TIMEOUT: Duration = Duration::from_secs(300);

/// The ceiling `push_once` hands `run_labeled` for the push subprocess.
/// `push_deadline_limit` elsewhere only ever shrinks a step's own ceiling
/// toward what is left of the whole command's `--timeout`: with `remaining`
/// the raw figure, a caller-requested `--timeout` past [`PUSH_TIMEOUT`] can
/// raise this one step's own ceiling too, not just shrink it. `None` (no
/// active deadline, e.g. `sandbox/ops.rs`'s direct `guarded_push`) keeps the
/// measured floor unchanged.
fn effective_push_timeout(remaining: Option<Duration>) -> Duration {
    remaining.unwrap_or(PUSH_TIMEOUT)
}

/// A full preflight rehearsal. Opt-in policy makes this the push's gate, and
/// the repo's own doc prices the full rehearsal at 22 to 47 minutes.
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(3600);

/// One crate's `cargo fmt --check`. It takes seconds, so a hung one is killed
/// here and does not hold the whole push deadline.
const FMT_TIMEOUT: Duration = Duration::from_secs(300);

/// Branches the push command refuses to move, same set the rebase door
/// refuses to rebase.
const PROTECTED: [&str; 4] = ["main", "master", "develop", "dev"];

/// The push debounce window. One threshold, two enforcers: this command
/// and the git-protection hook (`hook/git_protection/git_gate.rs`).
pub(crate) const PUSH_DEBOUNCE_SECS: u64 = 120;

// ── shared push layer (moved here from heal.rs) ─────────────────────────────

/// A bounded external read with a caller label for the diagnostic. A plain
/// GitHub GET answers through curl; everything else spawns `bin`.
pub(crate) fn run_labeled(
    label: &str,
    bin: &str,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> Result<(bool, String, String), String> {
    if let Some(answer) = curl_read(bin, args, cwd, timeout) {
        return Ok(answer);
    }
    match crate::loopcheck::bounded_read(bin.as_ref(), args, cwd, label, timeout) {
        Ok(out) => Ok((
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr_tail).into_owned(),
        )),
        Err(err) => Err(
            crate::loopcheck::bounded_read_diagnostic(label, &err).replacen("loop-check: ", "", 1),
        ),
    }
}

/// A `gh api` read answered by [`crate::gate::gh_curl`], or None for the
/// caller's gh spawn. Only the bare `gh` name qualifies: a caller that names
/// another binary (a test's staged fake) always gets that binary.
pub(crate) fn curl_read(
    gh_bin: &str,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> Option<(bool, String, String)> {
    if gh_bin != "gh" || args.first() != Some(&"api") {
        return None;
    }
    let literal: Vec<String> = args.iter().map(|arg| literalize(cwd, arg)).collect();
    let literal: Vec<&str> = literal.iter().map(String::as_str).collect();
    crate::gate::gh_curl::get(cwd, &literal, timeout)
}

/// Process-wide memo of each cwd's resolved `owner/repo`, so a heal tick
/// that reads several PRs from one root pays `git remote get-url` once.
/// `None` means resolution was tried and failed - a stable negative, not a
/// retry target, since a dead origin remote does not start working mid-run.
static SLUG_CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<String>>>> = OnceLock::new();

fn resolved_slug(cwd: &Path) -> Option<String> {
    let cache = SLUG_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap();
    if let Some(cached) = guard.get(cwd) {
        return cached.clone();
    }
    let slug = crate::pr_list::origin_slug(cwd, None).ok();
    guard.insert(cwd.to_path_buf(), slug.clone());
    slug
}

/// Swap gh's own `{owner}`/`{repo}` template for this cwd's literal origin
/// slug, so the resulting path carries no `{` and can qualify for
/// `gh_etag::eligible`. An unresolvable origin leaves `path` unchanged -
/// today's behavior, where gh substitutes the placeholder itself.
pub(crate) fn literalize(cwd: &Path, path: &str) -> String {
    if !path.contains('{') {
        return path.to_string();
    }
    match resolved_slug(cwd) {
        Some(slug) => match slug.split_once('/') {
            Some((owner, repo)) => path.replace("{owner}", owner).replace("{repo}", repo),
            None => path.to_string(),
        },
        None => path.to_string(),
    }
}

/// The literalized path's door key, when it qualifies for `gh_etag`'s
/// conditional-GET door - shared by [`gh_api`]'s single-page branch and
/// [`gh_api_pages_conditional`], so a future change to what qualifies has
/// one call site to update instead of two silently drifting apart.
fn door_path(cwd: &Path, path: &str) -> Option<String> {
    let literal = literalize(cwd, path);
    let eligibility_args = ["api".to_string(), literal];
    crate::gh_etag::eligible(&eligibility_args).map(str::to_string)
}

/// `extra` declares a mutation: a method override or a form/body field.
/// A write never retries - a 5xx on a mutation may have taken effect
/// server-side, and replaying it could double the write.
fn is_write(extra: &[&str]) -> bool {
    extra.iter().any(|flag| {
        matches!(
            *flag,
            "-X" | "-f" | "--field" | "-F" | "--raw-field" | "--input"
        )
    })
}

/// `gh api` against the current repo. `{owner}` unexpanded: gh resolves
/// owner/repo from the checkout. `--allow-escape-sequences` with a retry
/// without it covers an older gh, exactly as heal's twin did. A plain
/// single-page read (`extra` empty) first tries the literal slug against
/// `gh_etag`'s conditional-GET door: an unchanged resource then costs no
/// fresh core point. A path the door rejects, or an unresolvable origin,
/// falls straight through to the unconditional read below, unchanged.
///
/// A read (anything [`is_write`] rejects) retries while GitHub itself is
/// failing: [`crate::gate::gh_retry::retried_read`] drives the attempts and the
/// last attempt's error comes back verbatim, so no caller's message
/// changes shape. A door probe GitHub itself fails falls through to the
/// plain read within the same attempt - the plain network read stays the
/// truth, the gh_cache.rs rule.
pub(crate) fn gh_api(
    gh_bin: &str,
    cwd: &Path,
    path: &str,
    extra: &[&str],
) -> Result<String, String> {
    let once = |extra: &[&str]| {
        if extra.is_empty() {
            if let Some(door_path) = door_path(cwd, path) {
                let (ok, body, err) =
                    crate::gh_etag::conditional_api_get(cwd, &door_path, |args| {
                        let (ok, out, err) =
                            run_labeled("pr-push", gh_bin, args, cwd, READ_TIMEOUT)?;
                        Ok((ok, out.into_bytes(), err))
                    })?;
                if ok {
                    return Ok(body);
                }
                let refused = format!("gh api {path} failed: {}", err.trim());
                if !crate::gate::gh_retry::transient(&refused) {
                    return Err(refused);
                }
            }
        }
        let mut args: Vec<&str> = vec!["api", "--allow-escape-sequences", path];
        args.extend_from_slice(extra);
        let (ok, out, err) = run_labeled("pr-push", gh_bin, &args, cwd, READ_TIMEOUT)?;
        if ok {
            return Ok(out);
        }
        if err.to_lowercase().contains("unknown flag") {
            let mut plain: Vec<&str> = vec!["api", path];
            plain.extend_from_slice(extra);
            let (ok, out, err) = run_labeled("pr-push", gh_bin, &plain, cwd, READ_TIMEOUT)?;
            if ok {
                return Ok(out);
            }
            return Err(format!("gh api {path} failed: {}", err.trim()));
        }
        Err(format!("gh api {path} failed: {}", err.trim()))
    };
    if is_write(extra) {
        return once(extra);
    }
    let sleep = &mut |secs: u64| {
        let delay = crate::bounded_cmd::push_deadline_limit(
            Duration::from_secs(secs),
            "GitHub retry backoff",
        );
        let _step = crate::bounded_cmd::push_step("GitHub retry backoff".as_ref(), []);
        std::thread::sleep(delay);
    };
    crate::gate::gh_retry::retried_read(
        crate::gate::gh_retry::READ_ATTEMPTS,
        crate::gate::gh_retry::READ_BACKOFF_S,
        sleep,
        || once(extra),
        |err| crate::gate::gh_retry::transient(err),
    )
}

/// Read a paginated `gh api` endpoint as one JSON array of PAGES (`--slurp`;
/// `--paginate` alone concatenates page bodies with no parseable boundary).
pub(crate) fn gh_api_pages(gh_bin: &str, cwd: &Path, path: &str) -> Result<Vec<Value>, String> {
    let raw = gh_api(gh_bin, cwd, path, &["--paginate", "--slurp"])?;
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Array(pages)) => Ok(pages),
        Ok(other) => Ok(vec![other]),
        Err(e) => Err(format!("gh api {path} returned unparseable pages: {e}")),
    }
}

/// Like [`gh_api_pages`], but an unchanged resource skips the whole
/// re-fetch: page 1 goes out through `gh_etag`'s conditional-GET door
/// (`conditional_paginated_get`), and a 304 there replays the FULL cached
/// page vector rather than paying every page again. An ineligible path
/// (a `{owner}`/`{repo}` placeholder the slug could not resolve, a write,
/// a `page=` past 1) falls straight through to [`gh_api_pages`], unchanged.
pub(crate) fn gh_api_pages_conditional(
    gh_bin: &str,
    cwd: &Path,
    path: &str,
) -> Result<Vec<Value>, String> {
    let Some(door_path) = door_path(cwd, path) else {
        return gh_api_pages(gh_bin, cwd, path);
    };
    let fetch_all = || -> Result<String, String> {
        let pages = gh_api_pages(gh_bin, cwd, path)?;
        serde_json::to_string(&Value::Array(pages))
            .map_err(|e| format!("gh api {path} pages unserializable: {e}"))
    };
    let spawn = |args: &[&str]| -> Result<(bool, Vec<u8>, String), String> {
        let (ok, out, err) = run_labeled("pr-push", gh_bin, args, cwd, READ_TIMEOUT)?;
        Ok((ok, out.into_bytes(), err))
    };
    let (ok, raw, err) =
        crate::gh_etag::conditional_paginated_get(cwd, &door_path, fetch_all, spawn)?;
    if !ok {
        let refused = format!("gh api {path} failed: {}", err.trim());
        if crate::gate::gh_retry::transient(&refused) {
            // GitHub itself failed the probe: the plain paginated read is
            // the truth, and it carries the retry through gh_api.
            return gh_api_pages(gh_bin, cwd, path);
        }
        return Err(refused);
    }
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Array(pages)) => Ok(pages),
        Ok(other) => Ok(vec![other]),
        Err(e) => Err(format!(
            "gh api {path} returned unparseable cached pages: {e}"
        )),
    }
}

/// The head's check runs plus StatusContexts, in the `bucket`/`link` shape
/// [`crate::check_supersession::latest_per_name`] speaks. REST: the shape
/// `gh pr checks` answers is GraphQL, so this read walks the REST endpoints
/// directly instead of paying the graphql bucket.
/// MAY BE EMPTY: a commit GitHub holds no checks for (never pushed, or not
/// yet registered) is a legitimate answer, not an error. Callers that need
/// the old fail-closed-on-empty shape use [`read_checks`].
pub(crate) fn read_checks_rows(gh_bin: &str, cwd: &Path, head: &str) -> Result<Vec<Value>, String> {
    let pages = gh_api_pages_conditional(
        gh_bin,
        cwd,
        &format!("repos/{{owner}}/{{repo}}/commits/{head}/check-runs"),
    )?;
    let runs = head_runs(gh_bin, cwd, head)?;
    // A new run of a workflow on the same head (a body edit, a re-trigger)
    // mints a new check suite, so the suite id cannot key supersession: the
    // old run's failure would stand beside the new run's row forever. The
    // workflow file keys it: two files can share a display name.
    let workflow_of = |suite: &Value| -> String {
        runs.iter()
            .find(|run| run.get("check_suite_id") == Some(suite))
            .and_then(|run| run.get("path").and_then(Value::as_str))
            .map(str::to_string)
            .unwrap_or_else(|| suite.to_string())
    };
    let slug = resolved_slug(cwd).unwrap_or_default();
    let mut rows: Vec<Value> = Vec::new();
    let mut raw: Vec<Value> = Vec::new();
    for page in pages {
        let Some(runs) = page.get("check_runs").and_then(|r| r.as_array()) else {
            continue;
        };
        for run in runs {
            raw.push(run.clone());
            let timeout = crate::pr_status_facts::run_timeout(cwd, &slug, run, |id| {
                let path = format!("repos/{{owner}}/{{repo}}/check-runs/{id}/annotations");
                let pages = gh_api_pages_conditional(gh_bin, cwd, &path).ok()?;
                Some(Value::Array(pages))
            });
            let mut row = json!({
                "name": run.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                "bucket": if timeout.is_some() { "fail" } else { rest_bucket(run) },
                "link": run.get("html_url").and_then(|v| v.as_str()).unwrap_or(""),
                "workflow": run
                    .pointer("/check_suite/id")
                    .map(workflow_of)
                    .unwrap_or_default(),
                "startedAt": run.get("started_at").and_then(|v| v.as_str()).unwrap_or(""),
                "completedAt": run.get("completed_at").and_then(|v| v.as_str()).unwrap_or(""),
            });
            if let Some(timeout) = timeout {
                row["timeout"] = json!(timeout);
            }
            rows.push(row);
        }
    }
    // A run that failed before minting a job owns no check run; the shared
    // rule adds its row so the failure cannot read green.
    rows.extend(zero_job_rows(gh_bin, cwd, &runs, &raw)?);
    // The check-runs endpoint returns ONLY check-runs. A commit StatusContext
    // lives on a different endpoint, and reading one without the other is a
    // false green; a failed read propagates, it never reads green.
    rows.extend(read_statuses(gh_bin, cwd, head)?);
    Ok(rows)
}

/// The head_sha-scoped Actions runs listing. A failed runs read is an
/// `Err`, like a failed check-runs read.
pub(crate) fn head_runs(gh_bin: &str, cwd: &Path, head: &str) -> Result<Vec<Value>, String> {
    let pages = gh_api_pages_conditional(
        gh_bin,
        cwd,
        &format!("repos/{{owner}}/{{repo}}/actions/runs?head_sha={head}&per_page=100"),
    )?;
    let mut runs: Vec<Value> = Vec::new();
    for page in pages {
        if let Some(list) = page.get("workflow_runs").and_then(|r| r.as_array()) {
            runs.extend(list.iter().cloned());
        }
    }
    Ok(runs)
}

/// The rows for the Actions runs that failed before minting a job:
/// the head's runs listing, the shared rule in
/// `pr_status_facts::zero_job_failures`, and this module's row shape.
pub(crate) fn zero_job_rows(
    gh_bin: &str,
    cwd: &Path,
    runs: &[Value],
    check_runs: &[Value],
) -> Result<Vec<Value>, String> {
    let jobs_total = |id: u64| -> Result<u64, String> {
        let raw = gh_api(
            gh_bin,
            cwd,
            &format!("repos/{{owner}}/{{repo}}/actions/runs/{id}/jobs?per_page=1"),
            &[],
        )?;
        serde_json::from_str::<Value>(&raw)
            .map_err(|e| format!("the jobs read for run {id} was unparseable: {e}"))?
            .get("total_count")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("the jobs read for run {id} carried no total_count"))
    };
    let found = crate::pr_status_facts::zero_job_failures(runs, check_runs, &jobs_total)?;
    Ok(found
        .iter()
        .map(|r| {
            json!({
                "name": r.path,
                "bucket": "fail",
                "link": r.url,
                "workflow": r.path,
                "startedAt": r.created_at,
                "completedAt": "",
            })
        })
        .collect())
}

/// The commit's StatusContexts, in the same row shape as the check-runs. A
/// failed read is an `Err`: a legacy status the read could not fetch must
/// never read as an absent-and-green one.
fn read_statuses(gh_bin: &str, cwd: &Path, head: &str) -> Result<Vec<Value>, String> {
    let raw = gh_api(
        gh_bin,
        cwd,
        &format!("repos/{{owner}}/{{repo}}/commits/{head}/status"),
        &[],
    )?;
    let v: Value =
        serde_json::from_str(&raw).map_err(|e| format!("the status read was unparseable: {e}"))?;
    let rows = v
        .get("statuses")
        .and_then(|s| s.as_array())
        .ok_or_else(|| "the status read carried malformed statuses".to_string())?;
    Ok(rows.iter()
        .map(|st| json!({
            "name": st.get("context").and_then(|v| v.as_str()).unwrap_or(""),
            "bucket": match st.get("state").and_then(|v| v.as_str()).unwrap_or("").to_lowercase().as_str() {
                "success" => "pass",
                "pending" => "pending",
                _ => "fail",
            },
            "link": st.get("target_url").and_then(|v| v.as_str()).unwrap_or(""),
            "workflow": "",
            "startedAt": st.get("created_at").and_then(|v| v.as_str()).unwrap_or(""),
            "completedAt": st.get("updated_at").and_then(|v| v.as_str()).unwrap_or(""),
        }))
        .collect())
}

/// A REST check-run's `status`/`conclusion` folded to the bucket vocabulary.
/// An unrecognized conclusion buckets `fail` rather than `pass`: a bucket
/// this crate does not understand must never read green.
pub(crate) fn rest_bucket(run: &Value) -> &'static str {
    let status = run
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    if status != "completed" {
        return "pending";
    }
    match run
        .get("conclusion")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "success" => "pass",
        "skipped" | "neutral" => "skipping",
        "cancelled" => "cancel",
        _ => "fail",
    }
}

/// heal's caller shape: empty reads fail closed, because to heal a PR whose
/// checks are absent is indistinguishable from an unreadable one.
pub(crate) fn read_checks(gh_bin: &str, cwd: &Path, head: &str) -> Result<Value, String> {
    let rows = read_checks_rows(gh_bin, cwd, head)?;
    if rows.is_empty() {
        return Err("check-runs read named no checks".to_string());
    }
    Ok(Value::Array(rows))
}

/// True when any check is still running. Read AFTER a fix commit and before
/// the push: pushing over a run in flight cancels it, which is the exact
/// harm one session did seven times in one session.
pub(crate) fn any_pending(checks: &Value) -> bool {
    let deduped = crate::check_supersession::latest_per_name(checks);
    deduped
        .as_array()
        .map(|rows| {
            rows.iter().any(|row| {
                !matches!(
                    row.get("bucket")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_lowercase()
                        .as_str(),
                    "pass" | "fail" | "skipping" | "cancel"
                )
            })
        })
        .unwrap_or(false)
}

/// The job id out of a check's `link`
/// (`.../actions/runs/<run>/job/<job>`). Mirrors `_JOB_URL` in
/// `cli/src/fno/pr/_logs.py`; a check with no job link (a commit
/// StatusContext) has no log to read and answers `None`.
pub(crate) fn job_id(link: &str) -> Option<String> {
    let re = regex::Regex::new(r"^https?://[^/]+/[^/]+/[^/]+/actions/runs/\d+/job/(\d+)")
        .expect("static regex");
    re.captures(link).map(|c| c[1].to_string())
}

/// The distinct Actions run ids behind `rows`, sorted.
pub(crate) fn pending_run_ids(rows: &[&Value]) -> Vec<u64> {
    let mut runs: Vec<u64> = rows
        .iter()
        .filter_map(|row| run_id(row.get("link").and_then(|v| v.as_str()).unwrap_or("")))
        .collect();
    runs.sort_unstable();
    runs.dedup();
    runs
}

/// The ids of the head's runs a person started by hand (`workflow_dispatch`).
/// A red elsewhere on the head never cancels them: they have no part in the
/// PR's verdict, and a release build lost to a red PR run starts over. A
/// superseded `pull_request` run still goes.
pub(crate) fn dispatch_run_ids(listing: &[Value]) -> Vec<u64> {
    listing
        .iter()
        .map(crate::lenient_de::parse::<crate::pr_status::de::RunEvent>)
        .filter(|run| run.event.as_deref() == Some("workflow_dispatch"))
        .map(|run| run.id)
        .collect()
}

/// The Actions run id out of a check's `link`: the cancel endpoint speaks
/// runs, not jobs.
pub(crate) fn run_id(link: &str) -> Option<u64> {
    let re =
        regex::Regex::new(r"^https?://[^/]+/[^/]+/[^/]+/actions/runs/(\d+)").expect("static regex");
    re.captures(link)?.get(1)?.as_str().parse().ok()
}

// ── the guarded push ────────────────────────────────────────────────────────

/// One bounded git read for the remote compare. `ok=false` means git ran
/// and reported failure, not that the read could not happen. A read that
/// could not happen (timeout, spawn failure) carries its real diagnostic,
/// so a slow queue never reads as a broken compare.
fn read_remote(git_bin: &str, cwd: &Path, args: &[&str]) -> (bool, String, String) {
    match run_labeled("pr-push", git_bin, args, cwd, READ_TIMEOUT) {
        Ok(triple) => triple,
        Err(diagnostic) => (false, String::new(), diagnostic),
    }
}

/// The exit-4 refusal for a remote that cannot be compared; nothing pushed.
fn compare_fail(remote_ref: &str, err: &str) -> i32 {
    let err = if err.trim().is_empty() {
        "compare read failed".to_string()
    } else {
        err.to_string()
    };
    eprintln!("pr-push: could not compare with {remote_ref} ({err}); nothing pushed");
    4
}

/// The exit-4 refusal for a status read that failed; nothing pushed.
fn status_fail(err: &str) -> i32 {
    let err = if err.trim().is_empty() {
        "git status exited nonzero".to_string()
    } else {
        err.trim().to_string()
    };
    eprintln!("pr-push: git status failed ({err}); nothing pushed");
    4
}

/// The reason a branch read failed: the trimmed git stderr, or the
/// fallback when git answered nothing. One owner, so the exit-4 guard
/// and the Unreadable outcome never drift apart in the reason they
/// report for the same failed read.
fn branch_read_why(err: &str) -> String {
    if err.trim().is_empty() {
        "git branch exited nonzero".to_string()
    } else {
        err.trim().to_string()
    }
}

/// The exit-4 refusal for a branch read that failed; nothing pushed. The
/// protected-branch check needs the branch name, so an unread name never
/// reads as a pushable one.
fn branch_fail(err: &str) -> i32 {
    let err = branch_read_why(err);
    eprintln!("pr-push: git branch read failed ({err}); nothing pushed");
    4
}

/// The exit-3 refusal: the remote branch holds something this push would
/// drop, and `detail` names it. The text must not contain `not safely
/// mergeable`, which heal's conflict parser keys on.
fn remote_only_refusal(remote_ref: &str, branch: &str, detail: &str) -> i32 {
    eprintln!(
        "pr-push: {remote_ref} carries commits this branch lacks: {detail}. \
         Integrate them with git pull --no-rebase origin {branch}, then re-run \
         the push. Nothing pushed."
    );
    3
}

/// Whether an open PR has `name` as its head branch. A row whose `head.ref`
/// names another branch is not a match, so a read that ignored the filter
/// cannot bind the push to the wrong PR.
fn open_pr_has_head(gh_bin: &str, cwd: &Path, name: &str) -> Result<bool, String> {
    let raw = gh_api(
        gh_bin,
        cwd,
        &format!(
            "repos/{{owner}}/{{repo}}/pulls?state=open&head={{owner}}:{}",
            crate::claims::encode_key(name)
        ),
        &[],
    )?;
    let prs: Value = serde_json::from_str(&raw).map_err(|e| format!("unparseable PR list: {e}"))?;
    Ok(prs.as_array().is_some_and(|rows| {
        rows.iter().any(|pr| {
            pr.pointer("/head/ref")
                .and_then(Value::as_str)
                .is_none_or(|head| head == name)
        })
    }))
}

/// The origin branch a push of `branch` lands on. A worktree branch can
/// track a PR head under another name; pushing `HEAD:<branch>` then makes a
/// stray remote branch and leaves the PR head where it was. The upstream
/// wins when an open PR has it as head. A protected upstream (a branch born
/// off the default branch) or no upstream keeps the same name. The remote's
/// default branch is protected under any name; `base` is that name when the
/// caller has it, and `None` asks origin for it. Err carries the exit code
/// and the refusal line: 3 when no open PR names either branch, 4 when the
/// default-branch read or the PR read fails.
pub(crate) fn push_target(
    git_bin: &str,
    gh_bin: &str,
    cwd: &Path,
    branch: &str,
    base: Option<&str>,
) -> Result<String, (i32, String)> {
    let upstream = run_labeled(
        "pr-push",
        git_bin,
        &["rev-parse", "--symbolic-full-name", "@{u}"],
        cwd,
        READ_TIMEOUT,
    )
    .ok()
    .filter(|(ok, _, _)| *ok)
    .and_then(|(_, out, _)| {
        out.trim()
            .strip_prefix("refs/remotes/origin/")
            .map(str::to_string)
    });
    let upstream = match upstream {
        Some(up) if up != branch && !PROTECTED.contains(&up.as_str()) => up,
        _ => return Ok(branch.to_string()),
    };
    let base = match base {
        Some(name) => name.to_string(),
        None => super::base_branch::resolve(git_bin, cwd)
            .map_err(|e| (4, format!("{e}; nothing pushed")))?,
    };
    if upstream == base {
        return Ok(branch.to_string());
    }
    for name in [upstream.as_str(), branch] {
        match open_pr_has_head(gh_bin, cwd, name) {
            Ok(true) => return Ok(name.to_string()),
            Ok(false) => {}
            Err(e) => {
                return Err((
                    4,
                    format!("could not read the open PR for '{name}' ({e}); nothing pushed"),
                ))
            }
        }
    }
    Err((
        3,
        format!(
            "refusing: branch '{branch}' tracks origin/{upstream}, and no open PR has \
             '{upstream}' or '{branch}' as head. Point the upstream at the PR head with \
             git branch --set-upstream-to origin/<pr-head>, or run git branch \
             --unset-upstream to push a new '{branch}' branch. Nothing pushed."
        ),
    ))
}

/// Everything a push needs. The `bin` seams exist for the same reason heal's
/// do: push discipline is provable against stub executables instead of a
/// real remote, without mutating the process PATH.
pub(crate) struct PushCtx {
    pub git_bin: String,
    pub gh_bin: String,
    /// The `fno` binary used for the `push_debounce_bypass` journal row.
    pub fno_bin: String,
    pub cwd: PathBuf,
    /// Where the last-push stamps live (the hook reads the same files).
    pub stamps_dir: PathBuf,
    /// `--force-ci-cancel`: skip the in-flight read and record the bypass.
    pub force: bool,
    /// The remote sha this push may replace, set only when the fetched
    /// remote branch carries no commit the local side lacks. `None` keeps
    /// the push plain: heal's callers never rebase, and a first push has no
    /// same-name remote to replace.
    pub lease: Option<String>,
    /// The origin branch the push lands on, from [`push_target`]. `None`
    /// resolves it at push time (heal's caller).
    pub remote_branch: Option<String>,
    /// A commit to push in place of local HEAD: a sandbox's exported head.
    /// Set only with `remote_branch`. The push then runs with hooks off and
    /// sets no upstream, because the host branch never moves.
    pub source: Option<String>,
    /// fno pushes with nobody present, so the push takes no hook.
    pub unattended: bool,
}

/// What a push decision ended as. `ci` names why the push went out:
/// `settled` (no run in flight), `bypassed` (--force-ci-cancel), or
/// `red-cancel` (a red head's stale run was cancelled first).
pub(crate) enum PushOutcome {
    Pushed {
        sha: String,
        ci: &'static str,
        remote_branch: String,
    },
    InFlight {
        check: String,
        job: Option<String>,
    },
    Unreadable(String),
    PushFailed(String),
}

/// One in-flight read: what the command would refuse with, whether any latest
/// row already failed, and the Actions run ids still testing the head.
#[derive(Debug)]
pub(crate) struct Flight {
    pub check: String,
    pub job: Option<String>,
    pub red: bool,
    pub runs: Vec<u64>,
}

/// The pre-push message gate scans a `git log --format=%h%x1f%B%x1e`
/// capture: records split on \x1e, the sha field joined to its message on
/// \x1f. One iterator so the record format has exactly one parser. The
/// whole record is yielded alongside its sha: a body carrying a literal
/// separator would otherwise hide its tail, and scanning the whole record
/// cannot fabricate a hit but can catch a hidden one.
fn log_records(log: &str) -> impl Iterator<Item = (&str, &str)> {
    log.split('\u{1e}')
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|record| match record.split_once('\u{1f}') {
            Some((sha, _)) => (sha.trim(), record),
            None => ("?", record),
        })
}

/// The in-flight decision + one push. heal calls this after its commit; the
/// command adds the fetch/rebase/preflight legs around it. `head` is the
/// REMOTE head whose runs a push would cancel (heal knows it from read_pr;
/// the command derives it from `@{u}`). Empty `head` skips the read: a branch
/// with no upstream has nothing in flight anywhere.
pub(crate) fn guarded_push(ctx: &PushCtx, head: &str) -> PushOutcome {
    let branch = match push_branch(ctx) {
        Ok(b) => b,
        Err(outcome) => return outcome,
    };
    if PROTECTED.contains(&branch.as_str()) {
        return PushOutcome::PushFailed(format!(
            "refusing to push the protected branch '{branch}'"
        ));
    }
    let mut ci = "settled";
    if ctx.force {
        emit_bypass_row(ctx);
        ci = "bypassed";
    } else {
        match in_flight(ctx, &current_branch_quoted(ctx), head) {
            Ok(Some(flight)) => {
                if flight.red {
                    // A run still testing a head that already failed holds
                    // the CI slot the fix waits behind (user law
                    // 2026-10-09): cancel it best-effort, journal like a
                    // bypass, and push. pr.cancel_red_run = false restores
                    // the old refusal (a sharded suite wants every
                    // failure from the one run).
                    let cancel_red_run =
                        crate::agents_config::config_lookup(&ctx.cwd, &["pr", "cancel_red_run"])
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                    if !cancel_red_run {
                        return PushOutcome::InFlight {
                            check: flight.check,
                            job: flight.job,
                        };
                    }
                    cancel_runs(ctx, &flight.runs);
                    emit_bypass_row(ctx);
                    ci = "red-cancel";
                } else {
                    return PushOutcome::InFlight {
                        check: flight.check,
                        job: flight.job,
                    };
                }
            }
            Ok(None) => {}
            Err(msg) => return PushOutcome::Unreadable(msg),
        }
    }
    let target = match &ctx.remote_branch {
        Some(target) => target.clone(),
        None => match push_target(&ctx.git_bin, &ctx.gh_bin, &ctx.cwd, &branch, None) {
            Ok(target) => target,
            Err((_, msg)) => return PushOutcome::PushFailed(msg),
        },
    };
    if let Err(outcome) = push_once(ctx, &target) {
        return outcome;
    }
    stamp_push(ctx);
    PushOutcome::Pushed {
        sha: pushed_sha(ctx),
        ci,
        remote_branch: target,
    }
}

/// The local branch a push names: the bound remote branch for a bound
/// source, else HEAD's own name. A read that fails, or answers no name,
/// is Unreadable: an empty name would slip past the protected-branch
/// check and read as pushable. The read is `branch --show-current`, not
/// `--abbrev-ref`: a tag named like the branch makes `--abbrev-ref`
/// answer `heads/<name>`, and that name misses the protected list.
fn push_branch(ctx: &PushCtx) -> Result<String, PushOutcome> {
    match (&ctx.source, &ctx.remote_branch) {
        (Some(_), Some(target)) => Ok(target.clone()),
        (Some(_), None) => Err(PushOutcome::PushFailed(
            "a bound source needs a bound remote branch; nothing pushed".into(),
        )),
        _ => {
            let name = match run_labeled(
                "pr-push",
                &ctx.git_bin,
                &["branch", "--show-current"],
                &ctx.cwd,
                READ_TIMEOUT,
            ) {
                Ok((true, out, _)) => out.trim().to_string(),
                Ok((false, _, err)) | Err(err) => {
                    return Err(PushOutcome::Unreadable(format!(
                        "git branch read failed ({})",
                        branch_read_why(&err)
                    )));
                }
            };
            if name.is_empty() {
                return Err(PushOutcome::Unreadable(
                    "git branch read failed (empty branch name)".into(),
                ));
            }
            Ok(name)
        }
    }
}

/// The setting that makes git look at submodules in a push, when it is on.
/// `listed` holds the two that can, in git's order, and the last one counts.
/// fno's git adds its own two after them.
fn submodules_wanted(listed: &str) -> Option<String> {
    let set: Vec<&str> = listed.split_terminator('\0').collect();
    let last = *set.get(..set.len().saturating_sub(2))?.last()?;
    // A name without a value is a yes.
    let (key, value) = last.split_once('\n').unwrap_or((last, "true"));
    let off = ["", "no", "false", "off", "0"];
    let is_off = off.iter().any(|off| value.eq_ignore_ascii_case(off));
    (!is_off).then(|| format!("{key}={value}"))
}

/// Say that this push leaves submodules out, for a person whose settings ask
/// for them: the commit can name a submodule commit that nobody pushed.
fn say_submodules_left_out(ctx: &PushCtx) {
    let keys = r"^(push\.recursesubmodules|submodule\.recurse)$";
    let args = ["config", "-z", "--get-regexp", keys];
    match run_labeled("pr-push", &ctx.git_bin, &args, &ctx.cwd, READ_TIMEOUT) {
        Ok((true, listed, _)) => {
            if let Some(set) = submodules_wanted(&listed) {
                eprintln!("pr-push: submodules were not checked, because fno's git does not use {set}. Push each new submodule commit on its own.");
            }
        }
        _ => eprintln!(
            "pr-push: submodules were not checked, and the settings for them did not read"
        ),
    }
}

/// One push of HEAD, or of the bound source, to `target`.
fn push_once(ctx: &PushCtx, target: &str) -> Result<(), PushOutcome> {
    say_submodules_left_out(ctx);
    // Push exactly once, to the resolved remote branch, upstream or not.
    // A bare `git push` cannot be used here: push.default=simple refuses
    // when the branch's upstream name differs from its own name (a branch
    // born off origin/main carries exactly that tracking), and the create
    // path has no upstream at all. `--set-upstream origin HEAD:<target>`
    // covers both and pins correct tracking on the first push.
    let refspec = match &ctx.source {
        Some(sha) => format!("{sha}:refs/heads/{target}"),
        None => format!("HEAD:{target}"),
    };
    // The lease flag rides after the positionals: git's option parser
    // accepts it there, and the `push --set-upstream origin HEAD:<target>`
    // prefix stays byte-identical for `a_first_push_sets_the_upstream`.
    let mut push_args: Vec<&str> = if ctx.source.is_some() {
        vec![
            "-c",
            crate::git_paths::NO_HOOKS,
            "push",
            "origin",
            refspec.as_str(),
        ]
    } else {
        vec!["push", "--set-upstream", "origin", refspec.as_str()]
    };
    if ctx.unattended && ctx.source.is_none() {
        push_args.splice(0..0, ["-c", crate::git_paths::NO_HOOKS]);
    }
    let lease_flag;
    if let Some(sha) = &ctx.lease {
        lease_flag = format!("--force-with-lease=refs/heads/{target}:{sha}");
        push_args.push(lease_flag.as_str());
    }
    let timeout = effective_push_timeout(crate::bounded_cmd::push_deadline_step_remaining("push"));
    match crate::pr_push::run_labeled("pr-push", &ctx.git_bin, &push_args, &ctx.cwd, timeout) {
        Ok((true, _, _)) => Ok(()),
        Ok((false, _, err)) => Err(PushOutcome::PushFailed(err)),
        // The read died (timeout, spawn failure, budget refusal) with no exit
        // status, so the push may have landed. The remote tip decides.
        Err(error) => landed_after_lost_push(ctx, target, &error),
    }
}

/// Settle a push whose process gave no verdict by reading the remote tip.
/// `Ok` when `origin/<target>` already holds the sha this push sent.
fn landed_after_lost_push(
    ctx: &PushCtx,
    target: &str,
    read_error: &str,
) -> Result<(), PushOutcome> {
    let sent = match &ctx.source {
        Some(sha) => sha.clone(),
        None => match run_labeled(
            "pr-push",
            &ctx.git_bin,
            &["rev-parse", "HEAD"],
            &ctx.cwd,
            READ_TIMEOUT,
        ) {
            Ok((true, out, _)) => out.trim().to_string(),
            _ => String::new(),
        },
    };
    let refname = format!("refs/heads/{target}");
    let tip = run_labeled(
        "pr-push",
        &ctx.git_bin,
        &["ls-remote", "origin", refname.as_str()],
        &ctx.cwd,
        READ_TIMEOUT,
    );
    let short = |sha: &str| sha.chars().take(12).collect::<String>();
    match tip {
        Ok((true, out, _)) if !sent.is_empty() => {
            let remote = out.split_whitespace().next().unwrap_or("");
            if remote == sent {
                Ok(())
            } else if remote.is_empty() {
                Err(PushOutcome::PushFailed(format!(
                    "{read_error}; origin has no {refname}, so the push did not land"
                )))
            } else {
                Err(PushOutcome::PushFailed(format!(
                    "{read_error}; origin/{target} is at {} but this push sent {}, so it did not land",
                    short(remote),
                    short(&sent)
                )))
            }
        }
        _ => Err(PushOutcome::PushFailed(format!(
            "{read_error}; whether the push landed is unknown (the remote tip was unreadable). \
             Run `git ls-remote origin {refname}` before retrying"
        ))),
    }
}

/// The short sha the push sent.
fn pushed_sha(ctx: &PushCtx) -> String {
    match &ctx.source {
        Some(sha) => sha.chars().take(12).collect(),
        None => run_labeled(
            "pr-push",
            &ctx.git_bin,
            &["rev-parse", "--short", "HEAD"],
            &ctx.cwd,
            READ_TIMEOUT,
        )
        .map(|(_, out, _)| out.trim().to_string())
        .unwrap_or_default(),
    }
}

/// Post `stacked-base-guard` on the pushed head of a default-based PR.
/// Callers run it after the push receipt, so a slow GitHub read never holds
/// the landed event. Best-effort: the CI job still covers a miss.
pub(crate) fn stamp_guard(ctx: &PushCtx, remote_branch: &str) {
    let head = ["rev-parse", "HEAD"];
    if let Ok((true, full, _)) = run_labeled("pr-push", &ctx.git_bin, &head, &ctx.cwd, READ_TIMEOUT)
    {
        let run = crate::stacked_base_stamp::runner(&ctx.git_bin, &ctx.gh_bin);
        crate::stacked_base_stamp::stamp_pushed(&ctx.cwd, remote_branch, full.trim(), &run);
    }
}

/// Best-effort cancel of the Actions runs still testing a red head. A
/// failed cancel is said on stderr, never blocks the push.
fn cancel_runs(ctx: &PushCtx, runs: &[u64]) {
    for id in runs {
        if let Err(err) = cancel_run(&ctx.gh_bin, &ctx.cwd, *id, "pr_push") {
            eprintln!("pr-push: cancel of run {id} failed ({err}); pushing anyway");
        }
    }
}

/// POST one run cancel after a `ci_cancel_intent` row names the caller. The
/// row lands first: a cancel with no row is a run that dies with no actor on
/// record. With a journal home and no row, the cancel does not go out.
pub(crate) fn cancel_run(gh_bin: &str, cwd: &Path, run: u64, actor: &str) -> Result<(), String> {
    if let Some(home) = crate::paths::AgentsHome::from_env_opt() {
        let row = json!({
            "slug": crate::pr_status::cache::git_slug(cwd),
            "run": run,
            "actor": actor,
            "session_id": crate::claims::resolve_identity().0,
            "pid": std::process::id(),
            "host": crate::claims::hostname(),
        });
        crate::events::EventEmitter::new(crate::daemon::global_events_path(&home), "rust")
            .emit("ci_cancel_intent", &row)
            .map_err(|e| format!("the ci_cancel_intent row did not land ({e}); cancel withheld"))?;
    }
    let path = format!("repos/{{owner}}/{{repo}}/actions/runs/{run}/cancel");
    gh_api(gh_bin, cwd, &path, &["-X", "POST"]).map(|_| ())
}

/// Record the push in the hook's stamp dir, so a hand push that follows
/// within the debounce window still sees a coherent clock. Best-effort.
fn stamp_push(ctx: &PushCtx) {
    let branch = run_labeled(
        "pr-push",
        &ctx.git_bin,
        &["rev-parse", "--abbrev-ref", "HEAD"],
        &ctx.cwd,
        READ_TIMEOUT,
    )
    .map(|(_, out, _)| {
        out.trim().replace(
            |c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '_' && c != '-',
            "_",
        )
    })
    .map(|b| if b.is_empty() { "HEAD".to_string() } else { b })
    .unwrap_or_else(|_| "HEAD".to_string());
    let dir = &ctx.stamps_dir;
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let _ = std::fs::write(dir.join(format!("{branch}.stamp")), b"");
}

/// Age in seconds of this branch's last-push stamp, the same file the hook
/// writes and reads. An absent or unreadable stamp answers None: the clock
/// is a proxy and, like the hook's, it fails open.
fn stamp_age_secs(ctx: &PushCtx, branch: &str) -> Option<u64> {
    let safe: String = branch
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stamp = std::fs::metadata(ctx.stamps_dir.join(format!("{safe}.stamp"))).ok()?;
    let modified = stamp.modified().ok()?;
    let age = std::time::SystemTime::now().duration_since(modified).ok()?;
    Some(age.as_secs())
}

/// Read whether a remote head has a run in flight, and whether any latest
/// row is already red. `None` means the head has no registered pending
/// check; errors stay distinct so callers can fail open only at the
/// hand-push hook, never in the guarded command.
pub(crate) fn in_flight(ctx: &PushCtx, branch: &str, head: &str) -> Result<Option<Flight>, String> {
    if head.is_empty() {
        return Ok(None);
    }
    let rows = read_checks_rows(&ctx.gh_bin, &ctx.cwd, head)?;
    if rows.is_empty() {
        if let Some(age) = stamp_age_secs(ctx, branch) {
            if age < PUSH_DEBOUNCE_SECS {
                return Ok(Some(Flight {
                    check: format!("last push {age}s ago, its run may not be registered yet"),
                    job: None,
                    red: false,
                    runs: Vec::new(),
                }));
            }
        }
    }
    // The red that arms the cancel is generic CI's alone. An evals/gate row
    // and an outside hold fail no Actions run, so neither may arm the
    // red-cancel of the live runs in flight (PR 4691: five healthy runs
    // cancelled over an evals infra error that named no cohort). The shared
    // rule with the wait's cancel read lives in `cancellable_rows`.
    let rows = crate::pr_status::cancellable_rows(rows);
    let arr = Value::Array(rows);
    if !any_pending(&arr) {
        return Ok(None);
    }
    let latest = crate::check_supersession::latest_per_name(&arr)
        .as_array()
        .cloned()
        .unwrap_or_default();
    // The wait's own rule decides the red: a failure its rerun is answering,
    // or an old ci-required summary of one, arms no cancel.
    let listing = head_runs(&ctx.gh_bin, &ctx.cwd, head).unwrap_or_default();
    let red = !crate::pr_status::wait::red_is_stale(&latest, &listing);
    let pending: Vec<&Value> = latest
        .iter()
        .filter(|row| {
            !matches!(
                row.get("bucket").and_then(|v| v.as_str()).unwrap_or(""),
                "pass" | "fail" | "skipping" | "cancel"
            )
        })
        // A push cancels only GitHub Actions runs. A pending row with no
        // Actions link (a local run that posts a commit status, such as
        // evals/gate re-queued under load) is never cancelled by a push,
        // so it never holds one.
        .filter(|row| run_id(row.get("link").and_then(|v| v.as_str()).unwrap_or("")).is_some())
        .collect();
    if pending.is_empty() {
        return Ok(None);
    }
    let first = pending.first().copied().cloned().unwrap_or(Value::Null);
    let check = first
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let job = job_id(first.get("link").and_then(|v| v.as_str()).unwrap_or(""));
    let dispatched = dispatch_run_ids(&listing);
    let runs = pending_run_ids(&pending)
        .into_iter()
        .filter(|id| !dispatched.contains(id))
        .collect();
    Ok(Some(Flight {
        check,
        job,
        red,
        runs,
    }))
}

fn print_in_flight(branch: &str, head: &str, check: &str, job: Option<&str>, red: bool) -> i32 {
    println!(
        "{}",
        json!({
            "branch": branch,
            "head": head,
            "in_flight": true,
            "check": check,
            "job": job,
            "red": red,
        })
    );
    2
}

/// The `push_debounce_bypass` journal row, one per --force-ci-cancel.
/// Best-effort by contract.
fn emit_bypass_row(ctx: &PushCtx) {
    let _ = crate::loopcheck::bounded_read(
        ctx.fno_bin.as_ref(),
        &[
            "doctor",
            "event",
            "emit",
            "push_debounce_bypass",
            "--json",
            // serde builds the payload: a branch name is caller-controlled
            // text and may carry quotes or backslashes (both legal in git
            // refs), which a format! would emit as broken JSON.
            &json!({ "branch": current_branch_quoted(ctx) }).to_string(),
        ],
        &ctx.cwd,
        "pr-push-bypass",
        Duration::from_secs(10),
    );
}

/// The `pr_push_landed` row the `ci_cadence` arm schedules its checks from.
/// Best-effort: a lost row costs the cadence, never the push.
fn emit_landed(ctx: &PushCtx, branch: &str) {
    let sha = run_labeled(
        "pr-push",
        &ctx.git_bin,
        &["rev-parse", "HEAD"],
        &ctx.cwd,
        READ_TIMEOUT,
    )
    .map(|(_, out, _)| out.trim().to_string())
    .unwrap_or_default();
    if sha.is_empty() {
        return;
    }
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return;
    };
    let (session_id, harness) = crate::claims::resolve_identity();
    let row = json!({
        "branch": branch,
        "sha": sha,
        "cwd": ctx.cwd.to_string_lossy(),
        "session_id": session_id,
        "harness": harness,
    });
    if let Err(e) =
        crate::events::EventEmitter::new(crate::daemon::global_events_path(&home), "rust")
            .emit("pr_push_landed", &row)
    {
        eprintln!(
            "pr-push: the pr_push_landed row did not land ({e}); no CI cadence for this push"
        );
    }
}

/// The current branch, for the bypass journal row.
fn current_branch_quoted(ctx: &PushCtx) -> String {
    run_labeled(
        "pr-push",
        &ctx.git_bin,
        &["rev-parse", "--abbrev-ref", "HEAD"],
        &ctx.cwd,
        READ_TIMEOUT,
    )
    .map(|(_, out, _)| out.trim().to_string())
    .unwrap_or_else(|_| "HEAD".to_string())
}

// ── the command ────────────────────────────────────────────────────────────────

/// Parsed command arguments.
struct CommandArgs {
    force: bool,
    /// `--unattended`: a background run pushes, so its fold and its push take
    /// no hook.
    unattended: bool,
    pr: Option<String>,
    in_flight: Option<String>,
    preflight: bool,
    git_bin: String,
    gh_bin: String,
    fno_bin: String,
    cwd: PathBuf,
    stamps_dir: PathBuf,
    timeout: Duration,
}

fn parse_command_args(argv: &[String]) -> Result<CommandArgs, String> {
    let mut a = CommandArgs {
        force: false,
        unattended: false,
        pr: None,
        in_flight: None,
        preflight: false,
        git_bin: "git".to_string(),
        gh_bin: "gh".to_string(),
        fno_bin: "fno".to_string(),
        cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        // The hook's own stamp dir: the git-protection hook reads the same
        // `default_stamps_dir`. Rooting this at AgentsHome would split the
        // clock: the command writes
        // stamps the hook never reads, and the registration-window guard
        // never fires.
        stamps_dir: default_stamps_dir(),
        timeout: Duration::from_secs(900),
    };
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].as_str();
        let take = |name: &str| -> Result<String, String> {
            argv.get(i + 1)
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg {
            "--force-ci-cancel" => a.force = true,
            "--unattended" => a.unattended = true,
            "--pr" => {
                a.pr = Some(take("--pr")?);
                i += 1;
            }
            "--in-flight" => {
                a.in_flight = Some(take("--in-flight")?);
                i += 1;
            }
            "--preflight" => a.preflight = true,
            "--timeout" => {
                let value = take("--timeout")?;
                let secs = value
                    .is_ascii()
                    .then(|| crate::duration::parse_duration_secs(&value))
                    .flatten()
                    .filter(|secs| *secs > 0 && *secs <= 86_400)
                    .ok_or_else(|| format!("invalid timeout: {value}"))?;
                a.timeout = Duration::from_secs(secs);
                i += 1;
            }
            "--no-preflight" => {}
            "--git-bin" => {
                a.git_bin = take("--git-bin")?;
                i += 1;
            }
            "--gh-bin" => {
                a.gh_bin = take("--gh-bin")?;
                i += 1;
            }
            "--fno-bin" => {
                a.fno_bin = take("--fno-bin")?;
                i += 1;
            }
            "--cwd" => {
                a.cwd = PathBuf::from(take("--cwd")?);
                i += 1;
            }
            "--stamps-dir" => {
                a.stamps_dir = PathBuf::from(take("--stamps-dir")?);
                i += 1;
            }
            other if other.starts_with('-') => return Err(unknown_flag(other)),
            _ => {}
        }
        i += 1;
    }
    Ok(a)
}

fn resolve_pr_worktree_for_push(pr: &str, cwd: &Path, gh_bin: &str) -> Result<PathBuf, String> {
    crate::pr_worktree::resolve_pr_with(cwd, pr, gh_bin)
}

fn unknown_flag(other: &str) -> String {
    format!("unknown flag: {other}")
}

fn in_flight_hint() -> &'static str {
    "to replace that run with your commit, run fno do pr push --force-ci-cancel."
}

/// The state-root `push-stamps` folder under `${FNO_HOME:-~/.fno}`,
/// answered by the layout table. The git-protection hook reads the stamps
/// this command writes through this same function, so the registration
/// window has one clock.
pub(crate) fn default_stamps_dir() -> PathBuf {
    let root = match std::env::var_os("FNO_HOME").filter(|v| !v.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => match std::env::var_os("HOME") {
            Some(h) => PathBuf::from(h).join(".fno"),
            None => return PathBuf::from("/tmp").join(".fno-push-stamps"),
        },
    };
    crate::state_layout::place(&root, "push-stamps")
}

/// Preflight modes for the receipt.
#[derive(Clone, Copy)]
enum PreflightMode {
    Full,
    Fmt,
    Docs,
    Skipped,
    Absent,
    /// The fmt check gave no verdict: neither green nor red.
    Unfinished,
}

impl PreflightMode {
    fn label(self) -> &'static str {
        match self {
            PreflightMode::Full => "full",
            PreflightMode::Fmt => "fmt",
            PreflightMode::Docs => "docs",
            PreflightMode::Skipped => "skipped",
            PreflightMode::Absent => "absent",
            PreflightMode::Unfinished => "unfinished",
        }
    }
}

/// Rustfmt toolchain the CI fmt leg pins. Keep in lockstep with
/// `RUSTFMT_TOOLCHAIN` in `.github/workflows/rust-ci.yml`.
const PINNED_FMT: &str = "1.94.1";
/// Crates whose own `cargo fmt --check` a CI leg runs.
const FMT_CRATES: [&str; 2] = ["crates/fno-agent", "crates/fno"];

/// The crates in `FMT_CRATES` that `changed` (one repo-relative path per
/// line) touches with a `.rs` file.
fn fmt_crates(changed: &str) -> Vec<&'static str> {
    FMT_CRATES
        .iter()
        .copied()
        .filter(|c| {
            changed
                .lines()
                .any(|l| l.ends_with(".rs") && l.starts_with(&format!("{c}/")))
        })
        .collect()
}

/// The focused pre-push check every push owes when full preflight is off: a
/// one-minute `cargo fmt --check` on each crate the push changed. A red here
/// would otherwise cost a full CI round. A missing pinned toolchain skips
/// with a note, never a false red.
fn fmt_gate(git_bin: &str, cwd: &Path, base: &str) -> Option<(PreflightMode, bool, String)> {
    let read = |args: &[&str]| match run_labeled("pr-push-fmt", git_bin, args, cwd, READ_TIMEOUT) {
        Ok((true, out, _)) => Some(out),
        Ok((false, _, err)) => {
            eprintln!(
                "pr-push: fmt check did not run: git {} failed: {}",
                args.join(" "),
                err.trim()
            );
            None
        }
        Err(e) => {
            eprintln!(
                "pr-push: fmt check did not run: git {} unreadable: {e}",
                args.join(" ")
            );
            None
        }
    };
    let crate_range = format!("{base}...HEAD");
    let crates = fmt_crates(&read(&["diff", "--name-only", crate_range.as_str()])?);
    if crates.is_empty() {
        return None;
    }
    let root = PathBuf::from(read(&["rev-parse", "--show-toplevel"])?.trim());
    match run_labeled(
        "pr-push-fmt",
        "rustup",
        &["toolchain", "list"],
        cwd,
        READ_TIMEOUT,
    ) {
        Ok((_, out, _)) if out.contains(PINNED_FMT) => {}
        Ok(_) => {
            eprintln!("pr-push: pinned rustfmt {PINNED_FMT} not installed; fmt check skipped");
            return None;
        }
        Err(e) if crate::bounded_cmd::push_deadline_spent() => {
            let report = format!("rustup toolchain list: {e}\n");
            return Some((PreflightMode::Unfinished, false, report));
        }
        Err(e) => {
            eprintln!("pr-push: fmt check skipped: rustup toolchain list unreadable: {e}");
            return None;
        }
    }
    // `rustup run`, not `cargo +pin`: the PATH cargo is not always rustup's
    // proxy (a non-rustup cargo refuses `+pin`, and the gate reads that
    // refusal as a red), and the installed check above already depends on
    // rustup resolving.
    for c in crates {
        match run_labeled(
            "pr-push-fmt",
            "rustup",
            &["run", PINNED_FMT, "cargo", "fmt", "--all", "--check"],
            &root.join(c),
            FMT_TIMEOUT,
        ) {
            Ok((true, _, _)) => {}
            Ok((false, out, err)) => {
                return Some((PreflightMode::Fmt, false, format!("{c}:\n{out}{err}")));
            }
            Err(e) => {
                let report = format!("{c}: cargo fmt --check: {e}\n");
                return Some((PreflightMode::Unfinished, false, report));
            }
        }
    }
    Some((PreflightMode::Fmt, true, String::new()))
}

/// The shipped-text guards a CI leg runs and the push door used to leave to
/// it. Both scan tracked text and both already print `file:line:content`, so
/// their output is the refusal.
const DOC_GATES: [&str; 2] = ["check-skill-decision-ids.sh", "check-no-internal-refs.sh"];
/// The scans carry their own bound. `check-no-internal-refs.sh` measured 47s
/// wall on this repo and 183s on a contended machine. A bound hit says the
/// machine was slow, not that the scan was red, so it skips and CI runs the
/// same script.
const DOC_GATE_TIMEOUT: Duration = Duration::from_secs(300);

/// The doc gates a push owes when its diff touches `docs/`. A red here would
/// otherwise cost a full CI round. `None` when the diff touches no doc, so a
/// code-only push spends nothing here. A script that is not present skips with
/// a note, never a false red.
fn docs_gate(git_bin: &str, cwd: &Path, base: &str) -> Option<(PreflightMode, bool, String)> {
    docs_gate_bounded(git_bin, cwd, base, DOC_GATE_TIMEOUT)
}

fn docs_gate_bounded(
    git_bin: &str,
    cwd: &Path,
    base: &str,
    doc_gate_timeout: Duration,
) -> Option<(PreflightMode, bool, String)> {
    let read = |args: &[&str]| match run_labeled("pr-push-docs", git_bin, args, cwd, READ_TIMEOUT) {
        Ok((true, out, _)) => Some(out),
        Ok((false, _, err)) => {
            eprintln!(
                "pr-push: doc gates did not run: git {} failed: {}",
                args.join(" "),
                err.trim()
            );
            None
        }
        Err(e) => {
            eprintln!(
                "pr-push: doc gates did not run: git {} unreadable: {e}",
                args.join(" ")
            );
            None
        }
    };
    let base_range = format!("{base}...HEAD");
    let changed = read(&["diff", "--name-only", base_range.as_str()])?;
    if !changed.lines().any(|l| l.starts_with("docs/")) {
        return None;
    }
    let root = PathBuf::from(read(&["rev-parse", "--show-toplevel"])?.trim());
    let mut ok = true;
    let mut report = String::new();
    for gate in DOC_GATES {
        let path = root.join("scripts").join("ci").join(gate);
        if !path.is_file() {
            eprintln!(
                "pr-push: doc gate skipped: {} is not present",
                path.display()
            );
            continue;
        }
        let script = path.to_string_lossy().into_owned();
        eprintln!("pr-push: running {gate}");
        match crate::loopcheck::bounded_read(
            script.as_ref(),
            &[],
            &root,
            "pr-push-docs",
            doc_gate_timeout,
        ) {
            Ok(out) if out.status.success() => {}
            Ok(out) => {
                ok = false;
                report.push_str(&format!(
                    "{gate}:\n{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr_tail)
                ));
            }
            Err(e) if e.never_started() => {
                eprintln!(
                    "pr-push: doc gate {gate} {}",
                    crate::bounded_cmd::NEVER_STARTED
                );
            }
            Err(e) => {
                if let Some(bound) = e.timeout_bound() {
                    eprintln!(
                        "pr-push: doc gate skipped: {gate} timed out after {}s on a slow machine; CI runs it",
                        bound.as_secs()
                    );
                } else {
                    ok = false;
                    let diag = crate::loopcheck::bounded_read_diagnostic("pr-push-docs", &e)
                        .replacen("loop-check: ", "", 1);
                    report.push_str(&format!("{gate}: spawn failed: {diag}\n"));
                }
            }
        }
    }
    Some((PreflightMode::Docs, ok, report))
}

/// `<repo root>/scripts/ci/preflight.sh`, present and executable. The root
/// comes from `git rev-parse --show-toplevel`, the resolution
/// `_preflight.py` performs.
fn resolve_preflight_runner(git_bin: &str, cwd: &Path) -> Option<PathBuf> {
    let root = run_labeled(
        "pr-push",
        git_bin,
        &["rev-parse", "--show-toplevel"],
        cwd,
        READ_TIMEOUT,
    )
    .ok()
    .filter(|(ok, _, _)| *ok)
    .map(|(_, out, _)| out.trim().to_string())?;
    let runner = PathBuf::from(&root)
        .join("scripts")
        .join("ci")
        .join("preflight.sh");
    let meta = std::fs::metadata(&runner).ok()?;
    if meta.is_file() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return None;
            }
        }
        Some(runner)
    } else {
        None
    }
}

/// Measure `HEAD..` the fetched base. A non-digit answer records
/// `behind=unmeasured:<why>`, never a silent zero - the receipt convention
/// `cli/src/fno/target_cli.py` established.
fn behind(git_bin: &str, cwd: &Path, base: &str) -> String {
    let range = format!("HEAD..{base}");
    match run_labeled(
        "pr-push",
        git_bin,
        &["rev-list", "--count", range.as_str()],
        cwd,
        READ_TIMEOUT,
    ) {
        Ok((true, out, _))
            if out.trim().chars().all(|c| c.is_ascii_digit()) && !out.trim().is_empty() =>
        {
            out.trim().to_string()
        }
        Ok((true, out, _)) => format!("unmeasured:non-numeric-output:{}", out.trim()),
        Ok((false, _, err)) => format!("unmeasured:git-failed:{}", err.trim()),
        Err(e) => format!("unmeasured:read-failed:{e}"),
    }
}

/// The open PR's `mergeable_state` for the head branch, `None` when the
/// branch has no open PR, the read fails, or GitHub has not computed the
/// field yet (null). The list read only resolves the PR's `number`: list
/// rows carry no `mergeable_state`, so the field comes from a second read
/// of the single `pulls/<n>` endpoint, the one heal's `read_pr` and the
/// status reader already use. Every unreadable answer integrates nothing:
/// a push never needs integration to succeed, and the ruling forbids a
/// routine refresh, so uncertainty lands on pushing the branch as it
/// stands.
fn pr_merge_state(gh_bin: &str, cwd: &Path, branch: &str, base_name: &str) -> Option<String> {
    let raw = gh_api(
        gh_bin,
        cwd,
        &format!(
            "repos/{{owner}}/{{repo}}/pulls?state=open&head={{owner}}:{}&base={}",
            crate::claims::encode_key(branch),
            crate::claims::encode_key(base_name)
        ),
        &[],
    )
    .ok()?;
    let prs: Value = serde_json::from_str(&raw).ok()?;
    let number = prs.as_array()?.first()?.get("number")?.as_u64()?;
    let raw = gh_api(
        gh_bin,
        cwd,
        &format!("repos/{{owner}}/{{repo}}/pulls/{number}"),
        &[],
    )
    .ok()?;
    let pr: Value = serde_json::from_str(&raw).ok()?;
    pr.get("mergeable_state")?.as_str().map(str::to_string)
}

/// One refusal line per commit in a `git log --format=%h%x1f%B%x1e` capture
/// whose message cites a decision id no ruling carries. Records split on
/// \x1e, the short sha joins its message on \x1f.
fn commit_citation_failures(log: &str) -> Vec<String> {
    let mut failures = Vec::new();
    // One store read serves the whole scan: the known set loads on the
    // first id-citing record and every later record reuses it. A failed
    // load yields the same refusal a single-message scan produces.
    let mut known: Option<Result<std::collections::HashSet<String>, String>> = None;
    for (short, record) in log_records(log) {
        let bad = if crate::evidence::cites_decision_id(record) {
            if known.is_none() {
                known = Some(crate::evidence::known_decision_ids());
            }
            match known.as_ref().unwrap() {
                Ok(set) => crate::evidence::check_decision_citations_against(record, set),
                Err(reason) => vec![format!(
                    "the decision store could not be read ({reason}); the citation \
                     cannot be checked, and an unchecked citation is not a pass"
                )],
            }
        } else {
            Vec::new()
        };
        if !bad.is_empty() {
            failures.push(format!(
                "commit {short} cites a decision id no ruling carries: {}. \
                 Reword that commit message, then re-run the push.",
                bad.join("; ")
            ));
        }
    }
    failures
}

/// Test files each merge commit touched, from `git log --merges -m --first-parent --name-only --format=%x1e%h`: the diff of a merge against its first parent is what the fold brought in. A clean textual merge can still break a test contract, so these are the files CI must run green before the fold counts as done. The shared `is_test_path` misses the `*_tests.rs` files the crates use, so that suffix joins it here.
fn fold_test_files(log: &str) -> Vec<(String, Vec<String>)> {
    let is_test = |p: &str| {
        crate::gate::test_delta::is_test_path(p)
            || p.rsplit('/')
                .next()
                .is_some_and(|n| n.ends_with("_tests.rs"))
    };
    log.split('\u{1e}')
        .filter_map(|record| {
            let mut lines = record.lines().map(str::trim).filter(|l| !l.is_empty());
            let sha = lines.next()?.to_string();
            let files: Vec<String> = lines.filter(|p| is_test(p)).map(str::to_string).collect();
            (!files.is_empty()).then_some((sha, files))
        })
        .collect()
}

/// The file a `#[path = "..."] mod tests;` include in `main_src` names, or `None` when main holds no such include.
fn main_tests_include(main_src: &str) -> Option<String> {
    let mut path: Option<String> = None;
    for line in main_src.lines().map(str::trim) {
        if line.starts_with("mod tests;") {
            if let Some(p) = path {
                return Some(p);
            }
        }
        path = line
            .strip_prefix("#[path")
            .and_then(|r| r.split('"').nth(1))
            .map(str::to_string);
    }
    None
}

/// True when `head_src` carries an inline `mod tests {` body.
fn has_inline_tests(head_src: &str) -> bool {
    head_src.lines().map(str::trim).any(|l| {
        l.strip_prefix("mod tests")
            .is_some_and(|rest| rest.trim_start().starts_with('{'))
    })
}

/// Names of the `#[test]` fns in `src`: the first `fn` after each `#[test]` line.
fn test_fn_names(src: &str) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    let mut armed = false;
    for line in src.lines().map(str::trim) {
        if line == "#[test]" {
            armed = true;
        } else if armed {
            if let Some(rest) = line.strip_prefix("fn ") {
                names.insert(rest.split('(').next().unwrap_or("").trim().to_string());
                armed = false;
            }
        }
    }
    names
}

/// The integrate leg: bring the fetched base into the branch. The fold is a merge, never a rebase: a rebase rewrites the pushed commits, so the compare leg's patch-equivalence check could refuse the very commits this leg produced, and the forced push it needs cancels CI on the old head and invalidates a head-pinned attestation. A merge keeps the remote commits as true ancestors of HEAD, so the compare passes trivially and the push fast-forwards. A conflicted fold is LEFT in progress for the caller (the door never aborts the integration it started); the dirty guard refuses the next push until it is concluded. `Err` carries the exit code.
fn integrate_origin_main(
    git: &str,
    cwd: &Path,
    base: &str,
    unattended: bool,
) -> Result<&'static str, i32> {
    let fold = ["-c", crate::git_paths::NO_HOOKS, "merge", "--no-edit", base];
    let fold = if unattended { &fold[..] } else { &fold[2..] };
    let (ok, _, err) = match run_labeled("pr-push", git, fold, cwd, READ_TIMEOUT) {
        Ok(result) => result,
        Err(e) => {
            eprintln!("pr-push: the fold merge of {base} could not run ({e}); nothing moved");
            return Err(3);
        }
    };
    if !ok {
        let files = crate::pr_rebase::conflict_files(git, cwd);
        if files.is_empty() {
            eprintln!(
                "pr-push: the fold merge of {base} refused ({}); nothing moved",
                err.trim()
            );
            return Err(3);
        }
        // The parenthetical keeps the `files: X)` shape heal's conflict parser reads, and the marker below is the parser's conflict key.
        eprintln!(
            "pr-push: the branch is not safely mergeable onto {base} \
             (status merge_conflict; files: {}). Resolve, then \
             `git merge --continue`, and re-run the push.",
            files.join(", ")
        );
        return Err(3);
    }
    // A branch config like mergeOptions=--no-commit (or --squash) can exit 0 with the merge staged but not committed: HEAD unmoved, the tree dirty. Verify the fold actually landed before the push legs trust it.
    match run_labeled(
        "pr-push",
        git,
        &["merge-base", "--is-ancestor", base, "HEAD"],
        cwd,
        READ_TIMEOUT,
    ) {
        Ok((true, _, _)) => Ok("merge"),
        Ok((false, _, _)) => {
            eprintln!(
                "pr-push: the fold merge exited 0 but {base} is not an ancestor of HEAD (a non-committing merge option is in effect); conclude or undo the staged merge, then re-run the push"
            );
            Err(3)
        }
        Err(e) => {
            eprintln!("pr-push: could not verify the fold ({e}); nothing pushed");
            Err(4)
        }
    }
}

/// The guarded push, command entry. Sequence: refuse protected/dirty, fetch, resolve the remote's default branch (an unknown base refuses with one line; the resolved default itself refuses), measure behind-before, integrate the resolved base only when GitHub reads the PR dirty or behind (one fold merge; a conflict stays in progress for the caller; otherwise none), measure behind-after, compare against the fetched remote branch (refuse remote-only commits), preflight, in-flight read on the remote head, push exactly once (leased only when a caller-rebased head demands it), stamp, receipt. Exit codes: 0 pushed, 1 preflight red, 2 in flight, 3 refusal, 4 read error.
pub fn run_push_with_deadline(argv: &[String]) -> i32 {
    let args = match parse_command_args(argv) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("pr-push: {err}; local_head=unknown github_head=unknown verdict=not pushed step=arguments");
            return 4;
        }
    };
    if args.in_flight.is_some() {
        return run_push(argv);
    }
    PUSH_RECEIPT_TARGET.with(|target| *target.borrow_mut() = None);
    PUSH_RECEIPT_CWD.with(|cwd| *cwd.borrow_mut() = None);
    PUSH_ATTEMPTED.with(|attempted| attempted.set(false));
    crate::bounded_cmd::push_deadline_start(args.timeout);
    let code = run_push(argv);
    let slowest = crate::bounded_cmd::push_deadline_slowest();
    let (expired, step) = crate::bounded_cmd::push_deadline_finish();
    let attempted = PUSH_ATTEMPTED.with(|attempted| attempted.replace(false));
    let target = PUSH_RECEIPT_TARGET.with(|target| target.borrow_mut().take());
    let receipt_cwd = PUSH_RECEIPT_CWD.with(|cwd| cwd.borrow_mut().take());
    let cwd = receipt_cwd.as_ref().unwrap_or(&args.cwd);
    let read = |arguments: &[&str]| {
        run_labeled(
            "pr-push-receipt",
            &args.git_bin,
            arguments,
            cwd,
            Duration::from_secs(5),
        )
        .ok()
        .filter(|(ok, _, _)| *ok)
        .map(|(_, out, _)| out.trim().to_string())
        .filter(|s| !s.is_empty())
    };
    let identity_known = args.pr.is_none() || receipt_cwd.is_some();
    let local = identity_known
        .then(|| read(&["rev-parse", "HEAD"]))
        .flatten()
        .unwrap_or_else(|| "unknown".into());
    let branch = identity_known
        .then(|| {
            target
                .as_ref()
                .map(|(_, branch)| branch.clone())
                .or_else(|| {
                    let branch = read(&["branch", "--show-current"])?;
                    crate::bounded_cmd::push_deadline_start(Duration::from_secs(5));
                    let resolved =
                        push_target(&args.git_bin, &args.gh_bin, cwd, &branch, None).ok();
                    let _ = crate::bounded_cmd::push_deadline_finish();
                    resolved
                })
        })
        .flatten();
    let remote = branch
        .as_ref()
        .and_then(|b| {
            let reference = format!("refs/heads/{b}");
            read(&["ls-remote", "origin", &reference])
                .and_then(|s| s.split_whitespace().next().map(str::to_string))
        })
        .unwrap_or_else(|| "unknown".into());
    let landed = attempted && local != "unknown" && remote == local;
    let verdict = if code == 0 || landed {
        "pushed"
    } else if attempted && (remote == "unknown" || local == "unknown") {
        "unknown"
    } else {
        "not pushed"
    };
    let step = if code == 0 || landed {
        "completed"
    } else if attempted {
        "push"
    } else {
        step.as_str()
    };
    if let Some((label, took)) = slowest.filter(|_| expired && code != 0 && !landed) {
        eprintln!(
            "pr-push: the {}s deadline ran out; the step that used the most time was `{label}` ({:.1}s)",
            args.timeout.as_secs(),
            took.as_secs_f64()
        );
    }
    println!("pr-push: local_head={local} github_head={remote} verdict={verdict} step={step} deadline={}s expired={expired}", args.timeout.as_secs());
    if landed {
        0
    } else {
        code
    }
}

pub fn run_push(argv: &[String]) -> i32 {
    let mut a = match parse_command_args(argv) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("pr-push: {msg}");
            return 4;
        }
    };
    if let Some(pr) = a.pr.as_deref() {
        match resolve_pr_worktree_for_push(pr, &a.cwd, &a.gh_bin) {
            Ok(worktree) => a.cwd = worktree,
            Err(err) => {
                eprintln!("pr-push: {err}; refusing to use the caller checkout");
                return 4;
            }
        }
    }
    let cwd = a.cwd.clone();
    PUSH_RECEIPT_CWD.with(|receipt| *receipt.borrow_mut() = Some(cwd.clone()));
    let git = a.git_bin.clone();

    if let Some(probe_branch) = a.in_flight.as_deref() {
        let remote_ref = format!("refs/remotes/origin/{probe_branch}");
        let (ok, head, _err) = match run_labeled(
            "pr-push-in-flight",
            &git,
            &["rev-parse", "--verify", "--quiet", remote_ref.as_str()],
            &cwd,
            READ_TIMEOUT,
        ) {
            Ok(result) => result,
            Err(err) => {
                println!(
                    "{}",
                    json!({"branch": probe_branch, "head": "", "error": err})
                );
                return 4;
            }
        };
        let head = if ok {
            head.trim().to_string()
        } else {
            String::new()
        };
        if head.is_empty() {
            println!(
                "{}",
                json!({"branch": probe_branch, "head": head, "in_flight": false})
            );
            return 0;
        }
        let ctx = PushCtx {
            git_bin: git,
            gh_bin: a.gh_bin,
            fno_bin: a.fno_bin,
            cwd,
            stamps_dir: a.stamps_dir,
            force: false,
            lease: None,
            remote_branch: None,
            source: None,
            unattended: false,
        };
        return match in_flight(&ctx, probe_branch, &head) {
            Ok(Some(flight)) => print_in_flight(
                probe_branch,
                &head,
                &flight.check,
                flight.job.as_deref(),
                flight.red,
            ),
            Ok(None) => {
                println!(
                    "{}",
                    json!({"branch": probe_branch, "head": head, "in_flight": false})
                );
                0
            }
            Err(error) => {
                println!(
                    "{}",
                    json!({"branch": probe_branch, "head": head, "error": error})
                );
                4
            }
        };
    }

    // (1) Protected-branch and dirty-tree refusals, exit 3. The read is
    // `branch --show-current`: a tag named like the branch makes
    // `--abbrev-ref` answer `heads/<name>`, and that name misses the list.
    let branch = match run_labeled(
        "pr-push",
        &git,
        &["branch", "--show-current"],
        &cwd,
        READ_TIMEOUT,
    ) {
        Ok((true, out, _)) => out.trim().to_string(),
        Ok((false, _, stderr)) => return branch_fail(&stderr),
        Err(diagnostic) => return branch_fail(&diagnostic),
    };
    // A read that exits 0 and prints no name (a detached HEAD) is no name.
    if branch.is_empty() {
        return branch_fail("empty branch name");
    }
    if PROTECTED.contains(&branch.as_str()) {
        eprintln!("pr-push: refusing to push the protected branch '{branch}'");
        return 3;
    }
    // fno's own files never dirty a user's tree: the two owned patterns are
    // recorded before the status read, so a push without an earlier target
    // start reads clean too. A tracked change under .fno/ still refuses.
    super::exclude::ensure(&cwd);
    // A status read that fails is a read error, the fetch's class: a tree
    // git could not read is unknown, never clean, so nothing pushes off it.
    let status = match run_labeled(
        "pr-push",
        &git,
        &["status", "--porcelain"],
        &cwd,
        READ_TIMEOUT,
    ) {
        Ok((true, out, _)) => out.trim().to_string(),
        Ok((false, _, stderr)) => return status_fail(&stderr),
        Err(diagnostic) => return status_fail(&diagnostic),
    };
    if !status.is_empty() {
        eprintln!("pr-push: refusing: working tree has uncommitted changes");
        return 3;
    }

    // (2) Fetch. A failed fetch exits 4: never rebase against a stale origin.
    if let Err(e) = crate::pr_rebase::fetch_origin(&cwd, &git) {
        eprintln!("pr-push: git fetch origin failed: {e}");
        return 4;
    }

    // (2a) The base every range below diffs against: the remote's own
    // default branch, asked with `ls-remote --symref` and materialized with
    // a targeted fetch. The local refs/remotes/origin/HEAD is never read:
    // `git init` plus `gh repo create --push` leaves it unset, where every
    // read below would fail on a repo whose default is not main. An unknown
    // base refuses with one line; a guessed base diffed the wrong range and
    // pushed the result anyway. The default branch itself never pushes,
    // whatever its name: PROTECTED above holds the four usual spellings so
    // the refusal reads before any remote ask, and this holds the resolved
    // answer, so a default named trunk refuses too.
    let base_name = match super::base_branch::resolve(&git, &cwd) {
        Ok(name) => name,
        Err(msg) => {
            eprintln!("pr-push: {msg}; nothing pushed");
            return 4;
        }
    };
    if branch == base_name {
        eprintln!("pr-push: refusing to push the protected branch '{branch}'");
        return 3;
    }
    let base = format!("origin/{base_name}");

    // (2b) The origin branch this push lands on, read after the fetch so a
    // tracked PR head is current. Every remote read and the push use it.
    let target = match push_target(&git, &a.gh_bin, &cwd, &branch, Some(&base_name)) {
        Ok(target) => target,
        Err((code, msg)) => {
            eprintln!("pr-push: {msg}");
            return code;
        }
    };
    // Last guard: no target resolution may land the push on the default branch.
    if target == base_name {
        eprintln!("pr-push: refusing to push the protected branch '{target}'");
        return 3;
    }
    PUSH_RECEIPT_TARGET.with(|receipt| *receipt.borrow_mut() = Some((cwd.clone(), target.clone())));

    // (2c) A PR below a full CI tier waits for a slot (ci_tier.rs).
    if let Some(refusal) = crate::ci_tier::push_hold(&cwd, &target, &git) {
        eprintln!("pr-push: {refusal}");
        return 3;
    }

    // (3) behind-before.
    let before = behind(&git, &cwd, &base);

    // (4) Integrate the fetched base ONLY when GitHub reports a reason: the
    // PR reads dirty (a merge conflict), or its base requires an up-to-date
    // branch (mergeable_state behind). A green, mergeable PR that is merely
    // behind pushes as is: four merge-only commits on the specimen PR each
    // restarted about 40 minutes of CI and voided the head-scoped merge
    // grant (ruling 2026-09-28). An unreadable PR read integrates nothing.
    let integrate = if before == "0" {
        "none"
    } else {
        match pr_merge_state(&a.gh_bin, &cwd, &target, &base_name).as_deref() {
            Some("dirty") | Some("behind") => {
                match integrate_origin_main(&git, &cwd, &base, a.unattended) {
                    Ok(which) => which,
                    Err(rc) => return rc,
                }
            }
            _ => "none",
        }
    };

    // (5) behind-after.
    let after = behind(&git, &cwd, &base);

    // (5b) Ruling citations in the commit messages of exactly the commits
    // this push sends: the rebase has landed, so base..HEAD is the
    // range the push sends. A fabricated ruling converts a refused gate
    // into a claimed pass, and the commit message is where such a claim
    // reaches every downstream reader.
    let range = format!("{base}..HEAD");
    let (ok, out, err) = match run_labeled(
        "pr-push",
        &git,
        &["log", "--format=%h%x1f%B%x1e", range.as_str()],
        &cwd,
        READ_TIMEOUT,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("pr-push: the commit-log read failed: {e}");
            return 4;
        }
    };
    if !ok {
        eprintln!("pr-push: the commit-log read failed: {}", err.trim());
        return 4;
    }
    let failures = commit_citation_failures(&out);
    if !failures.is_empty() {
        for line in &failures {
            eprintln!("pr-push: refusing: {line}");
        }
        return 3;
    }

    // (5b2) Fold guard. A fold merge in the pushed range that brought in test
    // files is named here: no local cargo test runs (D3323), so the fold is
    // not done until CI runs those files green. A read failure says so and
    // goes on, since the notice gates nothing.
    match run_labeled(
        "pr-push",
        &git,
        &[
            "log",
            "--merges",
            "-m",
            "--first-parent",
            "--name-only",
            "--format=%x1e%h",
            range.as_str(),
        ],
        &cwd,
        READ_TIMEOUT,
    ) {
        Ok((true, out, _)) => {
            for (sha, files) in fold_test_files(&out) {
                eprintln!(
                    "pr-push: fold merge {sha} touched test files: {}. A clean textual merge can still break a contract these assert. The fold is not done until CI runs them green: `fno do pr wait <pr> --until settled --expect-head HEAD`.",
                    files.join(", ")
                );
            }
        }
        _ => eprintln!("pr-push: the fold test-file read failed; no fold notice this push"),
    }

    // (5b3) A fold that put an inline `mod tests {` back over a file whose
    // tests main already moved to a `#[path]` include. Refused: the fold keeps
    // main's include and ports only the test fns main lacks. A read failure
    // says so and goes on, since the git reads here only feed this check.
    match run_labeled(
        "pr-push",
        &git,
        &[
            "diff",
            "--name-only",
            "--diff-filter=M",
            base.as_str(),
            "HEAD",
            "--",
            "*.rs",
        ],
        &cwd,
        READ_TIMEOUT,
    ) {
        Ok((true, out, _)) => {
            let show = |rev: &str, path: &str| match run_labeled(
                "pr-push",
                &git,
                &["show", &format!("{rev}:{path}")],
                &cwd,
                READ_TIMEOUT,
            ) {
                Ok((true, body, _)) => Some(body),
                _ => None,
            };
            let mut refused = false;
            for path in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let (Some(main_src), Some(head_src)) = (show(&base, path), show("HEAD", path))
                else {
                    continue;
                };
                let Some(include) = main_tests_include(&main_src) else {
                    continue;
                };
                if !has_inline_tests(&head_src) {
                    continue;
                }
                let dir = Path::new(path).parent().unwrap_or(Path::new(""));
                let main_tests = show(&base, &dir.join(&include).to_string_lossy())
                    .map(|t| test_fn_names(&t))
                    .unwrap_or_default();
                let missing: Vec<String> = test_fn_names(&head_src)
                    .difference(&main_tests)
                    .cloned()
                    .collect();
                let delta = if missing.is_empty() {
                    "main's file already has every inline test fn: drop the inline module"
                        .to_string()
                } else {
                    format!("port only these fns main lacks: {}", missing.join(", "))
                };
                eprintln!(
                    "pr-push: refusing: {path} has an inline `mod tests {{` but {base} moved its tests to {include}. Keep main's `#[path]` include; {delta}."
                );
                refused = true;
            }
            if refused {
                return 3;
            }
        }
        _ => eprintln!("pr-push: the inline-tests read failed; no inline-tests check this push"),
    }

    // (5c) The configured test cap, the same gate the guards workflow runs in
    // CI with its own `--max-net 0`. The cap is `[test] max_net_new` in
    // .fno/config.toml; unset means no cap, so a repo that never opted in
    // adds tests freely. Refusing here moves the fix one round earlier: a
    // breach used to surface as a red main only after both runs had spent.
    if let Err(gate) = crate::test_delta::shrink_only_gate(
        &git,
        &cwd,
        base.as_str(),
        crate::test_delta::max_net_new(&cwd),
    ) {
        match gate {
            crate::test_delta::ShrinkGate::OverCap(msg)
            | crate::test_delta::ShrinkGate::Table(msg) => {
                eprintln!("pr-push: refusing: {msg}");
                return 3;
            }
            crate::test_delta::ShrinkGate::Diff(msg) => {
                eprintln!("pr-push: could not read the test delta ({msg}); nothing pushed");
                return 4;
            }
        }
    }

    // (5d) The scoped test-delta gate, the same `--scopes
    // docs/test-audit/scopes.tsv` table the guards workflow reads in CI.
    // Scope G3 caps net additions over plan/lead/review/pr_/eval paths, so a
    // branch that exceeds its cap passes the unscoped cap and dies only in
    // CI without this. A malformed table refuses too: a cap
    // that cannot be read is never read as no cap, and CI would refuse the
    // same branch one full round later.
    if let Err(gate) = crate::test_delta::scoped_gate(&git, &cwd, base.as_str(), "HEAD") {
        match gate {
            crate::test_delta::ShrinkGate::OverCap(msg)
            | crate::test_delta::ShrinkGate::Table(msg) => {
                eprintln!("pr-push: refusing: {msg}");
                return 3;
            }
            crate::test_delta::ShrinkGate::Diff(msg) => {
                eprintln!("pr-push: could not read the scope delta ({msg}); nothing pushed");
                return 4;
            }
        }
    }

    // (6) The fetched remote head of the TARGET branch, read BEFORE
    // preflight: a doomed push must not first spend a rehearsal of up to an
    // hour. This is the head both the lease and the in-flight read pin to;
    // `@{u}` is wrong for both - a branch born off origin/main tracks main
    // until its first command push re-points the upstream, and main's checks
    // would read as this branch's runs. A target with no remote branch
    // has an empty head: first push, nothing in flight, no lease.
    let remote_ref = format!("origin/{target}");
    let remote_head = run_labeled(
        "pr-push",
        &git,
        &["rev-parse", "--verify", "--quiet", remote_ref.as_str()],
        &cwd,
        READ_TIMEOUT,
    )
    .map(|(ok, out, _)| {
        if ok {
            out.trim().to_string()
        } else {
            String::new()
        }
    })
    .unwrap_or_default();
    // A push that would move nothing is said and skipped before the
    // in-flight read: the remote branch already points at this HEAD, so
    // there is no run to wait on and none to cancel (law d-7347a286 stays
    // for real pushes), and no preflight is spent rehearsing an identity.
    if integrate == "none" && !remote_head.is_empty() {
        let local_head = run_labeled("pr-push", &git, &["rev-parse", "HEAD"], &cwd, READ_TIMEOUT)
            .map(|(ok, out, _)| {
                if ok {
                    out.trim().to_string()
                } else {
                    String::new()
                }
            })
            .unwrap_or_default();
        if local_head == remote_head {
            let sha = run_labeled(
                "pr-push",
                &git,
                &["rev-parse", "--short", "HEAD"],
                &cwd,
                READ_TIMEOUT,
            )
            .map(|(_, out, _)| out.trim().to_string())
            .unwrap_or_default();
            println!(
                "pr-push: {base} behind-before={before} behind-after={after} \
                 integrate=none sha={sha} ref=refs/heads/{target} pushed=0 nothing to push"
            );
            return 3;
        }
    }
    let mut lease = None;
    if !remote_head.is_empty() {
        // Patch equivalence: the remote branch may only be replaced when
        // every commit on it has a patch-equivalent in the rebased HEAD
        // (--cherry-pick drops those pairs from the right-only listing).
        // Run before the lease, so main's commits are already ancestors of
        // HEAD and a GitHub "Update branch" merge is handled too.
        let (ok, out, err) = read_remote(
            &git,
            &cwd,
            &[
                "log",
                "--cherry-pick",
                "--right-only",
                "--no-merges",
                "--format=%h",
                &format!("HEAD...{remote_head}"),
            ],
        );
        if !ok {
            return compare_fail(&remote_ref, &err);
        }
        let remote_only = out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !remote_only.is_empty() {
            return remote_only_refusal(&remote_ref, &target, &remote_only);
        }
        // A merge commit has no patch to pair: --no-merges skips it, so a
        // merge whose tree holds hand-resolved content (a web-UI conflict
        // resolution, manual edits folded into the merge) reads as empty
        // and the lease would delete that content. A merge survives only
        // when its tree equals the automatic merge of its parents, which
        // proves it introduces nothing of its own.
        let (ok, out, err) = read_remote(
            &git,
            &cwd,
            &[
                "log",
                "--right-only",
                "--format=%H %P",
                "--merges",
                &format!("HEAD...{remote_head}"),
            ],
        );
        if !ok {
            return compare_fail(&remote_ref, &err);
        }
        for row in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let mut fields = row.split_whitespace();
            let sha = match fields.next() {
                Some(sha) => sha.to_string(),
                None => continue,
            };
            let parents: Vec<&str> = fields.collect();
            if parents.len() != 2 {
                return remote_only_refusal(&remote_ref, &target, &format!("merge {sha}"));
            }
            let (ok, mout, merr) = read_remote(
                &git,
                &cwd,
                &["merge-tree", "--write-tree", parents[0], parents[1]],
            );
            let auto = mout.lines().next().unwrap_or("").trim().to_string();
            if auto.is_empty() {
                // No tree answer at all (an old git without --write-tree):
                // the merge cannot be validated, so nothing is pushed.
                return compare_fail(&remote_ref, &merr);
            }
            if !ok {
                return remote_only_refusal(
                    &remote_ref,
                    &target,
                    &format!("the hand-resolved merge {sha}"),
                );
            }
            let (ok, tout, terr) =
                read_remote(&git, &cwd, &["rev-parse", &format!("{sha}^{{tree}}")]);
            if !ok {
                return compare_fail(&remote_ref, &terr);
            }
            if tout.trim() != auto {
                return remote_only_refusal(
                    &remote_ref,
                    &target,
                    &format!("the hand-resolved merge {sha}"),
                );
            }
        }
        lease = Some(remote_head.clone());
    }

    let ctx = PushCtx {
        git_bin: git.clone(),
        gh_bin: a.gh_bin.clone(),
        fno_bin: a.fno_bin.clone(),
        cwd: cwd.clone(),
        stamps_dir: a.stamps_dir.clone(),
        force: a.force,
        lease,
        remote_branch: Some(target.clone()),
        source: None,
        unattended: a.unattended,
    };

    // (7) Read the in-flight state before preflight: a doomed push must not
    // first spend a rehearsal of up to an hour.
    if !a.force {
        match in_flight(&ctx, &branch, &remote_head) {
            // A red head's stale run belongs to guarded_push: fall through so
            // it cancels, journals, and pushes. Only a live run refuses here.
            Ok(Some(flight)) if !flight.red => {
                eprintln!(
                    "pr-push: a run is in flight on the remote head, nothing pushed: \
                     check '{}' job {}. {}",
                    flight.check,
                    flight.job.as_deref().unwrap_or("?"),
                    in_flight_hint()
                );
                return 2;
            }
            Ok(_) => {}
            Err(msg) => {
                eprintln!("pr-push: could not read checks ({msg}); nothing pushed");
                return 4;
            }
        }
    }

    // (8) Preflight.
    let (mut mode, mut preflight_ok) = if a.preflight {
        match resolve_preflight_runner(&git, &cwd) {
            Some(runner) => {
                let runner_str = runner.to_string_lossy().into_owned();
                let script = runner_str.as_str();
                let read = crate::loopcheck::bounded_read(
                    script.as_ref(),
                    &[],
                    &cwd,
                    PREFLIGHT_READ,
                    PREFLIGHT_TIMEOUT,
                );
                match read {
                    Ok(out) => {
                        let err = String::from_utf8_lossy(&out.stderr_tail).into_owned();
                        if out.status.success() {
                            (PreflightMode::Full, true)
                        } else {
                            eprintln!("pr-push: preflight is red; nothing pushed");
                            if !err.is_empty() {
                                eprint!("{err}");
                            }
                            (PreflightMode::Full, false)
                        }
                    }
                    Err(err) => {
                        // A kill at the bound is a slow queue, not a broken
                        // environment. Name the leg and the escape hatch, so
                        // a timeout never renders as spawn-failed again.
                        if let Some(bound) = err.timeout_bound() {
                            eprintln!("{}", timeout_line(bound));
                        } else {
                            eprintln!("pr-push: preflight could not run; nothing pushed");
                        }
                        eprintln!(
                            "{}",
                            crate::loopcheck::bounded_read_diagnostic(PREFLIGHT_READ, &err)
                                .replacen("loop-check: ", "", 1)
                        );
                        (PreflightMode::Full, false)
                    }
                }
            }
            None => (PreflightMode::Absent, true),
        }
    } else if let Some((m, ok, report)) = fmt_gate(&git, &cwd, &base) {
        if matches!(m, PreflightMode::Unfinished) {
            eprintln!("pr-push: cargo fmt --check did not complete; nothing pushed");
            eprint!("{report}");
            return 4;
        }
        if !ok {
            eprintln!("pr-push: cargo fmt --check is red; nothing pushed");
            eprint!("{report}");
        }
        (m, ok)
    } else {
        (PreflightMode::Skipped, true)
    };
    // The doc gates are a push obligation on any diff that touches `docs/`,
    // the full rehearsal or not. `preflight.sh` runs no shipped-text guard, so
    // gating only the focused path would leave an opted-in push one CI round
    // short.
    if let Some((m, ok, report)) = docs_gate(&git, &cwd, &base) {
        if !ok {
            eprintln!("pr-push: the doc gates are red; nothing pushed");
            eprint!("{report}");
        }
        if !matches!(mode, PreflightMode::Full) {
            mode = m;
        }
        preflight_ok = preflight_ok && ok;
    }
    if !preflight_ok {
        return 1;
    }
    // A check the deadline cut off reports no red, so it must not push either.
    if crate::bounded_cmd::push_deadline_spent() {
        eprintln!("pr-push: the deadline ran out before the checks finished; nothing pushed");
        return 4;
    }

    // (9) In-flight read + the push, leased against the fetched remote sha
    // when the branch was rebased.
    let outcome = guarded_push(&ctx, &remote_head);
    match outcome {
        PushOutcome::Pushed {
            sha,
            ci,
            remote_branch,
        } => {
            emit_landed(&ctx, &remote_branch);
            println!(
                "pr-push: {base} behind-before={before} behind-after={after} integrate={integrate} \
                 preflight={} ci={ci} sha={sha} ref=refs/heads/{remote_branch} pushed=1",
                mode.label()
            );
            stamp_guard(&ctx, &remote_branch);
            0
        }
        PushOutcome::InFlight { check, job } => {
            eprintln!(
                "pr-push: a run is in flight on the remote head, nothing pushed: \
                 check '{check}' job {}. {}",
                job.as_deref().unwrap_or("?"),
                in_flight_hint()
            );
            2
        }
        PushOutcome::Unreadable(msg) => {
            eprintln!("pr-push: could not re-read checks ({msg}); nothing pushed");
            4
        }
        PushOutcome::PushFailed(err) => {
            eprintln!("pr-push: the push failed: {}", err.trim());
            // git's own words when no credential helper answered it.
            if err.contains("could not read Username") {
                if let Some(note) = crate::codex_daemon_login::worker_note() {
                    eprintln!("pr-push: {note}");
                }
            }
            4
        }
    }
}

#[cfg(test)]
#[path = "pr_push_tests.rs"]
mod tests;
