//! How many tokens this machine's agents have spent: every claude and codex
//! transcript on disk, subagent files included, counted once per change.
//!
//! The first count reads tens of gigabytes, so it runs in slices: one call
//! reads files until its budget is spent or `stop` is set, then saves. Each
//! file keeps its tokens by local day and model, so a later reader can split
//! the total without reading the transcripts again. A transcript its harness
//! has since deleted keeps its count: those tokens were still spent.
//!
//! A message counts once in each file that holds it. A resumed or forked
//! session copies old messages into its own file, so those count again. On
//! one machine that was 2.3% of the claude tokens. The store keeps no message
//! ids to tell the copies apart.

use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::gh_budget::{lock_path, FileLock};
use crate::session_activity::{ActivityFold, Tokens};

/// A store of another version is counted again from nothing.
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Store {
    version: u32,
    files: BTreeMap<String, FileTotals>,
}

#[derive(Serialize, Deserialize)]
struct FileTotals {
    size: u64,
    mtime: u64,
    harness: String,
    cells: Vec<Cell>,
}

/// The tokens one file spent on one local day (`YYYY-MM-DD`) with one model.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Cell {
    day: Option<String>,
    model: Option<String>,
    tokens: Tokens,
}

/// The tokens of one local day, harness and model, over every transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenCell {
    pub day: Option<NaiveDate>,
    pub harness: String,
    pub model: Option<String>,
    pub tokens: u64,
    /// The part of `tokens` that was read from the prompt cache.
    pub cache_read: u64,
}

/// The count so far. It is whole when `counted` equals `on_disk`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenTotals {
    pub tokens: u64,
    /// The first local day any transcript names.
    pub since: Option<NaiveDate>,
    pub counted: u64,
    pub on_disk: u64,
    /// What `tokens` is made of: one cell per day, harness and model.
    pub cells: Vec<TokenCell>,
}

impl TokenTotals {
    /// The total and its first day come from the cells, so no split can
    /// disagree with them.
    pub fn of(cells: Vec<TokenCell>, counted: u64, on_disk: u64) -> Self {
        Self {
            tokens: cells.iter().map(|c| c.tokens).sum(),
            since: cells.iter().filter_map(|c| c.day).min(),
            counted,
            on_disk,
            cells,
        }
    }

