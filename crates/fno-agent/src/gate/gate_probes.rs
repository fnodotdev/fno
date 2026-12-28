//! The merge-gate probes the status read used to shell the Python CLI for,
//! in process: base lineage and the merge result. The verdict vocabulary is
//! the commands' own (`ok|stale|unknown`, exit 0|3|4) so the walk's blockers
//! read the same either way, and the commands stay for the operator CLI.

use crate::authorized_merge::{PrFacts, ProbeOutcome};
use crate::backlog::row_facts::RowFacts;
use crate::gh_cache;
use crate::pr_list::parse_origin_slug;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// One bounded subprocess run, `None` when it could not run at all. The
/// Python helpers' `_probe` contract: an unevaluated probe degrades to a
/// breadcrumb, never a traceback.
pub(crate) struct Run {
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

fn read_all<R: std::io::Read>(mut pipe: R) -> String {
    let mut text = String::new();
    let _ = pipe.read_to_string(&mut text);
    text
}

fn probe_run(cmd: &mut Command, timeout: Duration) -> Option<Run> {
    // The fleet budget admits before the spawn: a refused gh probe leaves no
    // child and reads as exit 75 with the ledger line on stderr.
    if let Some(line) = crate::gh_budget::admit_command(cmd) {
        return Some(Run {
            ok: false,
            code: Some(75),
            stdout: String::new(),
            stderr: line,
        });
    }
    let _ = cmd.stdin(std::process::Stdio::null());
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    // Both pipes drain while the child runs: a child blocked on a full pipe
    // never exits, so waiting for the exit before reading would stall every
    // oversized capture to the deadline.
    let mut handles = Vec::new();
    if let Some(s) = child.stdout.take() {
        handles.push((true, std::thread::spawn(move || read_all(s))));
    }
    if let Some(s) = child.stderr.take() {
        handles.push((false, std::thread::spawn(move || read_all(s))));
    }
    let deadline = Instant::now() + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => {
                let _ = child.kill();
                break None;
            }
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    for (is_stdout, handle) in handles {
        if is_stdout {
            stdout = handle.join().unwrap_or_default();
        } else {
            stderr = handle.join().unwrap_or_default();
        }
    }
    Some(Run {
        ok: code == Some(0),
        code,
        stdout,
        stderr,
    })
}

/// The one probe seam, the Python `_probe` shape: run argv, `None` when it
/// could not run (missing tool, timeout). `gh` and `git` both ride it, so
/// tests answer the verdict offline with canned rows.
pub(crate) type RunProbe<'a> = &'a dyn Fn(&[&str], &Path) -> Option<Run>;

fn gh_json(run: RunProbe, cwd: &Path, endpoint: &str) -> Option<Value> {
    let sleep = &mut |secs: u64| std::thread::sleep(std::time::Duration::from_secs(secs));
    let body = gh_api_retried(run, cwd, &["gh", "api", endpoint], sleep)?;
    serde_json::from_str(&body).ok()
}

/// One `gh api` read over the probe seam, retried while GitHub itself is
/// failing. The stdout of the first success, or `None` once the last
/// attempt fails or GitHub refuses: an absent result, never a verdict.
pub(crate) fn gh_api_retried(
    run: RunProbe,
    cwd: &Path,
    argv: &[&str],
    sleep: &mut dyn FnMut(u64),
) -> Option<String> {
    crate::gate::gh_retry::retried_read(
        crate::gate::gh_retry::READ_ATTEMPTS,
        crate::gate::gh_retry::READ_BACKOFF_S,
        sleep,
        || match run(argv, cwd) {
            Some(out) if out.ok => Ok(out.stdout),
            Some(out) => Err(out.stderr),
            None => Err("gh api could not run".to_string()),
        },
        |err: &String| crate::gate::gh_retry::transient(err),
    )
    .ok()
}

fn s_of(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

const PROBE_FAILED: i64 = -1;

/// `(verdict, reason)` for merging a PR whose declared base is `base_ref`,
/// the Python `lineage_verdict` in process. `base_ref` rides the facts the
/// caller already holds, so the base REST read the spawned command paid for is
/// gone. `stale` honors the operator bypass env, recording the same
/// gate-escape the command records.
pub(crate) fn base_lineage(cwd: &Path, facts: &PrFacts, run: RunProbe) -> ProbeOutcome {
    let (verdict, reason) = lineage(cwd, facts, run);
    match verdict.as_str() {
        "stale" if lineage_bypassed() => {
            emit_bypass_escape(facts.number, &reason);
            ProbeOutcome::Clear
        }
        "stale" => ProbeOutcome::Refused(reason),
        "ok" => ProbeOutcome::Clear,
        _ => ProbeOutcome::Inconclusive(reason),
    }
}

fn lineage_bypassed() -> bool {
    std::env::var("FNO_PR_BASE_LINEAGE_OK").ok().as_deref() == Some("stale-acknowledged")
}

fn emit_bypass_escape(pr: u64, reason: &str) {
    let detail = format!("FNO_PR_BASE_LINEAGE_OK=stale-acknowledged (PR {pr}): {reason}");
    let _ = Command::new(crate::scrape::fno_bin())
        .args([
            "doctor",
            "event",
            "gate-escape",
            "other",
            "--pr",
            &pr.to_string(),
        ])
        .args(["--detail", &detail])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

// The origin-slug parser lives once, in pr_list (parse_origin_slug); this
// module's post-merge scan calls the crate copy. The retired gate_probes
// twin's tests moved beside the surviving owner.

fn fetch_ref(cwd: &Path, ref_name: &str, run: RunProbe) -> bool {
    let spec = format!("+refs/heads/{ref_name}:refs/remotes/origin/{ref_name}");
    run(
        &["git", "fetch", "--no-write-fetch-head", "origin", &spec],
        cwd,
    )
    .map(|r| r.ok)
    .unwrap_or(false)
}

/// The commit `origin/<branch>` names now. Read each time, so a read after a
/// fetch sees what the fetch wrote.
fn rev(cwd: &Path, ref_name: &str, run: RunProbe) -> String {
    crate::pr_worktree::ref_from_files(cwd, &format!("refs/remotes/{ref_name}"))
        .or_else(|| {
            run(&["git", "rev-parse", ref_name], cwd)
                .filter(|r| r.ok)
                .map(|r| r.stdout.trim().to_string())
        })
        .unwrap_or_default()
}

/// Git's exit code for "is `old` in the history of `new`". That never changes
/// for two commits, so one process asks once for each pair. A ref name can
/// move and an error can pass, so neither is remembered.
fn ancestry(cwd: &Path, old: &str, new: &str, run: RunProbe) -> Option<i32> {
    type Known = std::collections::BTreeMap<(PathBuf, String, String), i32>;
    static KNOWN: std::sync::Mutex<Known> = std::sync::Mutex::new(Known::new());
    const KNOWN_CAP: usize = 256;
    let ask = || {
        run(&["git", "merge-base", "--is-ancestor", old, new], cwd).and_then(|answer| answer.code)
    };
    if ![old, new].into_iter().all(crate::pr_worktree::is_full_oid) {
        return ask();
    }
    let repo = crate::paths::canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    let key = (repo, old.to_string(), new.to_string());
    let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let _one = one_reader(&format!("ancestry {key:?}"));
    if let Some(code) = known().get(&key) {
        return Some(*code);
    }
    let code = ask();
    if let Some(settled @ (0 | 1)) = code {
        let mut known = known();
        if known.len() >= KNOWN_CAP {
            known.clear();
        }
        known.insert(key, settled);
    }
    code
}

/// `(pr_number, head_oid, failed)` of the newest MERGED PR whose head is the
/// base branch. `(0, "", false)` when none exists, failed on a probe error:
/// a failed probe must never read as a clean bill of health.
fn merged_pr_for_head(cwd: &Path, slug: &str, base: &str, run: RunProbe) -> (i64, String, bool) {
    let owner = slug.split('/').next().unwrap_or("");
    let head = format!("{owner}%3A{base}");
    for page in 1..=10 {
        let endpoint =
            format!("repos/{slug}/pulls?state=closed&head={head}&per_page=100&page={page}");
        let Some(payload) = gh_json(run, cwd, &endpoint) else {
            return (PROBE_FAILED, String::new(), true);
        };
        let Some(rows) = payload.as_array() else {
            return (PROBE_FAILED, String::new(), true);
        };
        for row in rows {
            let merged_at = row.get("merged_at").and_then(Value::as_str).unwrap_or("");
            if merged_at.is_empty() {
                continue;
            }
            let Some(number) = row.get("number").and_then(Value::as_i64) else {
                return (PROBE_FAILED, String::new(), true);
            };
            let Some(oid) = row
                .pointer("/head/sha")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != "null")
            else {
                return (PROBE_FAILED, String::new(), true);
            };
            return (number, oid.to_string(), false);
        }
        if rows.len() < 100 {
            return (0, String::new(), false);
        }
    }
    (PROBE_FAILED, String::new(), true)
}

/// How long the cached default-branch answer stays fresh: the branch moves
/// only when an operator renames it, so an hour of staleness is cheap.
const REPO_META_TTL_S: u64 = 3600;

/// The repository's default branch, gh-cache first: the Python leg's
/// `_default_branch` contract on the native merge path. A missing, stale or
/// corrupt row (or an unreadable state dir) falls through to the live REST
/// read, which stays the truth; a successful live read backfills the row.
pub(crate) fn default_branch_cached(cwd: &Path, slug: &str, run: RunProbe) -> Option<String> {
    if let Some(root) = gh_cache::rows_root(cwd) {
        let fresh = gh_cache::read_row(
            &root,
            "repo-meta",
            slug,
            None,
            Some(REPO_META_TTL_S),
            gh_cache::now_secs(),
        );
        if let Some(hit) = fresh
            .get("row")
            .and_then(|row| row.get("default_branch"))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        {
            return Some(hit.to_string());
        }
    }
    let value =
        gh_json(run, cwd, &format!("repos/{slug}")).and_then(|v| s_of(&v, "default_branch"))?;
    if let Some(root) = gh_cache::rows_root(cwd) {
        gh_cache::write_row(
            &root,
            "repo-meta",
            slug,
            None,
            &serde_json::json!({ "default_branch": value }),
        );
    }
    Some(value)
}

fn lineage(cwd: &Path, facts: &PrFacts, run: RunProbe) -> (String, String) {
    let base_ref = facts.base_ref.as_str();
    let asked = || run(&["git", "remote", "get-url", "origin"], cwd).filter(|r| r.ok);
    let slug = crate::paths::configured_origin_url(cwd)
        .or_else(|| asked().map(|r| r.stdout))
        .and_then(|url| parse_origin_slug(url.trim()));
    let Some(slug) = slug else {
        return (
            "unknown".into(),
            "could not resolve owner/repo from the origin remote".into(),
        );
    };
    let default = default_branch_cached(cwd, &slug, run);
    let Some(default) = default else {
        return (
            "unknown".into(),
            "could not read the repository default branch (REST read failed)".into(),
        );
    };
    if base_ref.is_empty() {
        return (
            "unknown".into(),
            "could not read the base ref of the PR (REST read failed)".into(),
        );
    }
    if base_ref == default {
        return (
            "ok".into(),
            format!("base is the default branch ({default})"),
        );
    }
    let (merged, merged_head, merged_failed) = merged_pr_for_head(cwd, &slug, base_ref, run);
    let default_ok = fetch_ref(cwd, &default, run);
    let git_ok = if fetch_ref(cwd, base_ref, run) {
        (default_ok, false)
    } else {
        let gone = run(
            &[
                "git",
                "ls-remote",
                "--heads",
                "origin",
                &format!("refs/heads/{base_ref}"),
            ],
            cwd,
        )
        .map(|r| r.ok && r.stdout.trim().is_empty())
        .unwrap_or(false);
        (default_ok, gone)
    };
    let (git_ok, base_gone) = git_ok;
    let base_tip = if git_ok {
        rev(cwd, &format!("origin/{base_ref}"), run)
    } else {
        String::new()
    };
    let contained = if git_ok {
        match run(
            &[
                "git",
                "merge-base",
                "--is-ancestor",
                &format!("origin/{base_ref}"),
                &format!("origin/{default}"),
            ],
            cwd,
        ) {
            None => None,
            Some(r) if r.code == Some(0) => Some(true),
            Some(r) if r.code == Some(1) => Some(false),
            Some(_) => None,
        }
    } else {
        None
    };
    lineage_decision(
        facts,
        &default,
        merged,
        &merged_head,
        merged_failed,
        git_ok,
        base_gone,
        &base_tip,
        contained,
    )
}

/// The verdict rules over already-probed inputs, in the Python order: the
/// landed-and-unmoved guard, the confirmed deletion, full containment, then
/// the unknown-vs-ok split that names which probe went blind.
#[allow(clippy::too_many_arguments)]
fn lineage_decision(
    facts: &PrFacts,
    default: &str,
    merged: i64,
    merged_head: &str,
    merged_failed: bool,
    git_ok: bool,
    base_gone: bool,
    base_tip: &str,
    contained: Option<bool>,
) -> (String, String) {
    let base_ref = facts.base_ref.as_str();
    let retarget = format!(
        "retarget it first: gh pr edit {} --base {default}",
        facts.number
    );
    if merged > 0 && !merged_head.is_empty() && !base_tip.is_empty() && merged_head == base_tip {
        return (
            "stale".into(),
            format!(
                "base branch '{base_ref}' already landed via merged PR #{merged} and has not \
                 moved since ({}), so merging would report MERGED while the commits never \
                 reach '{default}'; {retarget}",
                &base_tip[..8.min(base_tip.len())]
            ),
        );
    }
    if base_gone {
        let landed = if merged > 0 {
            format!(" (it landed via merged PR #{merged})")
        } else {
            String::new()
        };
        return (
            "stale".into(),
            format!(
                "base branch '{base_ref}' no longer exists on the remote{landed}, so merging \
                 would report MERGED while the commits never reach '{default}'; {retarget}"
            ),
        );
    }
    if contained == Some(true) {
        return (
            "stale".into(),
            format!(
                "base branch '{base_ref}' is already fully contained in '{default}' (nothing \
                 on it that '{default}' lacks), so merging would report MERGED while the \
                 commits never reach '{default}'; {retarget}. If '{base_ref}' is instead a \
                 new branch whose own commits are not pushed yet, push them first, or set \
                 FNO_PR_BASE_LINEAGE_OK=stale-acknowledged"
            ),
        );
    }
    let git_blind = !git_ok || contained.is_none() || base_tip.is_empty();
    if merged_failed && git_blind {
        return (
            "unknown".into(),
            format!("both lineage probes failed for base '{base_ref}' (gh and git)"),
        );
    }
    if merged_failed {
        return (
            "unknown".into(),
            format!("merged-PR probe failed for base '{base_ref}' (gh pr list)"),
        );
    }
    if git_blind {
        return (
            "unknown".into(),
            format!("ancestry probe failed for base '{base_ref}' (git fetch or merge-base)"),
        );
    }
    (
        "ok".into(),
        format!("base '{base_ref}' still leads to '{default}'"),
    )
}

/// Whether `tool` resolves on PATH. The Python command answered a missing `gh`
/// with exit 127 naming the tool; without this check the probe seam would
/// answer `None` and the command would print `unknown` (4) instead - the one
/// caller-visible contract the probe seam cannot express.
pub(crate) fn tool_on_path(tool: &str) -> bool {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(tool).is_file()))
        .unwrap_or(false)
}

