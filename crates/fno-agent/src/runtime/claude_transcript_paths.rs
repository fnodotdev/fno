//! The claude transcript resolver behind the provider-cap sweep.
//!
//! One native answer for every non-codex row: each id (a full uuid or the
//! 8-hex short id the registry row carries) resolves against the claude
//! projects store the way `fno agent session peek` resolves. This used to be a
//! hidden Python command (`fno agent transcript-paths`) the sweep shelled
//! out to; the resolver lives here now and the Python command is gone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::provider_cap::ClaudePaths;

/// Writes this far past an exit stamp must land before the transcript
/// counts as a comeback. A deliberate stop's own teardown (the final
/// session record, the summary write) lands within seconds of the stamp,
/// so those writes never read as life; a worker that kept running, or
/// came back after a restart, keeps writing for minutes and clears it.
pub(crate) const EXIT_COMEBACK_MARGIN_S: i64 = 120;

/// True when the transcript file's mtime proves writes landed more than
/// [`EXIT_COMEBACK_MARGIN_S`] past `exited_s`. A missing or unreadable
/// file answers false: silence never proves life, the same rule the
/// freshness windows keep.
pub(crate) fn transcript_advanced_past(path: &Path, exited_s: i64) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    let Ok(mtime_s) = modified.duration_since(std::time::UNIX_EPOCH) else {
        return false;
    };
    mtime_s.as_secs() as i64 > exited_s + EXIT_COMEBACK_MARGIN_S
}

/// One store hit: `<projects>/*/<id>*.jsonl`.
#[derive(Clone)]
pub(crate) struct Hit {
    pub(crate) path: PathBuf,
    /// The file name: the stem-identity key across project dirs.
    pub(crate) name: String,
}

/// Every transcript in the store: `<projects>/*/*.jsonl`, sorted by path. A
/// dotted stem is a sibling artifact (`<uuid>.orphaned-...`), never a
/// transcript. Built once per batch and shared across the ids, the way the
/// deleted Python bridge shared its listing.
pub(crate) fn store_listing(projects_root: &Path) -> Vec<Hit> {
    let Ok(dirs) = std::fs::read_dir(projects_root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = dirs.flatten().map(|e| e.path()).collect();
    // Every path in one dir sorts together, so dir order then file order is
    // path order.
    dirs.sort();
    dirs.iter()
        .flat_map(|dir| dir_listing_cached(dir))
        .collect()
}

#[cfg(test)]
thread_local! {
    /// Store folders this thread's walks visited.
    pub(crate) static FOLDER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

static STORE_DIRS: crate::stamp_cache::StampCache<Vec<Hit>> = crate::stamp_cache::StampCache::new();

/// [`dir_listing`] through [`STORE_DIRS`]. The store holds thousands of
/// project dirs and tens of thousands of transcripts; re-listing all of
/// them on every daemon list call was most of its idle CPU.
fn dir_listing_cached(dir: &Path) -> Vec<Hit> {
    #[cfg(test)]
    FOLDER_READS.with(|n| n.set(n.get() + 1));
    STORE_DIRS
        .get_or_read(dir, |d| Some(dir_listing(d)))
        .unwrap_or_default()
}

/// The transcripts of one project dir, sorted by path. An unreadable dir
/// lists nothing.
pub(crate) fn dir_listing(dir: &Path) -> Vec<Hit> {
    let Ok(files) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut hits = Vec::new();
    for file in files.flatten() {
        let name_os = file.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".jsonl") else {
            continue;
        };
        if stem.contains('.') {
            continue;
        }
        hits.push(Hit {
            path: file.path(),
            name: name.to_string(),
        });
    }
    hits.sort_by(|a, b| a.path.cmp(&b.path));
    hits
}

/// True iff the transcript holds at least one user/assistant turn: a real
/// conversation, not a metadata-only stub. Short-circuits on the first
/// conversational record, so a multi-MB transcript costs a few KB. A file we
/// cannot read is not proof of conversation.
fn has_conversation(path: &Path) -> bool {
    let Ok(f) = std::fs::File::open(path) else {
        return false;
    };
    for line in std::io::BufRead::lines(std::io::BufReader::new(f)) {
        let Ok(line) = line else {
            return false;
        };
        let Ok(rec) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        if matches!(
            rec.get("type").and_then(|t| t.as_str()),
            Some("user") | Some("assistant")
        ) {
            return true;
        }
    }
    false
}

/// The newest-mtime hit, statting defensively so a file vanishing mid-scan
/// never sinks the resolution. `None` only when every stat failed. Equal
/// mtimes keep the first sorted (a deterministic tie).
fn newest(hits: &[&Hit]) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, &Hit)> = None;
    for hit in hits {
        let Ok(mt) = std::fs::metadata(&hit.path).and_then(|m| m.modified()) else {
            continue;
        };
        if best.as_ref().map_or(true, |(b, _)| mt > *b) {
            best = Some((mt, *hit));
        }
    }
    best.map(|(_, h)| h.path.clone())
}

