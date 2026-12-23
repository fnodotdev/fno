//! The tick's durable state: the per-PR watermark store and the per-repo
//! branch-provenance cache.
//!
//! A PR with no entry is first-seen: the tick records it without firing, so a
//! corrupt or missing store re-baselines from GitHub instead of mass-firing.
//! Keys are `owner/repo#number`; a bare number is not globally unique.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::pr_park::Paths;

const CACHE_RELPATH: &str = ".fno/branch-provenance.json";
const SWEPT_RELPATH: &str = ".fno/stranded-swept-at";
const CUT_STREAK_RELPATH: &str = ".fno/stranded-cut-streak";

pub(crate) fn make_key(repo_slug: Option<&str>, pr: i64) -> Option<String> {
    let key = format!(
        "{}#{pr}",
        repo_slug.filter(|s| !s.is_empty())?.to_lowercase()
    );
    parse_key(&key).map(|_| key)
}

pub(crate) fn parse_key(key: &str) -> Option<(String, i64)> {
    let (slug, number) = key.split_once('#')?;
    let (owner, repo) = slug.split_once('/')?;
    let name_ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    let digits = !number.is_empty()
        && !number.starts_with('0')
        && number.chars().all(|c| c.is_ascii_digit());
    if !name_ok(owner) || !name_ok(repo) || !digits {
        return None;
    }
    Some((slug.to_lowercase(), number.parse().ok()?))
}

fn nonnegative(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0)
            .max(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0).max(0),
        Some(Value::Bool(true)) => 1,
        _ => 0,
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Bool(true)) => true,
    }
}