    pub fn is_whole(&self) -> bool {
        self.counted == self.on_disk
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TotalsError {
    #[error("no agents home is declared")]
    NoHome,
    #[error("another process is counting")]
    Busy,
    #[error("the token count could not be saved: {0}")]
    Io(#[from] std::io::Error),
}

/// One transcript as the walk found it.
struct Found {
    path: PathBuf,
    harness: &'static str,
    size: u64,
    mtime: u64,
}

/// Run this thread behind everything else on the machine. It touches the
/// calling thread alone, so a window in the same process keeps its speed.
pub fn lower_this_thread() {
    #[cfg(target_os = "macos")]
    // SAFETY: setpriority takes three integers and no pointer. With
    // PRIO_DARWIN_THREAD and 0 it names the calling thread only. A refusal
    // leaves the thread at its old priority, which is still correct.
    unsafe {
        libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG);
    }
}

/// Read transcripts the store has not counted, and those that changed, until
/// `budget` is spent or `stop` is set. Both are checked between files.
pub fn advance(budget: Duration, stop: &AtomicBool) -> Result<TokenTotals, TotalsError> {
    let home = crate::paths::AgentsHome::from_env_opt().ok_or(TotalsError::NoHome)?;
    let store = home.root().join("intel").join("token-totals.json");
    let mut found = claude_files(&crate::backlog::session_cli::claude_transcript_roots());
    let codex = crate::codex_store::codex_sessions(None, 0);
    found.extend(codex.into_iter().map(|f| Found {
        path: f.path,
        harness: "codex",
        size: f.size,
        mtime: f.mtime_secs,
    }));
    advance_over(&store, found, budget, stop)
}

fn advance_over(
    path: &Path,
    found: Vec<Found>,
    budget: Duration,
    stop: &AtomicBool,
) -> Result<TokenTotals, TotalsError> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _lock = FileLock::try_acquire(&lock_path(path)).map_err(|_| TotalsError::Busy)?;
    let mut store = load(path);
    // Files never counted go first, then the changed ones, longest unread
    // first, so no file waits behind the same busy ones every time.
    let mut due: Vec<(Option<u64>, &Found)> = found
        .iter()
        .filter_map(|f| match store.files.get(&key(f)) {
            None => Some((None, f)),
            Some(t) if (t.size, t.mtime) == (f.size, f.mtime) => None,
            Some(t) => Some((Some(t.mtime), f)),
        })
        .collect();
    due.sort_by_key(|(read, _)| *read);
    let started = Instant::now();
    let mut read = false;
    for (_, file) in due {
        if stop.load(Ordering::Relaxed) || started.elapsed() >= budget {
            break;
        }
        // A transcript deleted or locked since the walk is tried again on
        // the next call; until then it counts as not read.
        let Ok(cells) = count(&file.path) else {
            continue;
        };
        read = true;
        store.files.insert(
            key(file),
            FileTotals {
                size: file.size,
                mtime: file.mtime,
                harness: file.harness.to_string(),
                cells,
            },
        );
    }
    if read {
        save(path, &store)?;
    }
    Ok(totals(&store, &found))
}

fn key(f: &Found) -> String {
    f.path.display().to_string()
}

fn totals(store: &Store, found: &[Found]) -> TokenTotals {
    let mut merged: BTreeMap<_, (u64, u64)> = BTreeMap::new();
    for file in store.files.values() {
        for c in &file.cells {
            let day: Option<NaiveDate> = c.day.as_deref().and_then(|d| d.parse().ok());
            let sum = merged
                .entry((day, file.harness.as_str(), c.model.as_deref()))
                .or_default();
            sum.0 += c.tokens.sum();
            sum.1 += c.tokens.cache_read;
        }
    }
    let cells = merged
        .into_iter()
        .map(|((day, harness, model), (tokens, cache_read))| TokenCell {
            day,
            harness: harness.to_string(),
            model: model.map(str::to_string),
            tokens,
            cache_read,
        })
        .collect();
    let counted = found.iter().filter(|f| store.files.contains_key(&key(f)));
    TokenTotals::of(cells, counted.count() as u64, found.len() as u64)
}

/// A missing, damaged or older store starts empty.
fn load(path: &Path) -> Store {
    std::fs::read(path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<Store>(&raw).ok())
        .filter(|s| s.version == VERSION)
        .unwrap_or(Store {
            version: VERSION,
            files: BTreeMap::new(),
        })
}

/// Temp file plus rename, so a crash leaves the old count or the new one.
fn save(path: &Path, store: &Store) -> Result<(), TotalsError> {
    use std::os::unix::fs::OpenOptionsExt;
    let doc = serde_json::to_vec(store).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?
        .write_all(&doc)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// One transcript's cells. The fold owns the row rules.
fn count(path: &Path) -> std::io::Result<Vec<Cell>> {
    let mut lines = BufReader::with_capacity(1 << 20, std::fs::File::open(path)?);
    let mut fold = ActivityFold::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        // Only these rows carry usage or name a codex model. The rest are
        // most of the bytes, and need no parse.
        let useful = ["\"assistant\"", "\"token_count\"", "\"turn_context\""];
        if !useful.iter().any(|word| text.contains(word)) {
            continue;
        }
        if let Ok(row) = serde_json::from_str(&text) {
            fold.row(&row);
        }
    }
    Ok(fold
        .finish()
        .cells
        .into_iter()
        .map(|((day, model), tokens)| Cell {
            day: day.map(|d| d.to_string()),
            model,
            tokens,
        })
        .collect())
}

/// Every claude transcript below `projects`: a project's own files, and the
/// ones in a session's `subagents` folder. A project folder can be a link to
/// another one, so each resolves first and is walked once.
fn claude_files(roots: &[PathBuf]) -> Vec<Found> {
    let mut walked = HashSet::new();
    let mut out = Vec::new();
    for project in roots.iter().flat_map(|root| entries(root)) {
        let Ok(project) = std::fs::canonicalize(project) else {
            continue;
        };
        if !walked.insert(project.clone()) {
            continue;
        }
        for path in entries(&project) {
            if path.is_dir() {
                subagent_files(&path.join("subagents"), &mut out);
            } else {
                out.extend(claude_file(path));
            }
        }
    }
    out
}

fn subagent_files(dir: &Path, out: &mut Vec<Found>) {
    for path in entries(dir) {
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            subagent_files(&path, out);
        } else {
            out.extend(claude_file(path));
        }
    }
}