/// One id's answer out of a shared listing, or `None` when the id resolves
/// to nothing in it.
pub(crate) fn choose_from(listing: &[Hit], id: &str) -> Option<PathBuf> {
    let hits: Vec<&Hit> = listing.iter().filter(|h| h.name.starts_with(id)).collect();
    let first = *hits.first()?;
    if hits.iter().any(|h| h.name != first.name) {
        // A short prefix matched two DISTINCT session uuids across the store:
        // genuinely ambiguous. The first sorted wins, never a guess across
        // two sessions.
        return Some(first.path.clone());
    }
    if hits.len() == 1 {
        return Some(first.path.clone());
    }
    // One session copied across canonical + worktree dirs (EnterWorktree
    // re-keys the transcript; CC leaves a stub in the other dir). Mtime alone
    // is a trap: the stub's creation can post-date the real transcript's
    // last turn. Prefer copies that actually carry conversation, newest write
    // among those; all-stubs falls back to newest of all.
    let conversational: Vec<&Hit> = hits
        .iter()
        .copied()
        .filter(|h| has_conversation(&h.path))
        .collect();
    if conversational.is_empty() {
        newest(&hits)
    } else {
        newest(&conversational)
    }
}

/// One id's transcript against its own fresh store walk: the shape the
/// tests exercise.
#[cfg(test)]
fn resolve_one(projects_root: &Path, id: &str) -> Option<PathBuf> {
    // An empty id matches every transcript (the ambiguous branch would hand
    // back the store's first file); it reads missing-input, never an answer.
    if id.is_empty() {
        return None;
    }
    choose_from(&store_listing(projects_root), id)
}

/// The session-row writer's claude leg: one id, one fresh store walk. `None`
/// reads `no-transcript` to the caller, never an error.
pub(crate) fn resolve_transcript(projects_root: &Path, id: &str) -> Option<PathBuf> {
    if id.is_empty() {
        return None;
    }
    choose_from(&store_listing(projects_root), id)
}

/// The provider-cap sweep's claude bridge: every non-codex row's id answered
/// in one pass, keyed by the id the row itself carries. The store is walked
/// once per batch and the listing shared; a miss is final for this pass, and
/// the next sweep finds a transcript written since. A resolved id
/// maps to its transcript path; an unresolved id is absent (the snapshot
/// reads the named unknown). The `Result` keeps the sweep's failure
/// contract: a broken resolver reads a named unknown, never a false "fine".
pub fn claude_transcript_paths(projects_root: PathBuf) -> ClaudePaths {
    Box::new(move |ids: &[String]| {
        let mut out = BTreeMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let listing = store_listing(&projects_root);
        for id in ids {
            // An empty id matches every transcript (the ambiguous branch
            // would hand back the store's first file); it reads
            // missing-input, never an answer.
            if id.is_empty() {
                continue;
            }
            if let Some(path) = choose_from(&listing, id) {
                out.insert(id.clone(), path.to_string_lossy().to_string());
            }
        }
        Ok(out)
    })
}

#[cfg(test)]
#[path = "claude_transcript_paths_tests.rs"]
mod tests;
