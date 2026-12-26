//! One PR files fetch per process: the gate's repeated
//! `gh api .../pulls/<n>/files` reads answered from a memo.
//!
//! One decide pass paginated PR files 3-4 times (overlap evidence, the
//! paint comment-only probe, the third overlap context, the evals gate),
//! and the decide+effect double pass repeated the set. The gate pins the
//! head and refuses on head change, so within one gate process the files
//! answer for a PR is stable; the memo keys on the checkout and full argv, so each
//! projection shape answers from the same fetch. The reviews read is
//! deliberately NOT cached: new reviews can land mid-decide. A preview walk
//! decides nothing, so its own threads share one read of each files and
//! reviews page (see [`Window::enter`]).

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

type Answer = Arc<(bool, String)>;

fn memo() -> &'static Mutex<HashMap<(PathBuf, Vec<String>), Answer>> {
    static MEMO: OnceLock<Mutex<HashMap<(PathBuf, Vec<String>), Answer>>> = OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(HashMap::new()))
}

fn files_key(args: &[String]) -> bool {
    args.first().map(String::as_str) == Some("api")
        && args.iter().skip(1).any(|arg| {
            // The path sits after the command wherever its flags end
            // (`--paginate` carries no value), so recognize it by shape
            // rather than by position.
            let base = arg.split('?').next().unwrap_or(arg);
            base.ends_with("/files") && base.contains("/pulls/")
        })
}

/// The argv of one `gh pr view <n> --json <field>` read the preview walk
/// prefetches (`files` or `labels`). One builder, so the lane and the gates
/// that read the answer can never spell the key two ways.
pub(crate) fn pr_view_args(pr: u64, field: &str) -> Vec<String> {
    ["pr", "view", &pr.to_string(), "--json", field]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Open preview walks. The files and labels views memoize only while one is
/// open: labels change between status reads, so a process-long memo would
/// serve a stale hold.
static WINDOWS: AtomicUsize = AtomicUsize::new(0);

fn view_key(args: &[String]) -> bool {
    matches!(
        args,
        [a, b, _, c, d] if a == "pr" && b == "view" && c == "--json" && (d == "files" || d == "labels")
    )
}

thread_local! {
    /// Set on the threads of one preview walk, and on no other: a merge that
    /// runs in the same process never sees a page a preview read.
    static PREVIEW: Cell<bool> = const { Cell::new(false) };
}

/// One page of a PR's files or reviews, the read several gates repeat.
fn page_key(args: &[String]) -> bool {
    matches!(args, [api, path] if api == "api"
        && path.contains("/pulls/")
        && (path.contains("/files?") || path.contains("/reviews?")))
}

/// The memo key of one argv, or None when it never memoizes. A page read on a
/// preview's thread gets a key of its own, which no other caller can spell.
fn key(args: &[String]) -> Option<Vec<String>> {
    if PREVIEW.get() && page_key(args) {
        let mut key = vec!["preview".to_string()];
        key.extend_from_slice(args);
        return Some(key);
    }
    (files_key(args) || (view_key(args) && WINDOWS.load(Ordering::SeqCst) > 0))
        .then(|| args.to_vec())
}

/// `read`'s body, shared with the other gates of the same preview walk. Off a
/// preview thread this is `read` and nothing else.
pub(crate) fn preview_page<E>(
    cwd: &Path,
    path: String,
    read: impl FnOnce() -> Result<String, E>,
) -> Result<String, E> {
    if !PREVIEW.get() {
        return read();
    }
    let args = ["api".to_string(), path];
    if let Some((_, body)) = answer(cwd, &args) {
        return Ok(body);
    }
    let body = read()?;
    remember(cwd, &args, (true, body.clone()));
    Ok(body)
}

/// One preview walk's memo window over one PR. Closing it purges that PR's
/// answers, so overlapping walks of other PRs never keep them alive and the
/// next walk reads the PR fresh: a daemon walks one PR again after a push.
pub(crate) struct Window(String);

impl Window {
    pub(crate) fn open(pr: u64) -> Window {
        WINDOWS.fetch_add(1, Ordering::SeqCst);
        PREVIEW.set(true);
        Window(pr.to_string())
    }

    /// Run `work` on a thread the walk started, as part of the walk.
    pub(crate) fn enter<R>(&self, work: impl FnOnce() -> R) -> R {
        PREVIEW.set(true);
        work()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        WINDOWS.fetch_sub(1, Ordering::SeqCst);
        PREVIEW.set(false);
        let page = format!("/pulls/{}/", self.0);
        memo()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(_, key), _| {
                let view = view_key(key) && key.get(2) == Some(&self.0);
                !view && !key.iter().any(|arg| arg.contains(&page))
            });
    }
}

/// The memoized answer for one files argv, or None when the argv is not a
/// pulls/<n>/files read (the caller runs gh as today).
pub(crate) fn answer(cwd: &Path, args: &[String]) -> Option<(bool, String)> {
    let key = key(args)?;
    memo()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(cwd.to_path_buf(), key))
        .map(|a| (a.0, a.1.clone()))
}

/// Store one page a preview read through another door; any other argv stores
/// nothing.
pub(crate) fn remember_page(cwd: &Path, args: &[String], value: (bool, String)) {
    if PREVIEW.get() && page_key(args) {
        remember(cwd, args, value);
    }
}

/// Store one files answer. A failed read stores nothing, so the next
/// projection retries the network as today.
pub(crate) fn remember(cwd: &Path, args: &[String], value: (bool, String)) {
    let Some(key) = key(args).filter(|_| value.0) else {
        return;
    };
    memo()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((cwd.to_path_buf(), key), Arc::new(value));
}

#[cfg(test)]
#[path = "gh_files_cache_tests.rs"]
mod tests;
