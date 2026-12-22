//! One whole-graph read serves every daemon arm until the graph changes.
//!
//! The change token is the store's content write counter (`api_version`,
//! bumped by every row write) plus the stat of any extra files the read folds
//! in and a fingerprint of the node claims. File stats of the graph store
//! alone move on non-content stamps (`rendered_version`) and miss a peer's
//! claim write under a remote primary; `node_claims_by_id` already reads
//! through the primary, so the fingerprint follows it. The age cap bounds
//! any input the token does not see (a clock-dependent default, an unwatched
//! file): the finest clock threshold the defaults read is the lock TTL, in
//! hours.

use std::collections::{hash_map::DefaultHasher, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

const MAX_AGE: Duration = Duration::from_secs(120);

type FileStamp = Option<(SystemTime, u64)>;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SnapshotToken {
    graph: PathBuf,
    version: i64,
    files: Vec<FileStamp>,
    claims: u64,
    source: Option<SourceRows>,
}

#[derive(Clone)]
struct SourceRows(Weak<Vec<serde_json::Value>>);

impl PartialEq for SourceRows {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for SourceRows {}

impl SnapshotToken {
    pub(crate) fn with_source(mut self, rows: Arc<Vec<serde_json::Value>>) -> Self {
        self.source = Some(SourceRows(Arc::downgrade(&rows)));
        self
    }
}

fn stamp(path: &Path) -> FileStamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn wal_of(db: &Path) -> PathBuf {
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    PathBuf::from(wal)
}

fn claims_fingerprint() -> Option<u64> {
    let claims = crate::backlog::nodes::node_claims_by_id().ok()?;
    let mut held: Vec<_> = claims
        .iter()
        .map(|(id, claim)| (id, &claim.locked_by, &claim.locked_at, claim.work))
        .collect();
    held.sort();
    let mut hasher = DefaultHasher::new();
    held.hash(&mut hasher);
    Some(hasher.finish())
}

/// The token for the graph anchored at `graph`, plus any `extra` files the
/// read also folds in. None when the claims cannot be read: the caller then
/// reads through.
pub(crate) fn token(graph: &Path, extra: &[PathBuf]) -> Option<SnapshotToken> {
    let version = crate::backlog::api_version(graph).ok()?;
    let mut files = Vec::new();
    for path in extra {
        files.push(stamp(path));
        files.push(stamp(&wal_of(path)));
    }
    Some(SnapshotToken {
        graph: graph.to_path_buf(),
        version,
        files,
        claims: claims_fingerprint()?,
        source: None,
    })
}

/// A single-slot cache of one read, valid for one token.
pub(crate) struct Snapshot<T> {
    slot: Mutex<Option<(SnapshotToken, Instant, T)>>,
    loading: Mutex<()>,
}

impl<T: Clone> Snapshot<T> {
    pub(crate) const fn new() -> Self {
        Self {
            slot: Mutex::new(None),
            loading: Mutex::new(()),
        }
    }

    /// The cached value when `token` matches and is fresh, else `read()`,
    /// stored under `token`. The token is taken before the read, so a write
    /// landing mid-read leaves a stale token the next call replaces.
    pub(crate) fn get_or_read<E>(
        &self,
        token: Option<SnapshotToken>,
        read: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        // Derived snapshots must not restart the age of held working rows.
        // Their source read owns the background freshness window.
        if background() {
            return read();
        }
        self.read_with_age(token, false, read)
    }

    fn read_with_age<E>(
        &self,
        token: Option<SnapshotToken>,
        background: bool,
        read: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let Some(token) = token else {
            return read();
        };
        // Exact readers never acquire this lock: a wake cannot queue behind
        // a background store read. Background misses coalesce before recheck.
        let _loading = background.then(|| self.loading.lock().unwrap_or_else(|e| e.into_inner()));
        {
            let slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((held, at, value)) = slot.as_ref() {
                let valid = if background {
                    held.graph == token.graph
                        && held.version == token.version
                        && at.elapsed() < Duration::from_secs(180)
                } else {
                    *held == token && at.elapsed() < MAX_AGE
                };
                if valid {
                    return Ok(value.clone());
                }
            }
        }
        let value = match read() {
            Ok(value) => value,
            Err(error) => {
                *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
                return Err(error);
            }
        };
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((token, Instant::now(), value.clone()));
        Ok(value)
    }
}

fn background() -> bool {
    crate::runtime::arm_pass::current_lane() == Some(crate::runtime::arm_pass::Lane::Background)
}

static READ_CPU: LazyLock<Mutex<HashMap<PathBuf, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn last_read_cpu_ns(graph: &Path) -> Option<u64> {
    READ_CPU
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(graph)
        .copied()
}

pub(crate) fn working_rows(
    graph: &Path,
) -> Result<Arc<Vec<serde_json::Value>>, crate::backlog::api::ApiError> {
    type Rows = Arc<Vec<serde_json::Value>>;
    static ROWS: LazyLock<Mutex<HashMap<PathBuf, Arc<Snapshot<Rows>>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let snapshot = ROWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(graph.to_path_buf())
        .or_insert_with(|| Arc::new(Snapshot::new()))
        .clone();
    snapshot.read_with_age(token(graph, &[]), background(), || {
        let started = crate::runtime::arm_pass::thread_cpu_ns();
        let rows = crate::backlog::api::rows(&crate::backlog::api::Store::new(graph))?;
        if let Some(cpu) = started
            .zip(crate::runtime::arm_pass::thread_cpu_ns())
            .map(|(start, end)| end.saturating_sub(start))
        {
            READ_CPU
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(graph.to_path_buf(), cpu);
        }
        Ok(Arc::new(rows))
    })
}

/// The one daemon-wide slot of the whole graph rows. Every arm that reads
/// the working graph plus archive shares it, so a hit is a refcount bump and
/// one miss serves them all.
pub(crate) fn shared_rows(
    graph: &Path,
    extra: &[PathBuf],
    read: impl FnOnce() -> Result<Vec<serde_json::Value>, ()>,
) -> Option<Arc<Vec<serde_json::Value>>> {
    static ROWS: Snapshot<Arc<Vec<serde_json::Value>>> = Snapshot::new();
    // Weak identity invalidates derived caches on source refresh without
    // retaining the old full graph or extending its freshness window.
    let source = working_rows(graph).ok()?;
    ROWS.read_with_age(
        token(graph, extra).map(|t| t.with_source(source)),
        false,
        || read().map(Arc::new),
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tok(claims: u64) -> SnapshotToken {
        SnapshotToken {
            graph: PathBuf::from("g"),
            version: 1,
            files: vec![None],
            claims,
            source: None,
        }
    }

    #[test]
    fn a_store_read_records_thread_cost_for_its_graph() {
        let dir = tempfile::tempdir().unwrap();
        let graph = dir.path().join("graph.db");
        crate::graph_store::seed_rows(&graph, &[]).unwrap();
        assert_eq!(last_read_cpu_ns(&graph), None);
        assert!(working_rows(&graph).unwrap().is_empty());
        let cost = last_read_cpu_ns(&graph);
        assert_eq!(
            cost.is_some(),
            crate::runtime::arm_pass::thread_cpu_ns().is_some()
        );
    }

    #[test]
    fn a_source_refresh_invalidates_derived_rows_at_the_same_store_version() {
        let snap = Snapshot::<u32>::new();
        let source = Arc::new(Vec::new());
        assert_eq!(
            snap.get_or_read(Some(tok(1).with_source(source.clone())), || Ok::<_, ()>(1)),
            Ok(1)
        );
        assert_eq!(
            snap.get_or_read(Some(tok(1).with_source(source)), || Ok::<_, ()>(2)),
            Ok(1)
        );
        assert_eq!(
            snap.get_or_read(
                Some(tok(1).with_source(Arc::new(Vec::new()))),
                || Ok::<_, ()>(3)
            ),
            Ok(3)
        );
    }

    #[test]
    fn background_reuses_changed_token_but_exact_reads_refresh() {
        let snap = Snapshot::<u32>::new();
        assert_eq!(
            snap.read_with_age(Some(tok(1)), true, || Ok::<_, ()>(1)),
            Ok(1)
        );
        assert_eq!(
            snap.read_with_age(Some(tok(2)), true, || Ok::<_, ()>(2)),
            Ok(1)
        );
        assert_eq!(
            snap.read_with_age(Some(tok(2)), false, || Ok::<_, ()>(3)),
            Ok(3)
        );
        assert_eq!(
            snap.read_with_age(Some(tok(2)), false, || Err::<u32, _>(())),
            Ok(3)
        );
        let mut changed = tok(2);
        changed.version += 1;
        assert_eq!(
            snap.read_with_age(Some(changed), true, || Ok::<_, ()>(6)),
            Ok(6)
        );
        if let Some((_, at, _)) = snap.slot.lock().unwrap().as_mut() {
            *at = Instant::now() - Duration::from_secs(180);
        }
        assert_eq!(
            snap.read_with_age(Some(tok(2)), true, || Ok::<_, ()>(4)),
            Ok(4)
        );
        assert_eq!(snap.read_with_age(None, false, || Ok::<_, ()>(5)), Ok(5));
    }

    #[test]
    fn failed_refresh_discards_snapshot_and_background_cannot_cross_graphs() {
        let snap = Snapshot::<u32>::new();
        assert_eq!(
            snap.read_with_age(Some(tok(1)), false, || Ok::<_, ()>(1)),
            Ok(1)
        );
        assert_eq!(
            snap.read_with_age(Some(tok(2)), false, || Err::<u32, _>(())),
            Err(())
        );
        assert_eq!(
            snap.read_with_age(Some(tok(1)), true, || Ok::<_, ()>(2)),
            Ok(2)
        );
        let mut other = tok(1);
        other.graph = PathBuf::from("another");
        assert_eq!(
            snap.read_with_age(Some(other), true, || Ok::<_, ()>(3)),
            Ok(3)
        );
    }

    #[test]
    fn background_misses_coalesce_while_exact_reads_bypass_loader() {
        use std::sync::mpsc;
        let snap = Snapshot::<u32>::new();
        let (entered, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        std::thread::scope(|scope| {
            let shared = &snap;
            let first = scope.spawn(move || {
                shared.read_with_age(Some(tok(1)), true, || {
                    entered.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok::<_, ()>(1)
                })
            });
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                snap.read_with_age(Some(tok(2)), false, || Ok::<_, ()>(2)),
                Ok(2)
            );
            let second = scope.spawn(|| {
                snap.read_with_age(Some(tok(1)), true, || -> Result<u32, ()> {
                    panic!("duplicate load")
                })
            });
            release.send(()).unwrap();
            assert_eq!(first.join().unwrap(), Ok(1));
            assert!(second.join().unwrap().is_ok());
        });
    }
}
