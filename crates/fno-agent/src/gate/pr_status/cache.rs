//! The status coalescing cache and the status door: one row per
//! (repo, PR, head), flock-protected, refreshed at most once per TTL, served
//! degraded inside a fleet backoff. Ported from `fno.pr._cache`.
//!
//! Code default, deliberately not operator config: TTL 60s, and a settled
//! row serves a head-pinned caller for the settled TTL instead. Env
//! overrides exist for tests and one-off tuning: FNO_PR_STATUS_TTL,
//! FNO_PR_STATUS_SETTLED_TTL, FNO_PR_STATUS_CACHE_DIR.

use super::compose::{serve_notes, verdict_line};
use super::runs_fingerprint::RunsFingerprint;
use super::RestReason;
use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::pr_status_facts::{GhProbe, GhReply};
use serde_json::{json, Value};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// One status read must not become a hundred gh calls; the counting probe
/// feeds the spend note.
pub(crate) struct CountingProbe<P: GhProbe> {
    pub(crate) inner: P,
    pub(crate) calls: AtomicUsize,
}

impl<P: GhProbe> GhProbe for CountingProbe<P> {
    fn run_gh(&self, cwd: &Path, args: &[String]) -> Result<(bool, String, String), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.run_gh(cwd, args)
    }

    fn run_gh_batch(&self, cwd: &Path, calls: &[Vec<String>]) -> Vec<GhReply> {
        self.calls.fetch_add(calls.len(), Ordering::SeqCst);
        self.inner.run_gh_batch(cwd, calls)
    }
}

pub(crate) fn ttl() -> u64 {
    let raw = std::env::var("FNO_PR_STATUS_TTL").unwrap_or_default();
    raw.parse::<u64>().map(|v| v.max(1)).unwrap_or(60)
}

/// How long a settled GREEN row serves the head-pinned poll path. A row
/// minted for head H carries a concluded verdict whose fix can only arrive
/// as a new head (a push mints a new key and misses at once), so a PR's
/// review/merge plateau costs one refresh per settled TTL instead of one
/// per TTL. The spend journal names this plateau the fleet's top spender
/// (2026-11-03: `do pr` at 60 percent of live requests, most rows
/// re-reading settled heads every 60 s). A settled RED row is exactly the
/// state an operator pokes with a check re-run on the same head, so it
/// keeps the short TTL. One head change misses no key: a body edit re-fires
/// the guards at H itself, so a plateau serve re-checks the row's runs
/// fingerprint (one conditional listing read) and busts on a newer run.
const SETTLED_TTL_S: u64 = 600;

fn settled_ttl() -> u64 {
    let raw = std::env::var("FNO_PR_STATUS_SETTLED_TTL").unwrap_or_default();
    raw.parse::<u64>()
        .map(|v| v.max(1))
        .unwrap_or(SETTLED_TTL_S)
}

/// The age one row answers under. `pinned` marks a caller bound to the
/// row's head (the wait's `require_head`, or a read that just minted the
/// key from its own head read): it may take the settled long TTL. An
/// unpinned read - the human status command, which wants the PR's current
/// truth whatever the head - keeps the short TTL.
fn row_ttl(row: &Value, pinned: bool) -> f64 {
    let out = row.get("output");
    let settled = out.and_then(|o| o.get("settled")).and_then(Value::as_bool) == Some(true);
    let green = out.and_then(|o| o.get("green")).and_then(Value::as_bool) == Some(true);
    if pinned && settled && green {
        settled_ttl() as f64
    } else {
        ttl() as f64
    }
}

/// The one dir resolver: the shared config helper already folds the env
/// override and the state root; the door hands it the payload's cwd.
fn cache_dir(cwd: &Path) -> Option<PathBuf> {
    crate::agents_config::pr_status_cache_dir(cwd)
}

/// A row's `{ts, exit, output}` or None: a corrupt row is a miss, never an
/// error (the network read is the truth).
fn read_row(dir: &Path, key: &str) -> Option<Value> {
    let path = crate::state_layout_home::cache_read(&dir.join(format!("{key}.json")));
    let row = std::fs::read_to_string(path).ok()?;
    let parsed: Value = serde_json::from_str(&row).ok()?;
    if parsed.is_object() {
        Some(parsed)
    } else {
        None
    }
}