/// Collapse duplicate watermark values without losing dispatched work.
fn merge_entries(
    legacy: &Map<String, Value>,
    canonical: &Map<String, Value>,
) -> Map<String, Value> {
    let mut merged = legacy.clone();
    merged.extend(canonical.clone());
    let newest = [legacy, canonical]
        .iter()
        .filter_map(|e| e.get("last_review_ts").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .max()
        .map(str::to_string);
    merged.insert("last_review_ts".into(), json!(newest));
    // A terminal observation must not read back OPEN from its duplicate.
    let terminal =
        |v: Option<&Value>| matches!(v.and_then(Value::as_str), Some("MERGED" | "CLOSED"));
    if !terminal(merged.get("last_seen_state")) && terminal(legacy.get("last_seen_state")) {
        merged.insert("last_seen_state".into(), legacy["last_seen_state"].clone());
    }
    merged.insert(
        "merge_dispatched".into(),
        json!(truthy(legacy.get("merge_dispatched")) || truthy(canonical.get("merge_dispatched"))),
    );
    merged.insert(
        "retries".into(),
        json!(nonnegative(legacy.get("retries")).max(nonnegative(canonical.get("retries")))),
    );
    let parked = [canonical.get("parked"), legacy.get("parked")]
        .into_iter()
        .find(|v| truthy(*v))
        .flatten()
        .cloned()
        .unwrap_or(Value::Null);
    merged.insert("parked".into(), parked);
    merged
}

pub(crate) fn default_store_path(cwd: &Path) -> PathBuf {
    Paths::resolve(cwd).state
}

/// Keeps delivery retries apart from the observed PR-state cache.
pub(crate) fn delivery_path(store: &Path) -> PathBuf {
    let stem = store
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("state");
    let ext = store.extension().and_then(|s| s.to_str()).unwrap_or("json");
    store.with_file_name(format!("{stem}-delivery.{ext}"))
}

#[derive(Debug, Default)]
pub(crate) struct Normalization {
    pub normalized: Vec<Value>,
    pub dropped: Vec<Value>,
}

/// Atomic JSON store. Every write takes the flock the Rust pr-park mutations
/// hold and replays this tick's own changes over the file on disk, so a park
/// sweep that rewrote the file during a long merge is merged, never clobbered.
pub(crate) struct Store {
    path: PathBuf,
    data: Map<String, Value>,
    /// This tick's changes since the last persist; `None` removes the key.
    dirty: BTreeMap<String, Option<Value>>,
}

impl Store {
    pub(crate) fn load(path: PathBuf) -> Store {
        let data = read_or_reset(&path);
        Store {
            path,
            data,
            dirty: BTreeMap::new(),
        }
    }

    pub(crate) fn data(&self) -> &Map<String, Value> {
        &self.data
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        self.data.get(key)
    }

    /// Upsert in memory; the next persist carries it.
    pub(crate) fn put(&mut self, key: &str, entry: Value) {
        self.data.insert(key.to_string(), entry.clone());
        self.dirty.insert(key.to_string(), Some(entry));
    }

    /// Remove in memory; whether a row was there is the receipt's evidence.
    pub(crate) fn remove(&mut self, key: &str) -> bool {
        let existed = self.data.remove(key).is_some();
        if existed {
            self.dirty.insert(key.to_string(), None);
        }
        existed
    }

    /// Upsert and persist at once: a mid-tick cut must keep the write.
    pub(crate) fn set(&mut self, key: &str, entry: Value) -> Result<(), String> {
        self.put(key, entry);
        self.persist()
    }

    pub(crate) fn persist(&mut self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let lock_path = PathBuf::from(format!("{}.lock", self.path.display()));
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&lock_path)
            .map_err(|e| e.to_string())?;
        use std::os::fd::AsRawFd;
        // SAFETY: flock on a file this function owns; closing it releases.
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) };
        let mut fresh = read_or_reset(&self.path);
        for (key, change) in &self.dirty {
            match change {
                Some(entry) => {
                    fresh.insert(key.clone(), entry.clone());
                }
                None => {
                    fresh.remove(key);
                }
            }
        }
        write_atomic(&self.path, &fresh)?;
        self.data = fresh;
        self.dirty.clear();
        Ok(())
    }

    /// Rewrite legacy keys to qualified keys, and keys recorded under a
    /// former repo name to their canonical slug (the rename aliases), so an
    /// old-org key lands on its canonical twin and the tick never sweeps a
    /// dead repo. A bare number is recoverable only when exactly one
    /// qualified twin exists; anything else is dropped, because a
    /// same-numbered PR in another repo would inherit a parked or
    /// merge_dispatched record and stay silently suppressed forever.
    pub(crate) fn normalize_keys(&mut self, aliases: &BTreeMap<String, String>) -> Normalization {
        let snapshot: Vec<(String, Value)> = self
            .data
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut by_number: BTreeMap<i64, std::collections::BTreeSet<String>> = BTreeMap::new();
        for (raw, _) in &snapshot {
            if let Some((slug, number)) = parse_key(raw) {
                let slug = crate::backlog::pr_link::canonical_repo_slug(&slug, aliases);
                by_number
                    .entry(number)
                    .or_default()
                    .insert(format!("{slug}#{number}"));
            }
        }
        let mut out = Normalization::default();
        let mut rebuilt: Map<String, Value> = Map::new();
        let invalid =
            |key: &str| json!({"key": key, "reason": "invalid-entry", "state": "UNKNOWN"});
        let mut bare = Vec::new();
        for (raw, entry) in &snapshot {
            let Some((slug, number)) = parse_key(raw) else {
                bare.push((raw, entry));
                continue;
            };
            let Some(row) = entry.as_object() else {
                out.dropped.push(invalid(raw));
                continue;
            };
            let slug = crate::backlog::pr_link::canonical_repo_slug(&slug, aliases);
            let canonical = format!("{slug}#{number}");
            match rebuilt.get(&canonical).and_then(Value::as_object) {
                Some(existing) => {
                    let merged = merge_entries(row, existing);
                    rebuilt.insert(canonical.clone(), Value::Object(merged));
                    out.normalized.push(json!({"from": raw, "to": canonical}));
                }
                None => {
                    rebuilt.insert(canonical.clone(), entry.clone());
                    if *raw != canonical {
                        out.normalized.push(json!({"from": raw, "to": canonical}));
                    }
                }
            }
        }
        for (raw, entry) in bare {
            let Some(row) = entry.as_object() else {
                out.dropped.push(invalid(raw));
                continue;
            };
            let number = raw.parse::<i64>().ok().filter(|n| *n > 0);
            let digits = !raw.is_empty() && raw.chars().all(|c| c.is_ascii_digit());
            let reason = match number.filter(|_| digits) {
                Some(n) => {
                    let targets = by_number.get(&n);
                    if let Some(only) = targets
                        .filter(|t| t.len() == 1)
                        .and_then(|t| t.iter().next())
                    {
                        let empty = Map::new();
                        let existing = rebuilt
                            .get(only)
                            .and_then(Value::as_object)
                            .unwrap_or(&empty);
                        let merged = merge_entries(row, existing);
                        rebuilt.insert(only.clone(), Value::Object(merged));
                        out.normalized.push(json!({"from": raw, "to": only}));
                        continue;
                    }
                    if targets.is_some_and(|t| t.len() > 1) {
                        "ambiguous-key"
                    } else {
                        "unresolvable-key"
                    }
                }
                None => "invalid-key",
            };
            let state = row
                .get("last_seen_state")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("UNKNOWN");
            out.dropped
                .push(json!({"key": raw, "reason": reason, "state": state}));
        }
        for (raw, _) in &snapshot {
            if !rebuilt.contains_key(raw) {
                self.remove(raw);
            }
        }
        for (key, entry) in rebuilt {
            if self.data.get(&key) != Some(&entry) {
                self.put(&key, entry);
            }
        }
        out
    }
}

fn read_or_reset(path: &Path) -> Map<String, Value> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Map::new(),
        Err(err) => {
            eprintln!(
                "pr-watch: {} is unreadable ({err}); re-baselining",
                path.display()
            );
            return Map::new();
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => map,
        _ => {
            eprintln!("pr-watch: {} is corrupt; re-baselining", path.display());
            Map::new()
        }
    }
}