/// A folder that is gone or unreadable holds no transcripts to count.
fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
}

fn claude_file(path: PathBuf) -> Option<Found> {
    if path.extension().is_none_or(|e| e != "jsonl") {
        return None;
    }
    let meta = std::fs::metadata(&path).ok()?;
    let mtime = meta.modified().ok()?;
    let mtime = mtime.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(Found {
        path,
        harness: "claude",
        size: meta.len(),
        mtime: mtime.as_secs(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, TimeZone};
    use serde_json::json;

    const LONG: Duration = Duration::from_secs(60);

    fn written(path: PathBuf, rows: &[serde_json::Value]) -> Found {
        let rows: Vec<_> = rows.iter().map(|r| r.to_string()).collect();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, rows.join("\n") + "\n").unwrap();
        claude_file(path).unwrap()
    }

    /// The walk and the count together: two account roots that share a linked
    /// project, a subagent file, a tool result that is no transcript, and a
    /// codex file, 100 tokens each.
    #[test]
    fn each_transcript_counts_once_and_a_stopped_count_goes_on_from_there() {
        let stamp = Local.with_ymd_and_hms(2026, 12, 1, 9, 0, 0);
        let stamp = stamp.earliest().unwrap().to_utc().to_rfc3339();
        let claude = [json!({"type": "assistant", "timestamp": stamp, "message": {
            "id": "m", "role": "assistant", "model": "opus",
            "usage": {"input_tokens": 89, "output_tokens": 1, "cache_read_input_tokens": 10}}})];
        let codex = [
            json!({"type": "turn_context", "payload": {"model": "sol"}}),
            json!({"type": "event_msg", "timestamp": stamp, "payload": {"type": "token_count",
                "info": {"total_token_usage": {"input_tokens": 95,
                    "cached_input_tokens": 90, "output_tokens": 5}}}}),
        ];
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        let account = dir.path().join("account/projects");
        for name in [
            "s1.jsonl",
            "s1/subagents/a.jsonl",
            "s1/tool-results/b.jsonl",
        ] {
            written(projects.join("real").join(name), &claude);
        }
        written(account.join("own/s2.jsonl"), &claude);
        for link in [projects.join("link"), account.join("link")] {
            std::os::unix::fs::symlink(projects.join("real"), link).unwrap();
        }
        let roots = [projects, account];
        let found = || {
            let mut found = claude_files(&roots);
            found.push(Found {
                harness: "codex",
                ..written(dir.path().join("codex/rollout-1.jsonl"), &codex)
            });
            found
        };
        let store = dir.path().join("intel/token-totals.json");
        let go = AtomicBool::new(false);
        advance_over(&store, found().split_off(3), LONG, &go).unwrap();

        let stop = AtomicBool::new(true);
        let held = advance_over(&store, found(), LONG, &stop).unwrap();
        assert_eq!((held.tokens, held.counted, held.on_disk), (100, 1, 4));
        assert!(!held.is_whole());
        // A spent budget reads nothing either.
        let idle = advance_over(&store, found(), Duration::ZERO, &go).unwrap();
        assert_eq!(idle, held);

        let done = advance_over(&store, found(), LONG, &go).unwrap();
        assert_eq!((done.tokens, done.counted, done.on_disk), (400, 4, 4));
        let day = NaiveDate::from_ymd_opt(2026, 12, 1);
        assert_eq!(done.since, day);
        assert!(done.is_whole());
        // Three claude files share one cell, and codex keeps its own.
        let cell = |harness: &str, model: &str, tokens, cache_read| TokenCell {
            day,
            harness: harness.into(),
            model: Some(model.into()),
            tokens,
            cache_read,
        };
        assert_eq!(
            done.cells,
            [
                cell("claude", "opus", 300, 30),
                cell("codex", "sol", 100, 90)
            ]
        );
    }
}