/// A numeric row field through the finite-or-zero guard.
fn num(row: &Value, key: &str) -> f64 {
    row.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

/// Every row file for (slug_key, pr), newest mtime first.
fn rows_newest_first(dir: &Path, slug_key: &str, pr: &str) -> Vec<PathBuf> {
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let prefix = format!("{slug_key}-{pr}-");
    for dir in crate::state_layout_home::cache_read_dirs(dir) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with(&prefix) && name.ends_with(".json") {
                if let Ok(meta) = entry.metadata() {
                    if let Ok(mtime) = meta.modified() {
                        candidates.push((mtime, path));
                    }
                }
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().map(|(_, p)| p).collect()
}

fn write_row(dir: &Path, key: &str, row: &Value) {
    let p = dir.join(format!("{key}.json"));
    let tmp = p.with_extension("tmp");
    if std::fs::File::create(&tmp)
        .ok()
        .and_then(|mut f| f.write_all(row.to_string().as_bytes()).ok())
        .is_some()
    {
        let _ = std::fs::rename(&tmp, &p);
    }
}

/// Print one cached row, degraded to unknown when `stale`, and answer the
/// command's exit code; None when the row is not servable (empty output or a
/// foreign schema: a miss, checked before any write).
fn serve(row: &Value, stale: bool) -> Option<(i32, String, String)> {
    let mut out = row.get("output").cloned().unwrap_or(Value::Null);
    if row
        .pointer("/checkout_repo")
        .and_then(Value::as_str)
        .is_none()
        || out.as_object().is_none_or(|out| out.is_empty())
    {
        return None;
    }
    let exit_raw = row.get("exit");
    let code = match exit_raw {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(-2) as i32,
        _ => return None,
    };
    if code < 0 {
        return None;
    }
    let head_unverified = row.get("head_unverified").and_then(Value::as_bool) == Some(true);
    if stale || head_unverified {
        let mut stripped = json!({"output": out});
        without_publisher_gates(&mut stripped);
        out = stripped
            .pointer_mut("/output")
            .map(Value::take)
            .unwrap_or_default();
    }

    let (code, degraded) = if stale || head_unverified {
        (
            3,
            json!({
                "stale_verdict": out.get("verdict").cloned().unwrap_or(Value::Null),
                "verdict": "unknown",
                "green": false,
                "settled": false,
                "ready": false,
                "ready_blockers": ["status_stale"],
                "stale_reason": "cached row past its window; degraded to unknown, not a verdict",
            }),
        )
    } else {
        (code, Value::Null)
    };
    if degraded.is_object() {
        for (k, v) in degraded.as_object().unwrap() {
            out[k] = v.clone();
        }
        if let Some(obj) = out.as_object_mut() {
            obj.remove("failures");
            if let Some(decision) = obj.get_mut("merge_decision").and_then(Value::as_object_mut) {
                decision.remove("warnings");
            }
        }
    }
    out["cached"] = json!(true);
    let ts = num(row, "ts");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    out["cached_age_seconds"] = if ts > 0.0 {
        json!(((now - ts) as i64).max(0))
    } else {
        Value::Null
    };
    out["cached_at"] = if ts > 0.0 {
        json!(chrono::DateTime::from_timestamp(ts as i64, 0)
            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()))
    } else {
        Value::Null
    };
    let stdout = format!("{}\n", serde_json::to_string(&out).unwrap_or_default());
    let mut stderr = vec![verdict_line(&out)];
    stderr.extend(serve_notes(&out));
    Some((code, stdout, stderr.join("\n")))
}

/// The outage-class head-read refusal's answer. A newest row degraded rides
/// the outage out; `--refresh` bought one live read, so no row answers and
/// the caller falls through to the live read. The flag's contract is one
/// live read, never a stale row served as unknown.
fn outage_serve(refresh: bool, row: Option<Value>) -> Option<(i32, String, String)> {
    if refresh {
        return None;
    }
    row.and_then(|row| serve(&row, true))
}

// ---------------------------------------------------------------------------
// The status door
// ---------------------------------------------------------------------------

/// The status door: one op dispatch for the command's stdin payload. Only
/// `status-read` today; the wait, logs, and ci ops land with their ports.
pub(crate) fn run_door(op: &str, payload: &Value) -> (i32, String, String) {
    match op {
        "status-read" => status_read(payload),
        "status-wait" => super::wait::run_wait(payload),
        "status-logs" => super::logs::run_logs_door(payload),
        "status-ci" => super::status_ci(payload),
        _ => (2, String::new(), format!("unknown status door op {op}\n")),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// The repo the operand named (a URL or `owner/repo#n`, or `--repo`).
pub(crate) fn payload_repo(payload: &Value) -> Option<String> {
    payload["repo"]
        .as_str()
        .filter(|r| !r.is_empty())
        .map(str::to_owned)
}

fn status_read(payload: &Value) -> (i32, String, String) {
    let cwd_str = payload.get("cwd").and_then(Value::as_str).unwrap_or("");
    let cwd = Path::new(cwd_str);
    let pr = match super::lists::operand_pr_number(payload, cwd, "fno do pr status") {
        Ok(pr) => pr,
        Err(reason) => {
            let (_code, out, lines) = super::compose::error_payload("0", &reason);
            let stdout = format!("{}\n", serde_json::to_string(&out).unwrap_or_default());
            return (4, stdout, format!("{}\n", lines.join("\n")));
        }
    };
    let refresh = payload
        .get("refresh")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // The command's readers act on `ready` and the local gates, so it composes
    // here and never serves a peer's row. The session node's PR repo pins the
    // read: the repo the node's rows record for THIS pr, so a cross-repo
    // additional_prs row pins its own repo and a number no row names keeps
    // the ambient origin.
    let session_repo = payload_repo(payload)
        .or_else(|| crate::gate::loopcheck::pr_read::session_node_pr_repo(cwd, pr));
    let deadline_s = payload["deadline_s"].as_u64().unwrap_or(0);
    let (mut code, mut out, mut stderr_lines, calls) = bounded_status(
        cwd_str,
        pr,
        refresh,
        session_repo,
        std::time::Duration::from_secs(deadline_s),
    );
    // The pinned read: `--expect-head SHA` (or `HEAD`, the checkout's own
    // sha, read free from git) refuses any answer about another head
    // (exit 6) instead of settling the question against whatever commit the
    // PR happens to point at. A failed read answered nothing, so the error
    // exit and its reason line stand; the pin has nothing to refuse.
    let pin = match super::wait::resolve_expect_head(payload) {
        super::wait::ExpectHead::None => None,
        super::wait::ExpectHead::Sha(sha) => Some(sha),
        super::wait::ExpectHead::LocalUnresolved => {
            // The machine contract is one JSON line on stdout at every exit;
            // the error shape is the payload a refused read prints.
            let payload = super::compose::error_payload(
                &pr.to_string(),
                &super::RestReason::new(
                    "--expect-head HEAD cannot resolve in this checkout; \
                     run it from the worktree that holds the commit",
                    "",
                ),
            );
            let stdout = format!(
                "{}\n",
                serde_json::to_string(&payload.1).unwrap_or_default()
            );
            return (4, stdout, format!("{}\n", payload.2.join("\n")));
        }
    };
    let mut mismatch = None;
    if let Some(expected) = pin {
        if out.get("verdict").and_then(Value::as_str) != Some("error") {
            if let Some(obj) = out.as_object_mut() {
                mismatch = super::compose::apply_expect_head(obj, &expected);
            }
        }
    }
    if let Some(note) = &mismatch {
        code = 6;
        // The verdict line was composed before the pin: re-emit it from the
        // mutated payload so the stderr grep reads the pinned answer.
        if let Some(first) = stderr_lines.first_mut() {
            *first = super::compose::verdict_line(&out);
        }
        stderr_lines.push(note.clone());
    }
    let snap = crate::gh_budget::snapshot(&crate::gh_budget::ledger_path(), now_ms());
    let mut stderr = stderr_lines.join("\n");
    if !stderr.is_empty() {
        stderr.push('\n');
    }
    stderr.push_str(&format!(
        "note: {calls} gh call(s) this invocation, fleet budget {} of {} points in the last 60s{}\n",
        snap.points_60s,
        snap.cap,
        format!(
            "{}{}",
            crate::gh_etag::note_suffix(),
            crate::gh_poller::note_suffix()
        )
    ));
    let stdout = format!("{}\n", serde_json::to_string(&out).unwrap_or_default());
    (code, stdout, stderr)
}

/// The status command's bounded read. A cold read is ~30 sequential gh
/// subprocesses and runs past a minute under fleet load, so past `deadline`
/// (zero means unbounded: a warmer run and any request that omits deadline_s)
/// the caller gets the newest row degraded to `status_slow`, and a detached
/// copy of this command finishes the read into the cache for the next ask.
fn bounded_status(
    cwd_str: &str,
    pr: u64,
    refresh: bool,
    session_repo: Option<String>,
    deadline: std::time::Duration,
) -> (i32, Value, Vec<String>, usize) {
    if deadline.is_zero() {
        return cached_status_in(cwd_str, pr, refresh, None, false, session_repo.as_deref());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let owned_cwd = cwd_str.to_string();
    let repo = session_repo.clone();
    let inherited = crate::runtime::arm_pass::Pass::capture();
    std::thread::spawn(move || {
        let _pass = inherited
            .clone()
            .map(crate::runtime::arm_pass::Pass::inherit);
        let answer = cached_status_in(&owned_cwd, pr, refresh, None, false, repo.as_deref());
        // The receiver is gone once the deadline passed; nobody reads this.
        tx.send(answer).ok();
    });
    if let Ok(answer) = rx.recv_timeout(deadline) {
        return answer;
    }
    let cwd = Path::new(cwd_str);
    let slug = session_repo.or_else(|| git_slug(cwd)).unwrap_or_default();
    let slug_key = slug.replace('/', "--");
    let dir = cache_dir(cwd).unwrap_or_default();
    let warming = start_warmer(&dir, &slug_key, cwd, pr);
    let reason = format!(
        "the live read passed {}s; {}",
        deadline.as_secs(),
        if warming {
            "a background read is filling the cache, ask again in about a minute"
        } else {
            "a background read is already filling the cache"
        }
    );
    let (code, stdout, stderr) = unknown_serve(&dir, "", &slug_key, pr, "status_slow", &reason);
    let out = serde_json::from_str::<Value>(stdout.trim()).unwrap_or_else(|_| json!({}));
    (code, out, stderr.lines().map(str::to_string).collect(), 0)
}

/// Spawn the detached unbounded copy of this status read, at most one per
/// PR per two minutes (a marker file's mtime is the guard). True when this
/// call started it.
fn start_warmer(dir: &Path, slug_key: &str, cwd: &Path, pr: u64) -> bool {
    use std::os::unix::process::CommandExt as _;
    const WARM_WINDOW_S: u64 = 120;
    if dir.as_os_str().is_empty() {
        return false;
    }
    let marker = dir.join(format!("{slug_key}-{pr}.warm"));
    let fresh = std::fs::metadata(&marker)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() < WARM_WINDOW_S);
    if fresh {
        return false;
    }
    let exe = crate::agent_binary::resolve();
    if std::fs::write(&marker, b"").is_err() {
        return false;
    }
    warmer_command(exe, cwd, &slug_key.replace("--", "/"), pr)
        .process_group(0)
        .spawn()
        .is_ok()
}

fn warmer_command(exe: PathBuf, cwd: &Path, slug: &str, pr: u64) -> std::process::Command {
    let mut command = std::process::Command::new(exe);
    command
        .args([
            "do",
            "pr",
            "status",
            &format!("{slug}#{pr}"),
            "--refresh",
            "--no-deadline",
        ])
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::old_spelling::hand_over(&mut command);
    command
}

/// `cached_status_in`: the coalescing chokepoint. Head-keyed rows, one live
/// read per TTL under the per-key flock, and the fail-closed stale serve
/// when the head read itself refuses on a class no route can answer (a
/// rate-limit refusal goes live through the route chain instead).
/// `head_read` is the caller's own light head read (the wait's per tick):
/// a complete block is both the fresh-serve guard and the key material, so
/// the tick spends the read once; a refused read (empty sha) guards with a
/// sha no row can carry; None is the self-reading status command.
/// The slug pin (`repo`, the session node's PR repo) outranks the ambient
/// origin, so a node whose pr_url names another repo reads - and
/// cache-keys - THAT repo's PR. `follow` switches the shared-row follow:
/// only the callers that read the verdict and the settled flag follow a
/// peer poller.
pub(crate) fn cached_status_in(
    cwd_str: &str,
    pr: u64,
    refresh: bool,
    head_read: Option<&Value>,
    follow: bool,
    repo: Option<&str>,
) -> (i32, Value, Vec<String>, usize) {
    let cwd = Path::new(cwd_str);
    // The slug resolves once here; the reader never runs git. No repo
    // context: serve uncached rather than key every caller onto one row.
    // A pinned repo (the session node's pr_url) outranks the ambient origin.
    let slug = repo
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| git_slug(cwd));
    let (Some(slug), true) = (slug, pr > 0) else {
        let probe = fresh_probe();
        let (code, out, lines) = super::status_payload(&probe, cwd, pr, None, "", None, None);
        return (code, out, lines, probe.calls.load(Ordering::SeqCst));
    };
    let slug_key = slug.replace('/', "--");
    let Some(dir) = cache_dir(cwd) else {
        let probe = fresh_probe();
        let (code, out, lines) = super::status_payload(&probe, cwd, pr, None, &slug, None, None);
        return (code, out, lines, probe.calls.load(Ordering::SeqCst));
    };
    let _ = std::fs::create_dir_all(&dir);
    let now = now_secs();
    // The pre-network serve: any row for (slug, pr) younger than the TTL
    // answers with ZERO gh calls, the key-minting head read included. The
    // per-tick head check it replaces was the read that kept a cache "hit"
    // at ~6 calls; a head that moves mid-window is noticed one TTL late,
    // which is the freshness contract the TTL already sells. `refresh` is
    // the escape hatch. A caller that names a head is answered only by a
    // row minted for that head, so a push never hands the wait the old
    // head's settled record; a refused caller read names an empty sha,
    // which no row carries.
    let require_head =
        head_read.map(|block| block.get("head_sha").and_then(Value::as_str).unwrap_or(""));
    // The validation probe exists before the pre-network serve so a
    // settled-plateau serve can spend its one conditional fingerprint check
    // and the spend note still reports the real count.
    let probe = fresh_probe();
    if !refresh {
        if let Some(answer) = fresh_serve(
            &probe,
            cwd,
            &dir,
            &slug,
            &slug_key,
            &pr.to_string(),
            now,
            require_head,
        ) {
            return into_answer(answer, probe.calls.load(Ordering::SeqCst));
        }
        if let Some(answer) = follow
            .then(|| follower_serve(&probe, cwd, &dir, &slug, &slug_key, pr, require_head))
            .flatten()
        {
            return into_answer(answer, probe.calls.load(Ordering::SeqCst));
        }
    }
    // The fleet-hold pre-check serve is GONE: a rate-limited read now answers
    // through the route chain (app-token auth swap, then the GraphQL rollup
    // query) inside the same call, so serving the newest cached row degraded
    // here manufactured exactly the "status_stale: secondary rate limit
    // backoff - the check set is unreadable" answer tonight's specimen
    // printed. A refusal that still fails every route is an error naming the
    // routes, never a stale row.
    // The light head read that mints the key. A refusal fails CLOSED: the
    // newest row degraded ONLY on a refusal no route can answer (an outage
    // class, not a rate limit); the loud live read otherwise. A complete
    // caller block is the same read fetched seconds earlier; the reuse
    // keeps the tick at one head call instead of two.
    let head = match head_read {
        Some(block) if require_head.is_some_and(|sha| !sha.is_empty()) => Ok(block.clone()),
        _ => read_head(&probe, cwd, &slug, pr),
    };
    let (head_sha, pr_state, pulls) = match &head {
        Ok(info) => (
            info.get("head_sha")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            info.get("state")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            info.get("pulls").cloned().unwrap_or(Value::Null),
        ),
        Err(reason) => {
            // A rate-limit refusal goes LIVE through the route chain instead
            // of serving a stale row: the app-token auth swap and the
            // GraphQL rollup query answer inside this same call. An outage
            // class (network down, transport refused) keeps the ride-out.
            if !reason.rate_limit_class.is_empty() {
                return live_through(cwd, pr, None, &slug, &dir, "", None, None);
            }
            // --refresh never serves the stale row: the flag bought one live
            // read, so an outage-class refusal on the key-minting read falls
            // through to the loud live read (the same answer the no-row case
            // gives). Without --refresh the degraded row rides the outage out.
            if let Some(answer) = outage_serve(
                refresh,
                newest_row(&dir, &slug_key, &pr.to_string())
                    .filter(|row| checkout_scope_ok(cwd, &slug, row)),
            ) {
                return into_answer(answer, probe.calls.load(Ordering::SeqCst));
            }
            return live_through(cwd, pr, None, &slug, &dir, "", None, None);
        }
    };
    let canonical_repo = canonical_repo(Some(&pulls), &slug);
    // ONE hold probe per read: its verdict feeds both the cache-key material
    // and the payload; the verdict resolves in process from the pulls
    // payload this read already holds.
    let hold_state = if pr_state == "OPEN"
        && git_slug(cwd).is_none_or(|local| {
            crate::backlog::pr_link::same_repo_slug(
                &local,
                &slug,
                &crate::backlog::pr_link::repo_alias_map(Some(cwd)),
            )
        }) {
        Some(super::seams::hold_verdict(cwd, pr, Some(&pulls)))
    } else {
        None
    };
    let key = mint_key(
        cwd,
        pr,
        &head_sha,
        &pr_state,
        &slug_key,
        &hold_state
            .as_ref()
            .map(hold_word)
            .unwrap_or_else(|| "unasked".to_string()),
        &canonical_repo,
    );
    if !refresh {
        if let Some(row) = read_row(&dir, &key) {
            if now - num(&row, "ts") < row_ttl(&row, true)
                && failed_freeze_serves(&row, &pr.to_string(), &slug)
                && !(plateau_serve(&row, true) && !settled_row_current(&probe, cwd, &slug, &row))
            {
                if let Some(answer) = serve(&row, false) {
                    return into_answer(answer, probe.calls.load(Ordering::SeqCst));
                }
            }
        }
    }
    // Miss: the ONE live read under the per-key lock; queued pollers re-read
    // the fresh row after.
    let tries = busy_tries(&dir, &slug_key, pr, refresh);
    let _lock = match miss_lock(&dir, &key, &slug_key, pr, refresh, tries) {
        Ok(MissLock::Acquired(lock)) => Some(lock),
        Ok(MissLock::RefreshUnlocked) => None,
        Ok(MissLock::Unavailable) => {
            return live_through(cwd, pr, None, &slug, &dir, "", Some(&pulls), hold_state);
        }
        Err(answer) => return into_answer(answer, probe.calls.load(Ordering::SeqCst)),
    };
    let prior = read_row(&dir, &key)
        .and_then(|row| row.get("output").cloned())
        .filter(|v| v.is_object());
    if !refresh {
        if let Some(row) = read_row(&dir, &key) {
            if checkout_scope_ok(cwd, &slug, &row)
                && now_secs() - num(&row, "ts") < row_ttl(&row, true)
                && failed_freeze_serves(&row, &pr.to_string(), &slug)
                && !(plateau_serve(&row, true) && !settled_row_current(&probe, cwd, &slug, &row))
            {
                if let Some(answer) = serve(&row, false) {
                    return into_answer(answer, probe.calls.load(Ordering::SeqCst));
                }
            }
        }
    }
    live_through(
        cwd,
        pr,
        prior.as_ref(),
        &slug,
        &dir,
        &key,
        Some(&pulls),
        hold_state,
    )
}

/// The per-key miss lock, or the answer to give when it stays held past its
/// retry bound. `tries` is None for the real bound. A busy lock under
/// `refresh` yields no lock rather than a wait row: the flag bought one live
/// read, so the caller runs its own.
#[derive(Debug)]
enum MissLock {
    Acquired(crate::gh_budget::FileLock),
    RefreshUnlocked,
    Unavailable,
}

/// One try when a cached row can answer in place of the wait. With no row the
/// wait can still end in the holder's answer, and `refresh` never takes a row.
fn busy_tries(dir: &Path, slug_key: &str, pr: u64, refresh: bool) -> Option<u32> {
    (!refresh && newest_row(dir, slug_key, &pr.to_string()).is_some()).then_some(1)
}

fn miss_lock(
    dir: &Path,
    key: &str,
    slug_key: &str,
    pr: u64,
    refresh: bool,
    tries: Option<u32>,
) -> Result<MissLock, (i32, String, String)> {
    let path = dir.join(format!("{key}.lock"));
    let locked = match tries {
        Some(n) => crate::gh_budget::FileLock::try_acquire_with(&path, n, 0),
        None => crate::gh_budget::FileLock::try_acquire(&path),
    };
    match locked {
        Ok(lock) => Ok(MissLock::Acquired(lock)),
        Err(why) if why.starts_with("cannot open ") => Ok(MissLock::Unavailable),
        Err(_) if refresh => Ok(MissLock::RefreshUnlocked),
        Err(why) => Err(contended_serve(dir, key, slug_key, pr, &why)),
    }
}

/// The miss lock stayed held past its retry bound. The answer is a wait, never
/// a panic: the newest row degraded to unknown, or a bare unknown when no row
/// exists. Both read `settled: false`, so a watcher polls again next tick.
fn contended_serve(
    dir: &Path,
    key: &str,
    slug_key: &str,
    pr: u64,
    why: &str,
) -> (i32, String, String) {
    let reason = format!("the status cache lock is busy ({why}); this is no verdict, read again");
    unknown_serve(dir, key, slug_key, pr, "status_lock_busy", &reason)
}

/// An answer that is a wait, never a verdict, named by `blocker`.
fn unknown_serve(
    dir: &Path,
    key: &str,
    slug_key: &str,
    pr: u64,
    blocker: &str,
    reason: &str,
) -> (i32, String, String) {
    let served = read_row(dir, key)
        .or_else(|| newest_row(dir, slug_key, &pr.to_string()))
        .and_then(|row| serve(&row, true));
    let (mut out, stderr) = match served {
        Some((_, stdout, stderr)) => (
            serde_json::from_str::<Value>(stdout.trim()).unwrap_or_else(|_| json!({})),
            stderr,
        ),
        None => (
            json!({"pr": pr.to_string(), "verdict": "unknown", "green": false, "settled": false, "ready": false}),
            String::new(),
        ),
    };
    if let Some(obj) = out.as_object_mut() {
        obj.insert("ready_blockers".into(), json!([blocker]));
    }
    out["stale_reason"] = json!(reason);
    let stdout = format!("{}\n", serde_json::to_string(&out).unwrap_or_default());
    let stderr = format!("{stderr}\nnote: {reason}").trim_start().to_string();
    (3, stdout, stderr)
}

/// A peer host holds the poller lease and shared a row young enough to
/// serve: answer with zero gh calls, and keep the row locally under its key
/// so this host's other processes read it from disk.
fn follower_serve<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    dir: &Path,
    slug: &str,
    slug_key: &str,
    pr: u64,
    require_head: Option<&str>,
) -> Option<(i32, String, String)> {
    let (key, mut row) = crate::gh_poller::follow(dir, slug, pr)?;
    without_publisher_gates(&mut row);
    if key.contains(['/', '\\']) || !serve_head_ok(&row, require_head) {
        return None;
    }
    let pinned = require_head.is_some();
    if plateau_serve(&row, pinned) && !settled_row_current(probe, cwd, slug, &row) {
        return None;
    }
    // The share rides this host's resolved store (`primary` resolves the
    // same configured store the row was published through), so the rebuilt
    // row carries this host's word. An unmarked peer row's freeze verdict
    // transfers; a marked one carries no verdict at all, because
    // `without_publisher_gates` took the merge decision out, so the mark
    // goes with it: storing it would gate this host's callers on a claim
    // the stored payload cannot back.
    let Some(obj) = row.as_object_mut() else {
        return None;
    };
    obj.insert(
        "freeze_store".into(),
        json!(crate::pr_status_facts::freeze_store_word()),
    );
    obj.remove("freeze_read_failed");
    let answer = serve(&row, false)?;
    write_row(dir, &key, &row);
    prune_rows(dir, slug_key, &pr.to_string(), &key);
    Some(answer)
}

/// The fields a peer composed from its own journal, graph and merge config.
/// They say nothing about this host, so a shared row drops them and reads as
/// not ready: the verdict and the check counts are the GitHub facts.
fn without_publisher_gates(row: &mut Value) {
    let Some(out) = row.get_mut("output").and_then(Value::as_object_mut) else {
        return;
    };
    for key in [
        "review_coverage",
        "review_posture",
        "merge_authority",
        "merge_execution",
        "review_activity",
        "dispatch_hold",
        "merge_decision",
        "coverage_waiver",
        "rounds_used",
        "max_rounds",
        "rounds_exhausted",
        "rounds_note",
    ] {
        out.remove(key);
    }
    out.insert("ready".into(), json!(false));
    out.insert("ready_blockers".into(), json!(["status_shared"]));
}

fn fresh_probe() -> CountingProbe<crate::pr_status_facts::RealGhProbe> {
    CountingProbe {
        inner: crate::pr_status_facts::RealGhProbe,
        calls: AtomicUsize::new(0),
    }
}

/// One PR's CI answer alone.
pub(crate) struct CiRead {
    pub(crate) head: String,
    pub(crate) verdict: String,
    pub(crate) settled: bool,
}

/// The CI half of the status read, for a reader that needs the merge preview
/// only on a green PR. It writes no cache row: a row without the preview would
/// answer a reader that wants one. `pulls` is a head read the caller already
/// paid for. None when GitHub did not answer.
pub(crate) fn ci_read(cwd: &Path, slug: &str, pr: u64, pulls: Option<&Value>) -> Option<CiRead> {
    let pr_json = super::read_pr_routes(&fresh_probe(), cwd, slug, pr, pulls).ok()?;
    let view: super::de::ProjectionTail = crate::lenient_de::parse(&pr_json);
    let rollup = view
        .statusCheckRollup
        .as_ref()
        .and_then(Value::as_array)
        .map(|rows| super::generic_ci_rollup(rows))
        .unwrap_or_default();
    let (verdict, _, counts) = super::verdict_for(&rollup);
    let counts: super::de::CountsTail = crate::lenient_de::parse(&counts);
    Some(CiRead {
        head: view.headRefOid.filter(|sha| !sha.is_empty())?,
        settled: verdict != "unknown"
            && counts.total.is_some_and(|n| n > 0)
            && counts.unsettled == Some(0),
        verdict,
    })
}

/// Whether a check still runs at `head`: one conditional read, which replays
/// while no check changed. None when GitHub did not answer.
pub(crate) fn checks_running(cwd: &Path, slug: &str, head: &str) -> Option<bool> {
    #[derive(serde::Deserialize)]
    struct Run {
        status: String,
    }
    #[derive(serde::Deserialize)]
    struct Page {
        check_runs: Vec<Run>,
    }
    let path = format!("repos/{slug}/commits/{head}/check-runs?per_page=100&page=1");
    let (ok, body, _) = fresh_probe().run_gh(cwd, &["api".to_string(), path]).ok()?;
    let page: Page = serde_json::from_str(&body).ok().filter(|_| ok)?;
    Some(page.check_runs.iter().any(|run| run.status != "completed"))
}

pub(crate) fn git_slug(cwd: &Path) -> Option<String> {
    let asked = || {
        fno_proto::git::git_in(cwd)
            .args(["remote", "get-url", "origin"])
            .output_bounded(LOCAL_SECS)
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let url = crate::paths::configured_origin_url(cwd).or_else(asked)?;
    crate::merge_gates::repo_slug_from_origin(&url)
}

/// What the newest stored answer says about a PR, with no network read.
pub(crate) struct CachedFacts {
    pub head: String,
    /// A red this PR can fix: a red made only of outside holds, the pr-hold
    /// aggregate or zero-step CI failures that no commit heals is not one.
    pub red: bool,
    /// Every check on the head has answered.
    pub settled: bool,
    /// The facts two stops are compared on.
    pub world: String,
}

fn fixable_red(out: &Value) -> bool {
    let failed: Vec<String> = out["failures"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|check| check["check"].as_str().map(str::to_string))
        .collect();
    out["verdict"].as_str() == Some("red")
        && !crate::outside_holds::all_outside_holds(&failed)
        && crate::lenient_de::parse::<super::de::CiHoldTail>(out)
            .ci_hold
            .is_none()
        && !no_steps_red(out)
}

/// A red whose every failure row, the truncation row included, proves no job
/// step ran: GitHub started no jobs (a failed billing setup is the common
/// one), so no commit heals it and a finished worker may park. An absent or empty `failures` array, or
/// any entry without the `steps_ran: 0` proof, keeps the red fixable.
fn no_steps_red(out: &Value) -> bool {
    out["failures"].as_array().is_some_and(|rows| {
        !rows.is_empty() && rows.iter().all(|row| row["steps_ran"].as_u64() == Some(0))
    })
}

pub(crate) fn cached_facts(cwd: &Path, pr: u64, repo: Option<&str>) -> Option<CachedFacts> {
    let slug = repo.map(str::to_string).or_else(|| git_slug(cwd))?;
    let row = newest_row(&cache_dir(cwd)?, &slug.replace('/', "--"), &pr.to_string())?;
    if !checkout_scope_ok(cwd, &slug, &row) {
        return None;
    }
    let out = row.pointer("/output")?;
    let fact = |path: &str| out.pointer(path).cloned().unwrap_or_default();
    let head = out["head"].as_str().unwrap_or_default().to_string();
    Some(CachedFacts {
        red: fixable_red(out),
        settled: out["settled"].as_bool() == Some(true),
        world: format!(
            "{head}|{}|{}|{}",
            fact("/pr_state"),
            fact("/verdict"),
            fact("/review_coverage/reviewed_count")
        ),
        head,
    })
}

pub(crate) fn newest_row(dir: &Path, slug_key: &str, pr: &str) -> Option<Value> {
    rows_newest_first(dir, slug_key, pr)
        .into_iter()
        .find_map(|path| {
            let row: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
            row.pointer("/checkout_repo").and_then(Value::as_str)?;
            Some(row)
        })
}

/// The PR's head branch, from a row young enough to serve.
pub(crate) fn fresh_branch(cwd: &Path, pr: u64) -> Option<String> {
    let slug =
        crate::gate::loopcheck::pr_read::session_node_pr_repo(cwd, pr).or_else(|| git_slug(cwd))?;
    let row = newest_row(&cache_dir(cwd)?, &slug.replace('/', "--"), &pr.to_string())?;
    let branch = row.pointer("/branch").and_then(Value::as_str)?;
    (now_secs() - num(&row, "ts") < row_ttl(&row, false) && !branch.is_empty())
        .then(|| branch.to_string())
}

/// A row's head, from the payload it was written from.
fn row_head(row: &Value) -> Option<&str> {
    row.pointer("/output/head").and_then(Value::as_str)
}

/// The head guard on the pre-key serves: a caller that names a head (the
/// wait, from its own light read) is never answered by a row minted for a
/// different one. None (the status command) keeps the zero-network serve.
fn serve_head_ok(row: &Value, require_head: Option<&str>) -> bool {
    match require_head {
        None => true,
        Some(head) => row_head(row) == Some(head),
    }
}

fn checkout_scope_ok(cwd: &Path, slug: &str, row: &Value) -> bool {
    let Some(minted) = row.pointer("/checkout_repo").and_then(Value::as_str) else {
        return false;
    };
    let local = git_slug(cwd).unwrap_or_default();
    let aliases = crate::backlog::pr_link::repo_alias_map(Some(cwd));
    let same = |a: &str, b: &str| crate::backlog::pr_link::same_repo_slug(a, b, &aliases);
    same(minted, slug) || same(minted, &local)
}

/// A row answers only when it was minted under the freeze store this
/// process resolves: a row minted under another store's word, or before
/// rows carried the word, may replay a merge_freeze verdict this store
/// cannot vouch for (a stale blocker once outlived a restart: the cache
/// file survived while the resolved store changed). The key-matched serves
/// need no check - their key digest
/// already carries the word - and the degraded serves replace blockers.
fn freeze_store_ok(row: &Value) -> bool {
    row.pointer("/freeze_store").and_then(Value::as_str)
        == Some(crate::pr_status_facts::freeze_store_word().as_str())
}

/// Whether the composed answer holds an unreadable-freeze blocker: the row's
/// freeze verdict came from a failed read, so the row must not answer a
/// caller whose own read succeeds.
fn payload_freeze_read_failed(out: &Value) -> bool {
    out.pointer("/merge_decision/blockers")
        .and_then(Value::as_array)
        .is_some_and(|blockers| {
            blockers.iter().any(|b| {
                b.pointer("/code").and_then(Value::as_str)
                    == Some(crate::merge_freeze::MERGE_FREEZE_UNREADABLE)
            })
        })
}

/// Whether a row may answer this caller. A row whose freeze read failed
/// (`freeze_read_failed`, stamped at write) answers only a caller whose own
/// freeze verdict is the same unavailable answer the row carries: the walk
/// refused on an unreadable record or an unreadable decision store, and the
/// caller's own fold must refuse the same way. Unmarked rows pass as before.
fn failed_freeze_serves(row: &Value, pr: &str, slug: &str) -> bool {
    if row.pointer("/freeze_read_failed").and_then(Value::as_bool) != Some(true) {
        return true;
    }
    let Ok(pr) = pr.parse::<u64>() else {
        return false;
    };
    crate::merge_freeze::self_verdict_unavailable(pr, Some(slug))
}

fn canonical_repo(pulls: Option<&Value>, fallback: &str) -> String {
    pulls
        .and_then(|p| p.get("html_url"))
        .and_then(Value::as_str)
        .and_then(crate::merge_grant::repo_slug_from_pr_url)
        .unwrap_or_else(|| fallback.to_owned())
}

fn architecture_fresh(cwd: &Path, pr: &str, row: &Value) -> bool {
    if row.pointer("/output/merge_decision").is_none()
        && row.pointer("/output/ready").and_then(Value::as_bool) != Some(true)
    {
        return true;
    }
    let (Some(repo), Some(saved), Some(head)) = (
        row.pointer("/architect/repo").and_then(Value::as_str),
        row.pointer("/architect/material").and_then(Value::as_str),
        row_head(row),
    ) else {
        return false;
    };
    let Ok(pr) = pr.parse() else {
        return false;
    };
    saved == crate::merge_architect::cache_material(cwd, repo, pr, head)
}

/// Whether this serve rides the settled-green plateau: a pinned caller
/// answering a settled green row from the long TTL. The only serve a
/// same-head re-fire can turn into a false settle; pending and unpinned
/// serves keep the one-TTL-late freshness contract and stay zero-network.
fn plateau_serve(row: &Value, pinned: bool) -> bool {
    row_ttl(row, pinned) == settled_ttl() as f64
}

/// Whether a pinned settled-green row may still serve: its recorded runs
/// fingerprint must still be the head's newest run. A row that records no
/// fingerprint (minted before this field, or a PR with no Actions runs)
/// serves as before; the field self-heals on the next live read. A
/// fingerprinted row whose validation read fails or names no runs busts:
/// a serve that cannot check must never answer settled.
fn settled_row_current<P: GhProbe>(probe: &P, cwd: &Path, slug: &str, row: &Value) -> bool {
    let Some(recorded) = row
        .pointer("/output/runs_fingerprint")
        .and_then(RunsFingerprint::from_json)
    else {
        return true;
    };
    let head = row_head(row).unwrap_or("");
    if head.is_empty() {
        return true;
    }
    match live_fingerprint(probe, cwd, slug, head) {
        Some(live) => recorded.matches(&live),
        None => false,
    }
}

/// The head's live runs fingerprint, from the same listing the zero-job
/// scan and the cancel probe read. The read rides the probe, so the real
/// transport answers through the etag door: an unchanged listing replays a
/// 304 and spends no core quota. None when the read fails or carries no
/// runs, which busts the serve instead of vouching for it.
fn live_fingerprint<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    slug: &str,
    head: &str,
) -> Option<RunsFingerprint> {
    let args = vec![
        "api".to_string(),
        format!("repos/{slug}/actions/runs?head_sha={head}&per_page=100"),
    ];
    let (ok, stdout, _stderr) = probe.run_gh(cwd, &args).ok()?;
    if !ok {
        return None;
    }
    let parsed: Value = serde_json::from_str(&stdout).ok()?;
    super::runs_fingerprint::from_runs(&parsed)
}

/// The pre-network serve, head-guarded: the newest (slug, pr) row answers
/// only inside the TTL, only when no head is required or the row was
/// minted for that head, and - on the settled-green plateau - only while
/// the head's newest run is the one the row recorded (the PR 799 fix: a
/// body edit re-fires the guards at the same head, and a row minted before
/// the re-fire must not replay its green over the pending re-run).
fn fresh_serve<P: GhProbe>(
    probe: &P,
    cwd: &Path,
    dir: &Path,
    slug: &str,
    slug_key: &str,
    pr: &str,
    now: f64,
    require_head: Option<&str>,
) -> Option<(i32, String, String)> {
    let row = newest_row(dir, slug_key, pr)?;
    let pinned = require_head.is_some();
    if now - num(&row, "ts") >= row_ttl(&row, pinned) {
        return None;
    }
    if !serve_head_ok(&row, require_head) {
        return None;
    }
    if !freeze_store_ok(&row) || !checkout_scope_ok(cwd, slug, &row) {
        return None;
    }
    if !failed_freeze_serves(&row, pr, slug) {
        return None;
    }
    if !architecture_fresh(cwd, pr, &row) {
        return None;
    }
    if plateau_serve(&row, pinned) && !settled_row_current(probe, cwd, slug, &row) {
        return None;
    }
    serve(&row, false)
}

/// The newest row for `pr` when it is under `max_age_s` old, served with no
/// network; None past that or when nothing resolves, so the caller falls
/// through to the door. For a daemon reader that runs each sweep pass and
/// tolerates an answer as old as the beat that refreshes it. Only a row
/// minted for the checkout's own HEAD serves: a pushed fix misses at once.
pub(crate) fn serve_within(cwd: &str, pr: u64, max_age_s: u64) -> Option<(i32, String, String)> {
    let path = Path::new(cwd);
    let head = super::wait::local_head_sha(path)?;
    let slug = crate::gate::loopcheck::pr_read::session_node_pr_repo(path, pr)
        .filter(|s| !s.is_empty())
        .or_else(|| git_slug(path))?;
    let dir = cache_dir(path)?;
    let (slug_key, pr) = (slug.replace('/', "--"), pr.to_string());
    aged_serve(path, &dir, &slug_key, &pr, now_secs(), max_age_s, &head)
}

/// The nudge ladder's reuse read, and the stamp guard rides here too: a row
/// minted under another freeze store (or before rows carried the stamp)
/// must not answer any status-shaped reader, the ladder's included.
fn aged_serve(
    cwd: &Path,
    dir: &Path,
    slug_key: &str,
    pr: &str,
    now: f64,
    max_age_s: u64,
    head: &str,
) -> Option<(i32, String, String)> {
    let row = newest_row(dir, slug_key, pr)?;
    let slug = slug_key.replace("--", "/");
    if now - num(&row, "ts") >= max_age_s as f64
        || !serve_head_ok(&row, Some(head))
        || !architecture_fresh(cwd, pr, &row)
        || !freeze_store_ok(&row)
        || !failed_freeze_serves(&row, pr, &slug)
        || !checkout_scope_ok(cwd, &slug, &row)
    {
        return None;
    }
    serve(&row, false)
}

/// The light head read behind the wait's cache guard: `read_head`'s block
/// (head sha, state, pulls) with the gh calls it spent, or None when the
/// read refuses (the caller then guards with an empty sha and rides the
/// degraded serve until the read recovers). The slug pin (`repo`, the
/// session node's PR repo) outranks the ambient origin.
pub(crate) fn head_read_in(cwd: &Path, pr: u64, repo: Option<&str>) -> (Option<Value>, usize) {
    let Some(slug) = repo
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| git_slug(cwd))
    else {
        return (None, 0);
    };
    let probe = fresh_probe();
    let block = read_head(&probe, cwd, &slug, pr).ok();
    (block, probe.calls.load(Ordering::SeqCst))
}

