//! Restore CI runs cancelled by the former look hold. Missing look evidence
//! never cancels a new run.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::ci_tier::{word, Head};
use crate::paths::AgentsHome;

const INTERVAL: Duration = Duration::from_secs(120);
// A look can wait weeks; GitHub reruns a run only for 30 days.
pub(crate) const WINDOW_MS: i64 = 30 * 24 * 3_600_000;
pub(crate) const CANCEL_EVENT: &str = "look_hold_cancel";
pub(crate) const RELEASE_EVENT: &str = "look_hold_release";
pub(crate) type PaintCache = Arc<Mutex<HashMap<String, bool>>>;

#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
}

/// The runs this arm cancelled at `sha` and has not rerun, from its own rows,
/// oldest first. A run cancelled by hand or by other automation is never rerun.
pub(crate) fn ours(rows: &[Value], slug: &str, sha: &str) -> HashSet<u64> {
    let mut ours = HashSet::new();
    let mine = rows
        .iter()
        .filter(|r| word(r, "/data/slug") == slug && word(r, "/data/sha") == sha);
    for row in mine {
        let posts = || {
            row.pointer("/data/runs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        };
        let landed = posts()
            .filter(|p| p["ok"] == json!(true))
            .filter_map(|p| p["run"].as_u64());
        match row.get("type").and_then(Value::as_str) {
            Some(CANCEL_EVENT) => ours.extend(landed),
            Some(RELEASE_EVENT) => {
                landed.for_each(|run| {
                    ours.remove(&run);
                });
                // GitHub never retries some runs (the PR-named one); without
                // this the release repeats the refused rerun every tick.
                let refused = posts().filter(|p| word(p, "/error").contains("cannot be retried"));
                for run in refused.filter_map(|p| p["run"].as_u64()) {
                    ours.remove(&run);
                }
            }
            _ => {}
        }
    }
    ours
}

/// Restore only this arm's successful historical cancellations.
pub(crate) fn reruns(head: &Head, ours: &HashSet<u64>) -> Vec<u64> {
    head.cancelled
        .iter()
        .filter(|r| ours.contains(r))
        .copied()
        .collect()
}

/// Whether the head touches a paint path. A head's changed files never
/// change, so each head costs one files read. None when the list is unread.
fn touches_paint(paint: &PaintCache, root: &Path, slug: &str, pr: u64, sha: &str) -> Option<bool> {
    let probes = crate::authorized_merge::RealProbes;
    let key = format!("{slug}#{pr}@{sha}");
    let mut cache = paint.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(touches) = cache.get(&key) {
        return Some(*touches);
    }
    let files = crate::merge_gates::pr_file_paths(&probes, root, pr)?;
    let paths = crate::agents_config::visual_paint_paths(root);
    let touches = files
        .iter()
        .any(|f| crate::merge_gates::path_matches_paint(f, &paths));
    if cache.len() > 2_000 {
        cache.clear();
    }
    cache.insert(key, touches);
    Some(touches)
}

/// The visual-approval gate at `sha`. A head that touches no paint path
/// answers from the cache, so only paint heads read the gate.
pub(crate) fn held(
    paint: &PaintCache,
    root: &Path,
    slug: &str,
    pr: u64,
    sha: &str,
) -> Option<bool> {
    if !touches_paint(paint, root, slug, pr, sha)? {
        return Some(false);
    }
    let probes = crate::authorized_merge::RealProbes;
    verdict(crate::merge_gates::visual_approval_blocker(&probes, root, pr, sha).as_ref())
}

/// The gate's reading as a hold verdict. Only a held `visual_approval`
/// cancels; an unknown read (unreadable file list, rate-limited gh) is no
/// verdict and acts on nothing. An open look ask holds the merge, never CI.
fn verdict(blocker: Option<&crate::authorized_merge::Blocker>) -> Option<bool> {
    match blocker {
        None => Some(false),
        Some(b) if b.code == "visual_look_pending" => Some(false),
        Some(b) if b.code == "visual_approval" => Some(true),
        Some(_) => None,
    }
}

/// True when the head paints and the user's look is pinned to it. The CI
/// tier spares such a PR: a push cannot restart its CI, because a new
/// commit voids the pin.
pub(crate) fn approved_at_head(
    paint: &PaintCache,
    root: &Path,
    slug: &str,
    pr: u64,
    sha: &str,
) -> bool {
    touches_paint(paint, root, slug, pr, sha) == Some(true)
        && held(paint, root, slug, pr, sha) == Some(false)
}

fn pass_repo(root: &Path, slug: &str, path: &Path) -> Result<(), String> {
    let query = crate::event_store::EventQuery {
        since_ms: Some(crate::ci_cadence::millis_now() - WINDOW_MS),
        ..crate::event_store::EventQuery::of_types(&[CANCEL_EVENT, RELEASE_EVENT])
    };
    let rows: Vec<Value> = crate::event_store::journal_text_checked(path, &query)?
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    if !rows
        .iter()
        .filter(|row| word(row, "/type") == CANCEL_EVENT && word(row, "/data/slug") == slug)
        .any(|row| !ours(&rows, slug, word(row, "/data/sha")).is_empty())
    {
        return Ok(());
    }
    let emitter = crate::events::EventEmitter::new(path.to_path_buf(), "daemon");
    let pulls = crate::pr_push::gh_api_pages_conditional(
        "gh",
        root,
        "repos/{owner}/{repo}/pulls?state=open&per_page=100",
    )?;
    for pull in pulls.iter().filter_map(Value::as_array).flatten() {
        let pr = pull.get("number").and_then(Value::as_u64).unwrap_or(0);
        let sha = word(pull, "/head/sha");
        if pr == 0 || sha.is_empty() {
            continue;
        }
        let runs = crate::ci_tier::runs_of(root, &format!("head_sha={sha}"))?;
        let gate = crate::merge_queue::gate_workflow(root);
        let head = crate::ci_tier::head_of(&runs, &gate);
        let ours = ours(&rows, slug, sha);
        let rerun = reruns(&head, &ours);
        if rerun.is_empty() {
            continue;
        }
        let restored = crate::ci_tier::act(root, &[(pr, rerun)], "rerun", "look_hold");
        let runs = restored
            .first()
            .and_then(|result| result.get("runs"))
            .ok_or("rerun response missing runs")?;
        let data = json!({"slug": slug, "pr": pr, "sha": sha, "runs": runs});
        emitter
            .emit(RELEASE_EVENT, &data)
            .map_err(|e| format!("{RELEASE_EVENT} row did not land: {e}"))?;
    }
    Ok(())
}

pub(crate) fn run_pass(home: &AgentsHome) {
    let path = crate::daemon::global_events_path(home);
    let mut slugs = HashSet::new();
    for root in crate::daemon::worktree_sweep::registry_repo_roots(home) {
        let root = Path::new(&root);
        let slug = crate::pr_status::cache::git_slug(root).filter(|s| slugs.insert(s.clone()));
        let Some(slug) = slug else { continue };
        if let Err(e) = pass_repo(root, &slug, &path) {
            eprintln!("look-hold: {slug}: {e}");
        }
    }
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
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "look_hold", INTERVAL);
        run_pass(&home);
    });
}

#[cfg(test)]
#[path = "look_hold_tests.rs"]
mod tests;
