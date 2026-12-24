//! How many tokens this machine's agents have spent: every claude and codex
//! transcript on disk, subagent files included, counted once per change.
//!
//! The first count reads tens of gigabytes, so it runs in slices: one call
//! reads files until its budget is spent or `stop` is set, then saves. Each
//! file keeps its tokens by local day and model, so a later reader can split
//! the total without reading the transcripts again. A transcript its harness
//! has since deleted keeps its count: those tokens were still spent.

use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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

/// The count so far. It is whole when `counted` equals `on_disk`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenTotals {
    pub tokens: u64,
    /// The first local day any transcript names.
    pub since: Option<String>,
    pub counted: u64,
    pub on_disk: u64,
}

impl TokenTotals {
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
    let cells = || store.files.values().flat_map(|f| &f.cells);
    let counted = found.iter().filter(|f| store.files.contains_key(&key(f)));
    TokenTotals {
        tokens: cells().map(|c| c.tokens.sum()).sum(),
        since: cells().filter_map(|c| c.day.clone()).min(),
        counted: counted.count() as u64,
        on_disk: found.len() as u64,
    }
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

    /// A row stamp at a local wall-clock time, so the day a test expects is
    /// the day in whatever zone it runs.
    fn at(day: u32, hour: u32, minute: u32) -> String {
        let local = Local.with_ymd_and_hms(2026, 12, day, hour, minute, 0);
        local.earliest().unwrap().to_utc().to_rfc3339()
    }

    fn claude_row(id: &str, model: &str, stamp: String, input: u64) -> String {
        json!({"type": "assistant", "timestamp": stamp, "message": {
            "id": id, "role": "assistant", "model": model,
            "usage": {"input_tokens": input, "output_tokens": 1,
                "cache_read_input_tokens": 10, "cache_creation_input_tokens": 0}}})
        .to_string()
    }

    fn codex_total(stamp: String, input: u64, cached: u64, output: u64) -> String {
        json!({"type": "event_msg", "timestamp": stamp, "payload": {"type": "token_count",
            "info": {"total_token_usage": {"input_tokens": input,
                "cached_input_tokens": cached, "output_tokens": output}}}})
        .to_string()
    }

    fn codex_model(model: &str) -> String {
        json!({"type": "turn_context", "payload": {"model": model}}).to_string()
    }

    fn written(dir: &Path, name: &str, rows: &[String]) -> Found {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, rows.join("\n") + "\n").unwrap();
        claude_file(path).unwrap()
    }

    fn spent(cells: &[Cell]) -> Vec<(String, String, u64)> {
        cells
            .iter()
            .map(|c| {
                let word = |v: &Option<String>| v.clone().expect("every row names both");
                (word(&c.day), word(&c.model), c.tokens.sum())
            })
            .collect()
    }

    #[test]
    fn each_day_and_model_has_its_own_cell_and_cells_sum_to_the_total() {
        let dir = tempfile::tempdir().unwrap();
        let claude = written(
            dir.path(),
            "claude.jsonl",
            &[
                claude_row("m1", "opus", at(1, 23, 58), 100),
                // The same message again: one spend.
                claude_row("m1", "opus", at(1, 23, 59), 100),
                claude_row("m2", "opus", at(2, 0, 1), 200),
                claude_row("m3", "haiku", at(2, 0, 2), 300),
            ],
        );
        assert_eq!(
            spent(&count(&claude.path).unwrap()),
            [
                ("2026-12-01".into(), "opus".into(), 111),
                ("2026-12-02".into(), "haiku".into(), 311),
                ("2026-12-02".into(), "opus".into(), 211),
            ]
        );
        let codex = written(
            dir.path(),
            "rollout-1.jsonl",
            &[
                codex_model("sol"),
                // 90 of the 100 input tokens came from the cache.
                codex_total(at(1, 23, 59), 100, 90, 5),
                codex_total(at(2, 0, 1), 150, 130, 10),
                codex_model("luna"),
                // The running total fell: this count began again.
                codex_total(at(2, 0, 2), 40, 0, 2),
            ],
        );
        assert_eq!(
            spent(&count(&codex.path).unwrap()),
            [
                ("2026-12-01".into(), "sol".into(), 105),
                ("2026-12-02".into(), "luna".into(), 42),
                ("2026-12-02".into(), "sol".into(), 55),
            ]
        );
        let store = dir.path().join("intel/token-totals.json");
        let go = AtomicBool::new(false);
        let all = advance_over(&store, vec![claude, codex], LONG, &go).unwrap();
        assert_eq!((all.tokens, all.counted, all.on_disk), (835, 2, 2));
        assert_eq!(all.since.as_deref(), Some("2026-12-01"));
        assert!(all.is_whole());
    }

    #[test]
    fn a_stopped_count_keeps_what_it_read_and_goes_on_from_there() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("token-totals.json");
        let file = |i: u32| {
            let row = claude_row("m", "opus", at(1, 9, 0), 89);
            written(dir.path(), &format!("p/{i}.jsonl"), &[row])
        };
        let found = || (0..3).map(file).collect::<Vec<_>>();
        let first = vec![file(0)];
        let go = AtomicBool::new(false);
        advance_over(&store, first, LONG, &go).unwrap();

        let stop = AtomicBool::new(true);
        let held = advance_over(&store, found(), LONG, &stop).unwrap();
        assert_eq!((held.tokens, held.counted, held.on_disk), (100, 1, 3));
        assert!(!held.is_whole());
        // A spent budget reads nothing either.
        let idle = advance_over(&store, found(), Duration::ZERO, &go).unwrap();
        assert_eq!(idle, held);

        let done = advance_over(&store, found(), LONG, &go).unwrap();
        assert_eq!((done.tokens, done.counted, done.on_disk), (300, 3, 3));
    }

    #[test]
    fn every_root_and_subagent_file_counts_and_a_linked_project_counts_once() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        written(&projects, "real/s1.jsonl", &[]);
        written(&projects, "real/s1/subagents/a.jsonl", &[]);
        written(&projects, "real/s1/tool-results/b.jsonl", &[]);
        std::os::unix::fs::symlink(projects.join("real"), projects.join("link")).unwrap();
        // An isolated account's root holds its own project and a linked one.
        let account = dir.path().join("account/projects");
        written(&account, "own/s2.jsonl", &[]);
        std::os::unix::fs::symlink(projects.join("real"), account.join("link")).unwrap();
        assert_eq!(claude_files(&[projects, account]).len(), 3);
    }
}