/// The wait's cache tick: the newest (slug, pr) row answers only inside the
/// TTL and only when minted for `require_head`, so the head guard that
/// protects the status command serves the wait too - fed a sha the caller
/// read from local git at no cost instead of from GitHub. A settled-plateau
/// serve spends one conditional fingerprint check (an unchanged runs listing
/// replays a 304); every other serve stays zero-network. None sends the
/// caller down the network path. `repo` pins the row key the same way.
pub(crate) fn fresh_tick(
    cwd: &Path,
    pr: u64,
    require_head: Option<&str>,
    repo: Option<&str>,
) -> Option<(i32, Value, Vec<String>, usize)> {
    let slug = repo
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| git_slug(cwd))?;
    let dir = cache_dir(cwd)?;
    let slug_key = slug.replace('/', "--");
    let probe = fresh_probe();
    let answer = fresh_serve(
        &probe,
        cwd,
        &dir,
        &slug,
        &slug_key,
        &pr.to_string(),
        now_secs(),
        require_head,
    )?;
    let (code, payload, lines, calls) = into_answer(answer, probe.calls.load(Ordering::SeqCst));
    Some((code, payload, lines, calls))
}

/// The light read that mints the key: the PR's head sha and state, one call.
/// The full pulls payload rides along so the live read never re-fetches the
/// same PR seconds later (one `pulls/{n}` read per status, not two).
fn read_head<P: GhProbe>(probe: &P, cwd: &Path, slug: &str, pr: u64) -> Result<Value, RestReason> {
    let pulls: Value = match crate::pr_worktree::take_stashed_pulls(pr, slug) {
        Some(pulls) => pulls,
        None => {
            let args = vec!["api".to_string(), format!("repos/{slug}/pulls/{pr}")];
            let (ok, stdout, stderr) = probe.run_gh(cwd, &args).map_err(|e| RestReason {
                text: e,
                rate_limit_class: String::new(),
            })?;
            if !ok {
                return Err(super::rest_reason(probe, cwd, &stderr));
            }
            serde_json::from_str(&stdout).map_err(|e| RestReason {
                text: format!("unparseable PR read: {e}"),
                rate_limit_class: String::new(),
            })?
        }
    };
    let head_sha = pulls
        .pointer("/head/sha")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if head_sha.is_empty() {
        return Err(RestReason {
            text: "the PR read carried no head sha".into(),
            rate_limit_class: String::new(),
        });
    }
    Ok(json!({"head_sha": head_sha, "state": pr_state_word(&pulls), "pulls": pulls}))
}