/// `fno-agent pr-base-lineage-check <pr>`: the command door over `lineage`,
/// the same verdict `fno do pr merge` obeys. One REST read fills the base
/// ref; a miss leaves it empty and `lineage`
/// answers its own unknown for the unreadable base. Output is the Python
/// command's exact format: stdout `base-lineage: ok|bypassed ... - <reason>`
/// at 0, stderr `REFUSED` plus the bypass hint at 3, `unknown` at 4, and a
/// missing `gh` at 127.
pub fn run_base_lineage_command(argv: &[String]) -> i32 {
    const USAGE: &str = "usage: fno-agent pr-base-lineage-check <pr-number>";
    let number = match argv.first().map(String::as_str).map(str::parse::<u64>) {
        Some(Ok(number)) => number,
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    if !tool_on_path("gh") {
        eprintln!("fno do pr base-lineage-check: gh not found on PATH");
        return 127;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let run = |args: &[&str], dir: &Path| run_probe(fno_proto::git::argv_in(args, dir));
    let base_ref = run(&["git", "remote", "get-url", "origin"], &cwd)
        .filter(|r| r.ok)
        .and_then(|r| parse_origin_slug(r.stdout.trim()))
        .and_then(|slug| {
            let endpoint = format!("repos/{slug}/pulls/{number}");
            let out = run(&["gh", "api", &endpoint], &cwd)?;
            if !out.ok {
                return None;
            }
            serde_json::from_str::<Value>(&out.stdout)
                .ok()?
                .get("base")
                .and_then(|base| base.get("ref"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let facts = PrFacts {
        number,
        base_ref,
        ..Default::default()
    };
    let (verdict, reason) = lineage(&cwd, &facts, &run);
    match verdict.as_str() {
        "ok" => {
            println!("base-lineage: ok - {reason}");
            0
        }
        "stale" if lineage_bypassed() => {
            emit_bypass_escape(facts.number, &reason);
            println!("base-lineage: bypassed (FNO_PR_BASE_LINEAGE_OK) - {reason}");
            0
        }
        "stale" => {
            eprintln!(
                "base-lineage: REFUSED - {reason}\n  bypass (records a gate_escape): \
                 FNO_PR_BASE_LINEAGE_OK=stale-acknowledged"
            );
            3
        }
        _ => {
            eprintln!("base-lineage: unknown - {reason}");
            4
        }
    }
}

/// Whether the merge-result walk may stand on refs this repo already holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefReads {
    /// Fetch the base every time: the answer decides a merge.
    Live,
    /// A preview. The base may be up to [`BASE_FRESH`] old.
    Reuse,
    /// The refs as they stand, with no fetch. It only warms the preview's
    /// memo while a fetch runs beside it, and its answer decides nothing.
    Held,
}

/// How long one base fetch serves previews. A pass over the open PRs asks for
/// the same base once per PR, seconds apart, and so do the status reads of
/// every worker on the repo, which share its refs: a stamp file carries the
/// window between processes.
const BASE_FRESH: Duration = Duration::from_secs(120);

/// The answers some thread is reading now, by name.
static READING: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());
static READ: std::sync::Condvar = std::sync::Condvar::new();

/// Held by the one thread that reads the answer named by its key.
pub(crate) struct OneReader(String);

impl Drop for OneReader {
    fn drop(&mut self) {
        READING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
        READ.notify_all();
    }
}

/// Wait until no other thread reads `key`, then hold it. A second asker finds
/// the answer stored, so it looks there again before it reads.
#[must_use]
pub(crate) fn one_reader(key: &str) -> OneReader {
    let mut reading = READING.lock().unwrap_or_else(|e| e.into_inner());
    while reading.contains(key) {
        reading = READ.wait(reading).unwrap_or_else(|e| e.into_inner());
    }
    reading.insert(key.to_string());
    OneReader(key.to_string())
}

fn younger_than(path: &Path, max: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < max))
}

/// Whether `origin/<base>` here is already the commit the remote names. Asking
/// costs a tenth of the CPU of a fetch that changes nothing. No answer is no.
fn base_is_current(cwd: &Path, base: &str, run: RunProbe) -> bool {
    let name = format!("refs/heads/{base}");
    let remote = run(&["git", "ls-remote", "origin", &name], cwd)
        .filter(|r| r.ok)
        .and_then(|r| r.stdout.split_whitespace().next().map(str::to_string));
    remote.is_some_and(|sha| sha == rev(cwd, &format!("origin/{base}"), run))
}

fn fetch_base(cwd: &Path, base: &str, reads: RefReads, run: RunProbe) -> bool {
    type Fetched = std::collections::BTreeMap<(PathBuf, String), Instant>;
    static FETCHED: std::sync::Mutex<Fetched> = std::sync::Mutex::new(Fetched::new());
    let repo = crate::paths::canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    let stamp = crate::agents_config::pr_status_cache_dir(&repo).map(|dir| {
        let id = blake3::hash(format!("{}\n{base}", repo.display()).as_bytes()).to_hex();
        dir.join(format!("base-fetch-{}", &id[..16]))
    });
    let key = (repo, base.to_string());
    let fetched = || FETCHED.lock().unwrap_or_else(|e| e.into_inner());
    // Two fetches of one ref race for its lock file and the loser fails, so a
    // preview waits for the fetch in flight and then finds it young.
    let _one = (reads == RefReads::Reuse).then(|| one_reader(&format!("{key:?}")));
    if reads == RefReads::Reuse
        && (fetched()
            .get(&key)
            .is_some_and(|at| at.elapsed() < BASE_FRESH)
            || stamp
                .as_deref()
                .is_some_and(|stamp| younger_than(stamp, BASE_FRESH)))
    {
        return true;
    }
    let ok = base_is_current(cwd, base, run) || fetch_ref(cwd, base, run);
    if ok {
        if let Some(stamp) = stamp {
            std::fs::write(stamp, b"").ok();
        }
        fetched().insert(key, Instant::now());
    }
    ok
}

/// The merge-result probe in process: the cheap ancestry answer first (the
/// head already contains its base, so CI on the head IS the merge result),
/// then the head commit, fetched if this repo lacks it, and the repo-wide
/// script.
pub(crate) fn merge_result(
    cwd: &Path,
    facts: &PrFacts,
    reads: RefReads,
    run: RunProbe,
) -> ProbeOutcome {
    let (verdict, reason) = merge_result_verdict(cwd, facts, reads, run);
    match verdict.as_str() {
        "ok" => ProbeOutcome::Clear,
        "red" => ProbeOutcome::Refused(reason),
        _ => ProbeOutcome::Inconclusive(reason),
    }
}

/// The same walk in the command's own vocabulary (`ok|red|unknown` plus the
/// reason the Python command printed), so the standalone command and the in-process
/// gate share one implementation.
pub(crate) fn merge_result_verdict(
    cwd: &Path,
    facts: &PrFacts,
    reads: RefReads,
    run: RunProbe,
) -> (String, String) {
    let base = facts.base_ref.as_str();
    let head_oid = facts.head_sha.as_str();
    if base.is_empty() || head_oid.is_empty() {
        return (
            "unknown".into(),
            "merge-result probe could not read the PR base/head".into(),
        );
    }
    if reads != RefReads::Held && !fetch_base(cwd, base, reads, run) {
        return (
            "unknown".into(),
            format!("could not fetch base branch '{base}'"),
        );
    }
    let base_rev = format!("origin/{base}");
    let base_oid = rev(cwd, &base_rev, run);
    let base_commit = if base_oid.is_empty() {
        &base_rev
    } else {
        &base_oid
    };
    let top = crate::paths::canonical_repo_root(cwd).map(|p| p.to_string_lossy().into_owned());
    let settle = || settle_merge(cwd, base, base_commit, head_oid, reads, top.as_deref(), run);
    // The answer that decides a merge is read in full each time.
    if reads == RefReads::Live {
        return settle();
    }
    let memo = crate::agents_config::pr_status_cache_dir(cwd)
        .map(|dir| dir.join(format!("merge-result-{}.json", facts.number)));
    let script = top
        .as_deref()
        .and_then(|top| std::fs::read(merge_script(top)).ok())
        .unwrap_or_default();
    match memo {
        Some(memo) if !base_oid.is_empty() && !script.is_empty() => {
            let script = blake3::hash(&script).to_hex();
            remembered_merge(&memo, &format!("{base_oid} {head_oid} {script}"), settle)
        }
        _ => settle(),
    }
}

/// The answer for one base commit and one head, asked of git and the script.
fn settle_merge(
    cwd: &Path,
    base: &str,
    base_commit: &str,
    head_oid: &str,
    reads: RefReads,
    top: Option<&str>,
    run: RunProbe,
) -> (String, String) {
    let ancestor = ancestry(cwd, base_commit, head_oid, run);
    if ancestor == Some(0) {
        return (
            "ok".into(),
            format!("head already contains {base} - CI on the head is the merge result"),
        );
    }
    // Exit 1 is "not an ancestor", which git says only after it resolved both
    // commits. A missing head exits 128, so 1 proves the head is already here.
    let head_is_local = ancestor == Some(1);
    if reads == RefReads::Held && !head_is_local {
        return ("unknown".into(), "the PR head is not in this repo".into());
    }
    if !head_is_local {
        // By its own id, into no ref: a ref that checks share would answer for
        // whichever PR wrote it last.
        let fetched = run(
            &[
                "git",
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "origin",
                head_oid,
            ],
            cwd,
        );
        if !fetched.as_ref().is_some_and(|r| r.ok) {
            let why = fetched.map(|r| r.stderr).unwrap_or_default();
            return (
                "unknown".into(),
                format!(
                    "could not fetch the PR head {head_oid}: {}",
                    why.trim().lines().last().unwrap_or("git did not run")
                ),
            );
        }
    }
    let Some(top) = top else {
        return (
            "unknown".into(),
            "could not resolve the canonical repo root for the merge-result script".into(),
        );
    };
    let steps = (reads != RefReads::Live)
        .then(|| crate::agents_config::pr_status_cache_dir(cwd))
        .flatten()
        .map(|dir| dir.join(crate::pr_status::memo::MERGE_STEPS));
    // The script gets the commit the memo names: a fetch beside it can move
    // the ref between the two reads.
    run_merge_script(top, base_commit, head_oid, steps.as_deref(), cwd)
}

/// One preview's merge-result answer and the inputs it holds for.
#[derive(serde::Serialize, serde::Deserialize)]
struct MergeMemo {
    inputs: String,
    verdict: String,
    reason: String,
}

/// How long a preview reuses an answer: the lint tools can change under it.
/// The script reuses the answer of one step for as long, so no lint answer is
/// older than an hour.
const MERGE_MEMO_MAX: Duration = Duration::from_secs(1_800);

/// The answer for `inputs`, from `memo` when it holds one. The script's answer
/// is a pure read of two commits, and a status read repeats it each minute
/// while neither moves. An `unknown` is a fault and is not kept.
fn remembered_merge(
    memo: &Path,
    inputs: &str,
    merge: impl FnOnce() -> (String, String),
) -> (String, String) {
    let _one = one_reader(inputs);
    let fresh = younger_than(memo, MERGE_MEMO_MAX);
    let held = std::fs::read(memo)
        .ok()
        .filter(|_| fresh)
        .and_then(|bytes| serde_json::from_slice::<MergeMemo>(&bytes).ok())
        .filter(|held| held.inputs == inputs);
    if let Some(held) = held {
        return (held.verdict, held.reason);
    }
    let (verdict, reason) = merge();
    if verdict != "unknown" {
        let row = MergeMemo {
            inputs: inputs.to_string(),
            verdict: verdict.clone(),
            reason: reason.clone(),
        };
        let staged = memo.with_extension(format!("{}.tmp", std::process::id()));
        if serde_json::to_vec(&row).is_ok_and(|row| std::fs::write(&staged, row).is_ok()) {
            std::fs::rename(&staged, memo).ok();
        }
    }
    (verdict, reason)
}

fn merge_script(top: &str) -> PathBuf {
    Path::new(top).join("scripts/ci/check-merge-result.sh")
}

/// The static step: the repo's own `check-merge-result.sh` (merge-tree +
/// ruff over the merged tree's Python), bounded at the command's 180s.
/// `steps` is where the script remembers the answer of each step.
fn run_merge_script(
    top: &str,
    base_rev: &str,
    head_oid: &str,
    steps: Option<&Path>,
    cwd: &Path,
) -> (String, String) {
    let mut cmd = Command::new("bash");
    cmd.arg(merge_script(top))
        .args([top, base_rev, head_oid])
        .args(steps)
        .current_dir(cwd);
    match probe_run(&mut cmd, Duration::from_secs(180)) {
        None => ("unknown".into(), "merge-result probe did not run".into()),
        Some(r) if r.code == Some(0) => {
            let out = r.stdout.trim();
            (
                "ok".into(),
                out.strip_prefix("merge-result: ok - ")
                    .unwrap_or(out)
                    .to_string(),
            )
        }
        Some(r) if r.code == Some(3) => {
            let out = r.stdout.trim();
            (
                "red".into(),
                out.strip_prefix("merge-result: red - ")
                    .unwrap_or(out)
                    .to_string(),
            )
        }
        Some(r) => {
            let detail = format!("{}{}", r.stderr.trim(), r.stdout.trim());
            let detail = detail.trim().to_string();
            let mut end = 200.min(detail.len());
            while end > 0 && !detail.is_char_boundary(end) {
                end -= 1;
            }
            (
                "unknown".into(),
                format!("merge-result probe failed: {}", &detail[..end]),
            )
        }
    }
}

/// The bounded runner the Probes closures call: one Command, one timeout.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn run_probe(mut cmd: Command) -> Option<Run> {
    curl_probe(&cmd).or_else(|| probe_run(&mut cmd, PROBE_TIMEOUT))
}

/// A plain `gh api` read answered with no gh process, or None for the spawn.
fn curl_probe(cmd: &Command) -> Option<Run> {
    if cmd.get_program() != "gh" {
        return None;
    }
    let args: Vec<&str> = cmd.get_args().map(|a| a.to_str()).collect::<Option<_>>()?;
    let cwd = cmd.get_current_dir().unwrap_or(Path::new("."));
    let (ok, stdout, stderr) = crate::gate::gh_curl::get(cwd, &args, PROBE_TIMEOUT)?;
    Some(Run {
        ok,
        code: Some(i32::from(!ok)),
        stdout,
        stderr,
    })
}

/// The gate's slot plumbing outlives the probe bound: a worktree add of this
/// repo can cross 30 seconds under fleet load, and the kill mid-add is what
/// left git's own `initializing` lock on the gate's slots. Ten minutes
/// bounds a hung git without wedging the tick.
pub(crate) const SLOT_TIMEOUT: Duration = Duration::from_secs(600);

pub(crate) fn run_slot_probe(mut cmd: Command) -> Option<Run> {
    probe_run(&mut cmd, SLOT_TIMEOUT)
}

/// The recovery a crashed dispatch-hold check names: the check could not
/// answer, so it is neither a hold nor a clear.
const DISPATCH_HOLD_RECOVERY: &str = "run `fno doctor --fix` and retry";

/// The dispatch-hold probe in process: the PR's bound nodes (branch name,
/// closure trailer, graph back-references), each walked up the hold ladder,
/// first known hold wins. An unavailable source remains distinct from a
/// declared hold, so each caller can preserve its own failure policy.
pub(crate) fn dispatch_hold(cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
    dispatch_hold_with(cwd, || Ok(facts.clone()), true)
}

/// The same probe for a caller that only reads: a positive verdict refuses
/// but never disarms GitHub's queue.
pub(crate) fn dispatch_hold_read(cwd: &Path, facts: &PrFacts) -> ProbeOutcome {
    dispatch_hold_with(cwd, || Ok(facts.clone()), false)
}

pub(crate) fn dispatch_hold_with(
    cwd: &Path,
    facts: impl FnOnce() -> Result<PrFacts, String>,
    disarm: bool,
) -> ProbeOutcome {
    let graph_path = crate::backlog::settings::graph_path_at(Some(cwd));
    match crate::authorized_merge::node_projection(&graph_path) {
        Err(e) => ProbeOutcome::Inconclusive(format!(
            "dispatch-hold-unavailable: backlog graph unreadable ({e:?}); {DISPATCH_HOLD_RECOVERY}"
        )),
        // An empty graph holds nothing and stays write-free: the whole-graph
        // read cleared here without ever fetching PR facts, so the fast
        // clear keeps that order (no gh read, no repo resolution).
        Ok(projection) if projection.is_empty() => ProbeOutcome::Clear,
        Ok(projection) => match facts() {
            Err(error) => ProbeOutcome::Inconclusive(format!(
                "dispatch-hold-unknown: {error}; {DISPATCH_HOLD_RECOVERY}"
            )),
            Ok(facts) => dispatch_hold_narrowed(cwd, &facts, &graph_path, &projection, disarm),
        },
    }
}

fn dispatch_hold_narrowed(
    cwd: &Path,
    facts: &PrFacts,
    graph_path: &Path,
    projection: &[Value],
    disarm: bool,
) -> ProbeOutcome {
    let unreadable = || {
        ProbeOutcome::Inconclusive(format!(
            "dispatch-hold-unknown: binding read failed for PR {}; {DISPATCH_HOLD_RECOVERY}",
            facts.number
        ))
    };
    let Some(candidates) = binding_candidates(graph_path, facts) else {
        return unreadable();
    };
    let Some(slice) = read_binding_slice(graph_path, &candidates) else {
        return unreadable();
    };
    // One row per node, its fullest read. A light projection row that won
    // over the ladder's own read of an ancestor would drop the hold declared
    // there, and a node listed twice would read as two bindings.
    let mut seen: std::collections::HashSet<&str> = Default::default();
    let entries: Vec<&Value> = candidates
        .iter()
        .chain(&slice)
        .chain(projection)
        .filter(|row| RowFacts::id_of(*row).is_none_or(|id| seen.insert(id)))
        .collect();
    dispatch_hold_rows_scoped(cwd, facts, &entries, disarm)
}

/// The rows the dispatch-hold ladder can touch: the candidate ids plus
/// their ancestors through the receipt walk's depth cap, read whole under
/// the ladder's own 12-field projection with blockers.
fn read_binding_slice(graph_path: &Path, candidates: &[Value]) -> Option<Vec<Value>> {
    let mut ids: Vec<String> = candidates
        .iter()
        .filter_map(RowFacts::id_of)
        .map(str::to_string)
        .collect();
    ids.extend(ancestor_ids(graph_path, &ids)?);
    if ids.is_empty() {
        return Some(Vec::new());
    }
    ids.sort();
    ids.dedup();
    crate::graph_store::read_rows_where(
        graph_path,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(ids),
                ..Default::default()
            },
            fields: Some(
                [
                    "id",
                    "slug",
                    "status",
                    "parent",
                    "contained_in",
                    "dispatch_hold",
                    "plan_path",
                    "cwd",
                    "project",
                    "pr_number",
                    "pr_url",
                    "additional_prs",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .ok()
}

/// The ids reachable upward from `start` through the parent_id and
/// contained_in columns, at most 64 levels (the receipt walk's own cap),
/// cycle-safe on the visited set. `None` on an unreadable store: the caller
/// reads it as no ancestors, and the ladder stops at the first missing
/// parent, the same shape a stale graph answered.
fn ancestor_ids(graph_path: &Path, start: &[String]) -> Option<Vec<String>> {
    const DEPTH: usize = 64;
    let connection = crate::backlog::read_connection(graph_path).ok()?;
    let mut found: Vec<String> = Vec::new();
    let mut visited: std::collections::HashSet<String> = start.iter().cloned().collect();
    let mut frontier: Vec<String> = start.to_vec();
    for _ in 0..DEPTH {
        if frontier.is_empty() {
            break;
        }
        let slots: Vec<String> = (1..=frontier.len()).map(|i| format!("?{i}")).collect();
        let sql = format!(
            "SELECT parent_id, contained_in FROM nodes WHERE id IN ({})",
            slots.join(",")
        );
        let mut stmt = connection.prepare(&sql).ok()?;
        let params: Vec<rusqlite::types::Value> =
            frontier.iter().map(|id| id.clone().into()).collect();
        let mut rows = stmt.query(rusqlite::params_from_iter(params.iter())).ok()?;
        let mut next: Vec<String> = Vec::new();
        // rusqlite 0.41 Rows::next yields Result<Option<&Row>>: a row error
        // stops the fold as unreadable, an exhausted result set just ends
        // this level's walk.
        loop {
            let Some(row) = rows.next().ok()? else {
                break;
            };
            for related in [
                row.get::<_, Option<String>>(0).ok()?,
                row.get::<_, Option<String>>(1).ok()?,
            ] {
                if let Some(related) = related {
                    if !related.is_empty() && visited.insert(related.clone()) {
                        found.push(related.clone());
                        next.push(related);
                    }
                }
            }
        }
        frontier = next;
    }
    Some(found)
}
/// The nodes whose pull_requests rows name this PR, plus the nodes the head
/// ref and the closure line name. The SQL-narrowed carrier read is a
/// superset (the url LIKE over-matches); the pure half re-checks each row.
fn binding_candidates(graph_path: &Path, facts: &PrFacts) -> Option<Vec<Value>> {
    let mut carriers =
        crate::backlog::read_pr_entries(graph_path, Some(facts.number as i64)).ok()?;
    let mut named = crate::backlog::node_branch::node_ids(&facts.head_ref);
    if let Some(body) = facts.body.as_deref() {
        named.extend(crate::org_board::pr_closure::parse(body));
    }
    named.retain(|id| {
        !carriers
            .iter()
            .any(|row| RowFacts::id_of(row) == Some(id.as_str()))
    });
    named.sort();
    named.dedup();
    if !named.is_empty() {
        let rows = crate::graph_store::read_rows_where(
            graph_path,
            &crate::backlog::RowQuery {
                filter: crate::backlog::api::NodeFilter {
                    id_in: Some(named.clone()),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .ok()?;
        // id_in matches slugs too; the keys name ids only.
        carriers.extend(rows.into_iter().filter(|row| {
            named
                .iter()
                .any(|id| RowFacts::id_of(row) == Some(id.as_str()))
        }));
    }
    Some(carriers)
}

/// The pure half over already-read rows, so the candidate selection and the
/// ladder walk are unit-testable without a graph on disk.
#[cfg(test)]
pub(crate) fn dispatch_hold_rows(root: &Path, facts: &PrFacts, entries: &[Value]) -> ProbeOutcome {
    let entries: Vec<&Value> = entries.iter().collect();
    dispatch_hold_rows_scoped(root, facts, &entries, true)
}

/// The same walk for a caller that only reads rows it already holds: a
/// positive verdict refuses and never touches GitHub's queue.
pub(crate) fn dispatch_hold_rows_read(
    root: &Path,
    facts: &PrFacts,
    entries: &[Value],
) -> ProbeOutcome {
    let entries: Vec<&Value> = entries.iter().collect();
    dispatch_hold_rows_scoped(root, facts, &entries, false)
}

fn dispatch_hold_rows_scoped(
    root: &Path,
    facts: &PrFacts,
    entries: &[&Value],
    disarm: bool,
) -> ProbeOutcome {
    if entries.is_empty() {
        return ProbeOutcome::Clear;
    }
    let by_id: std::collections::BTreeMap<&str, &Value> = entries
        .iter()
        .filter_map(|e| RowFacts::id_of(e).map(|id| (id, *e)))
        .collect();
    // A graph that names no project for this root scopes nothing: every row
    // stays a candidate, never an assumed clear (`row_matches_project`). The
    // scope applies to number-only bindings: a branch, closure id or full url
    // names its node exactly, whatever project the node carries.
    let canonical = crate::paths::canonical_repo_root(root).unwrap_or_else(|| root.to_path_buf());
    let project = crate::backlog_ready::detect_project(entries, &canonical.to_string_lossy());
    let keys = crate::org_board::prs::pr_binding_keys(
        facts.number as i64,
        &facts.head_ref,
        Some(&facts.url),
        facts.body.as_deref(),
        entries,
    );
    let mut seen: Vec<String> = Vec::new();
    let mut unavailable = None;
    for id in keys
        .branch
        .iter()
        .chain(keys.trailer.iter())
        .chain(keys.backrefs.iter())
    {
        if seen.contains(id) {
            continue;
        }
        seen.push(id.clone());
        let Some(entry) = by_id.get(id.as_str()) else {
            continue;
        };
        if let Some(v) = crate::backlog_ready::hold_verdict_receipt(entry, &by_id) {
            match hold_outcome(root, facts, &v, disarm) {
                refusal @ ProbeOutcome::Refused(_) => return refusal,
                unknown => {
                    unavailable.get_or_insert(unknown);
                }
            }
        }
    }
    // The backref key needs a comparable URL; a url-less node bound by bare
    // PR number is the one shape the keys miss, and the spawned command found
    // it. Same repo scope, so a cross-repo same-numbered node stays invisible.
    // Several same-number nodes with no url discriminating them must refuse
    // to assume unheld; the spawned command failed closed there too.
    let mut bare: Vec<&Value> = Vec::new();
    for e in entries {
        let Some(id) = RowFacts::id_of(e) else {
            continue;
        };
        if seen.contains(&id.to_string()) {
            continue;
        }
        let number_ok = e.get("pr_number").and_then(Value::as_u64) == Some(facts.number);
        let url = e.get("pr_url").and_then(Value::as_str).unwrap_or("");
        if number_ok
            && url.is_empty()
            && crate::backlog_ready::row_matches_project(e, project.as_deref())
        {
            bare.push(e);
        }
    }
    let ambiguous = keys.backrefs.is_empty() && bare.len() > 1;
    for e in bare {
        // A number-only binding needs a known project or checkout before reading its hold.
        let binding_known = project.is_some()
            || e.get("cwd")
                .and_then(Value::as_str)
                .map(Path::new)
                .filter(|path| path.is_absolute())
                .is_some_and(|path| {
                    crate::paths::canonical_repo_root(path).unwrap_or_else(|| path.to_path_buf())
                        == canonical
                });
        if !binding_known {
            unavailable.get_or_insert_with(|| ProbeOutcome::Inconclusive(format!(
                "dispatch-hold-unknown: PR {} has a bare-number binding with no confirmed project or checkout; {DISPATCH_HOLD_RECOVERY}",
                facts.number
            )));
            continue;
        }
        if let Some(v) = crate::backlog_ready::hold_verdict_receipt(e, &by_id) {
            match hold_outcome(root, facts, &v, disarm) {
                refusal @ ProbeOutcome::Refused(_) => return refusal,
                unknown => {
                    unavailable.get_or_insert(unknown);
                }
            }
        }
    }
    if ambiguous {
        return ProbeOutcome::Inconclusive(
            "dispatch-hold-ambiguous: several nodes bind this PR number with no discriminating pr_url; refusing to assume unheld"
                .to_string(),
        );
    }
    unavailable.unwrap_or(ProbeOutcome::Clear)
}

/// The disarm write, issued only for a PR GitHub's queue already owns, and
/// only when the caller is a write door. A read (a check-in, a status)
/// reaches this probe for PRs outside its scope, and an unarmed PR has
/// nothing to disarm.
fn disarm_note(root: &Path, facts: &PrFacts, disarm: bool) -> Option<String> {
    if !disarm || !facts.armed {
        return None;
    }
    let repo = crate::merge_grant::qualified_repo_from_pr_url(&facts.url).unwrap_or_default();
    Some(crate::merge_hold::disarm_automerge(
        root,
        facts.number,
        &repo,
    ))
}

/// One hold-verdict receipt as the spawned `merge_hold_reason` worded it: a
/// held block names its fields, an INVALID read refuses to assume unheld,
/// and a positive verdict also disarms an armed server-side queue.
fn hold_outcome(
    root: &Path,
    facts: &PrFacts,
    v: &crate::backlog_ready::HoldVerdictReceipt,
    disarm: bool,
) -> ProbeOutcome {
    if v.unavailable {
        return ProbeOutcome::Inconclusive(format!("{}: {}", v.guard_reason, v.detail));
    }
    if let Some(note) = disarm_note(root, facts, disarm) {
        eprintln!("hold: auto-merge disarm for PR {}: {note}", facts.number);
    }
    if !v.held {
        return ProbeOutcome::Refused(format!(
            "{}: {}; refusing to assume unheld",
            v.guard_reason, v.detail
        ));
    }
    ProbeOutcome::Refused(format!(
        "{}: {}; set_by={}; release_when={}; review_on={}; exempt={}",
        v.guard_reason, v.reason, v.set_by, v.release_when, v.review_on, v.exempt
    ))
}

#[cfg(test)]
#[path = "gate_probes_tests.rs"]
mod tests;