fn write_atomic(path: &Path, data: &Map<String, Value>) -> Result<(), String> {
    let text = serde_json::to_string_pretty(data).map_err(|e| e.to_string())? + "\n";
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    // A concurrent sweeper can remove the tmp between write and rename; one
    // rewrite beats aborting the caller's queue walk.
    for attempt in 0..2 {
        let mut tmp = tempfile::Builder::new()
            .prefix(".pr-watcher-state.tmp.")
            .tempfile_in(parent)
            .map_err(|e| e.to_string())?;
        tmp.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        match tmp.persist(path) {
            Ok(_) => return Ok(()),
            Err(err) if attempt == 0 && err.error.kind() == std::io::ErrorKind::NotFound => {
                continue
            }
            Err(err) => return Err(err.error.to_string()),
        }
    }
    Ok(())
}

/// When the stranded leg last finished a root's sweep, in epoch seconds; 0
/// for a root never swept. The tick orders roots oldest-first, so a root the
/// slice cut leads the next tick.
pub(crate) fn stranded_swept_at(repo: &Path) -> i64 {
    std::fs::read_to_string(repo.join(SWEPT_RELPATH))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// Consecutive ticks whose slice cut this root before it finished; 0 for a
/// root that last finished or was never cut.
pub(crate) fn stranded_cut_streak(repo: &Path) -> u32 {
    std::fs::read_to_string(repo.join(CUT_STREAK_RELPATH))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// Count one more cut of this root and return the new streak. A status hint
/// never breaks the tick.
pub(crate) fn bump_stranded_cut_streak(repo: &Path) -> u32 {
    let streak = stranded_cut_streak(repo).saturating_add(1);
    let target = repo.join(CUT_STREAK_RELPATH);
    let written = target
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&target, streak.to_string()));
    if let Err(err) = written {
        eprintln!(
            "pr-watch: stranded cut-streak write failed for {}: {err}",
            repo.display()
        );
    }
    streak
}

/// Record a finished root sweep. A display-order hint never breaks the tick.
pub(crate) fn mark_stranded_swept(repo: &Path, now: i64) {
    // A finished sweep ends the root's cut streak.
    std::fs::remove_file(repo.join(CUT_STREAK_RELPATH)).ok();
    let target = repo.join(SWEPT_RELPATH);
    let written = target
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&target, now.to_string()));
    if let Err(err) = written {
        eprintln!(
            "pr-watch: stranded swept-at write failed for {}: {err}",
            repo.display()
        );
    }
}

/// Write the non-CLEAN stranded rows when they differ from the cache. The
/// native graph.md render reads this file; `docs/state-root-inventory.md`
/// holds its contract. A display cache never breaks the tick.
pub(crate) fn write_provenance_cache(repo: &Path, rows: &[Value]) -> bool {
    let out: Vec<Value> = rows
        .iter()
        .filter(|row| row.get("class").and_then(Value::as_str) != Some("CLEAN"))
        .map(|row| {
            let fact = |key: &str| {
                row.get("facts")
                    .and_then(|f| f.get(key))
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            let top = |key: &str| row.get(key).cloned().unwrap_or(Value::Null);
            json!({
                "branch": fact("branch"),
                "node": top("node"),
                "klass": top("class"),
                "unpushed": top("unpushed"),
                "has_remote": fact("has_remote"),
                "age": top("age"),
                "pr_number": fact("pr_number"),
                "live": fact("live"),
            })
        })
        .collect();
    let target = repo.join(CACHE_RELPATH);
    let current = std::fs::read_to_string(&target)
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<Value>>(&text).ok())
        .unwrap_or_default();
    let current: Vec<Value> = current.into_iter().filter(Value::is_object).collect();
    if out == current {
        return false;
    }
    let written = (|| -> std::io::Result<()> {
        let parent = target.parent().unwrap_or(repo);
        std::fs::create_dir_all(parent)?;
        let mut tmp = tempfile::Builder::new()
            .suffix(".tmp")
            .tempfile_in(parent)?;
        tmp.write_all(serde_json::to_string(&out)?.as_bytes())?;
        tmp.persist(&target).map_err(|e| e.error)?;
        Ok(())
    })();
    if let Err(err) = &written {
        eprintln!(
            "pr-watch: provenance cache write failed for {}: {err}",
            repo.display()
        );
    }
    written.is_ok()
}

/// A changed cache moves no store version, so neither render owner would see
/// it. Forget the rendered stamp: the keeper's trigger and the daemon's
/// `board_render` arm each owe a pass to a store with no stamp, and each runs
/// it under its own bound. The pass is seconds of CPU, and inside the
/// stranded slice it was the door that cut the tick.
pub(crate) fn owe_render() {
    if let Err(err) = crate::backlog::owe_render(&crate::backlog::settings::graph_path()) {
        eprintln!("pr-watch: provenance cache changed but the render stamp stayed: {err}");
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