/// The PR state word the cache rows and the head probe both carry: open
/// reads OPEN; closed with a merge marker reads MERGED; closed otherwise
/// CLOSED. One mapping, two callers - never a second one.
pub(crate) fn pr_state_word(pulls: &Value) -> String {
    match pulls.get("state").and_then(Value::as_str).unwrap_or("") {
        "open" => "OPEN".to_string(),
        "closed" => {
            if pulls.get("merged").and_then(Value::as_bool) == Some(true)
                || pulls.get("merged_at").and_then(Value::as_str).is_some()
            {
                "MERGED".to_string()
            } else {
                "CLOSED".to_string()
            }
        }
        _ => "UNKNOWN".to_string(),
    }
}

/// The cache-key material for a hold verdict: changes whenever the hold
/// changes, so a row written before a hold flip never serves after it.
fn hold_word(verdict: &super::seams::HoldVerdict) -> String {
    match verdict {
        super::seams::HoldVerdict::Clear => "clear".to_string(),
        super::seams::HoldVerdict::Held(reason) => format!("held:{reason}"),
        super::seams::HoldVerdict::Unreadable => "unreadable".to_string(),
    }
}

fn mint_key(
    cwd: &Path,
    pr: u64,
    head_sha: &str,
    pr_state: &str,
    slug_key: &str,
    hold_word: &str,
    canonical_repo: &str,
) -> String {
    let payload = json!({
        "cwd": cwd.display().to_string(),
        "pr": pr,
        "head_sha": head_sha,
        "pr_state": pr_state,
        "slug": slug_key,
        "repo_slug": canonical_repo,
        // The hold probe this read already ran; the key material keeps the
        // hold in the key so a row written before a flip never serves after.
        "hold_probe_word": hold_word,
    });
    let out = crate::pr_status_facts::status_cache_key(&payload);
    if let Some(key) = out
        .get("key")
        .and_then(Value::as_str)
        .filter(|k| !k.is_empty())
    {
        return key.to_string();
    }
    format!(
        "{slug_key}-{pr}-{}",
        head_sha.chars().take(12).collect::<String>()
    )
}

/// The live read the row is written from, plus the write and the prune of
/// superseded heads' rows. A refused read (exit 4) writes nothing. `pulls` is
/// the payload the key-minting head read already fetched; the live read
/// reuses it instead of paying a second `pulls/{n}` call seconds later.
/// `hold_state` is the probe result the key material already used.
fn live_through(
    cwd: &Path,
    pr: u64,
    prior: Option<&Value>,
    slug: &str,
    dir: &Path,
    key: &str,
    pulls: Option<&Value>,
    hold_state: Option<super::seams::HoldVerdict>,
) -> (i32, Value, Vec<String>, usize) {
    let repo = canonical_repo(pulls, slug);
    let head = pulls
        .and_then(|p| p.pointer("/head/sha"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let before = crate::merge_architect::cache_material(cwd, &repo, pr, head);
    let probe = fresh_probe();
    // The merge decision comes last and its git reads are the longest wait, so
    // they start now. An unasked hold means a closed PR or another repo's: the
    // merge decision asks git nothing there.
    let facts = pulls
        .filter(|_| hold_state.is_some())
        .and_then(crate::authorized_merge::facts_from_rest);
    let (code, out, lines) = std::thread::scope(|scope| {
        let warm = facts.as_ref().map(|facts| {
            scope.spawn(crate::runtime::arm_pass::inherit_work(move || {
                crate::authorized_merge::warm_walk(cwd, facts)
            }))
        });
        let answer = super::status_payload(&probe, cwd, pr, prior, slug, pulls, hold_state);
        // Joined by hand, so a warm-up that panics costs the read nothing.
        warm.and_then(|warm| warm.join().ok());
        answer
    });
    let calls = probe.calls.load(Ordering::SeqCst);
    if code == 4 && out.get("rate_limit_class").and_then(Value::as_str) == Some("secondary") {
        // The guard above already named the class. The channel is
        // unattributed: the read rode the gh_run chain, whose auth swap
        // may have moved it between buckets before the refusal survived.
        let _ = crate::gh_budget::record_refusal(
            &crate::gh_budget::ledger_path(),
            now_ms(),
            "secondary",
            "unknown",
        );
    }
    if code != 4 && !key.is_empty() && out.is_object() {
        let material = crate::merge_architect::cache_material(
            cwd,
            &repo,
            pr,
            out.get("head").and_then(Value::as_str).unwrap_or(""),
        );
        if before != material
            || (!head.is_empty() && Some(head) != out.get("head").and_then(Value::as_str))
        {
            return (code, out, lines, calls);
        }
        let freeze_read_failed = payload_freeze_read_failed(&out);
        let row = json!({
            "ts": now_secs(),
            "exit": code,
            "output": out,
            "checkout_repo": git_slug(cwd).unwrap_or_default(),
            "freeze_store": crate::pr_status_facts::freeze_store_word(),
            "freeze_read_failed": freeze_read_failed,
            "architect": {"repo": repo, "material": material},
            "branch": pulls.and_then(|p| p.pointer("/head/ref")),
        });
        write_row(dir, key, &row);
        let slug_key = slug.replace('/', "--");
        prune_rows(dir, &slug_key, &pr.to_string(), key);
        crate::gh_poller::publish(dir, slug, pr, key, &row);
    }
    (code, out, lines, calls)
}

fn prune_rows(dir: &Path, slug_key: &str, pr: &str, keep_key: &str) {
    for path in rows_newest_first(dir, slug_key, pr) {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if stem != keep_key {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn into_answer(answer: (i32, String, String), calls: usize) -> (i32, Value, Vec<String>, usize) {
    let (code, stdout, stderr) = answer;
    let payload = serde_json::from_str::<Value>(stdout.trim()).unwrap_or(Value::Null);
    let lines: Vec<String> = stderr.lines().map(str::to_string).collect();
    (code, payload, lines, calls)
}

#[cfg(test)]
#[path = "cache_tests.rs"]
mod tests;
