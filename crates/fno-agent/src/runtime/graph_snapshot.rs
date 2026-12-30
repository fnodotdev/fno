//! One bounded-age graph source serves daemon advisory reads. Content and
//! claim writes do not invalidate that source inside its freshness window.
//! Exact source reads reuse only a full-token match and publish refreshes
//! back into the same slot for the advisory readers.
//! Derived projections retain weak source identity, so they cannot restart
//! the source's age. The shared rows slot is the one exception to holding no
//! source: with no archive rows it holds the source Arc itself, so an
//! obsolete graph lives until that slot's next read replaces it.

use std::cell::Cell;
use std::collections::{hash_map::DefaultHasher, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

const MAX_AGE: Duration = Duration::from_secs(120);
/// How old a background read of the shared rows can be. A reader that acts
/// on what it finds reads its rows again from the store first.
pub(crate) const BACKGROUND_MAX_AGE: Duration = Duration::from_secs(180);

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
                    held.graph == token.graph && at.elapsed() < BACKGROUND_MAX_AGE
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

thread_local! {
    static ADVISORY: Cell<Option<bool>> = const { Cell::new(None) };
}

pub(crate) struct ReadScope {
    previous: Option<bool>,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Drop for ReadScope {
    fn drop(&mut self) {
        ADVISORY.with(|mode| mode.set(self.previous));
    }
}

pub(crate) fn advisory<T>(read: impl FnOnce() -> T) -> T {
    let _scope = ReadScope {
        previous: ADVISORY.with(|mode| mode.replace(Some(true))),
        _thread: std::marker::PhantomData,
    };
    read()
}

pub(crate) fn exact() -> ReadScope {
    ReadScope {
        previous: ADVISORY.with(|mode| mode.replace(Some(false))),
        _thread: std::marker::PhantomData,
    }
}

pub(crate) fn background() -> bool {
    ADVISORY.with(|mode| {
        mode.get().unwrap_or_else(|| {
            crate::runtime::arm_pass::current_lane()
                == Some(crate::runtime::arm_pass::Lane::Background)
        })
    })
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
    snapshot.read_with_age(token(graph, &[]), background(), || read_working_rows(graph))
}

/// The fields a PR's node binding reads off every node, from their own light
/// read: a one-shot command has no shared rows to borrow, and a whole-graph
/// load costs it seconds. The rows carry no claim, so the token carries none.
pub(crate) fn binding_rows(
    graph: &Path,
) -> Result<Arc<Vec<serde_json::Value>>, crate::backlog::StoreDbError> {
    static ROWS: Snapshot<Arc<Vec<serde_json::Value>>> = Snapshot::new();
    let token = crate::backlog::api_version(graph)
        .ok()
        .map(|version| SnapshotToken {
            graph: graph.to_path_buf(),
            version,
            files: Vec::new(),
            claims: 0,
            source: None,
        });
    ROWS.read_with_age(token, background(), || {
        crate::backlog::read_binding_rows(graph).map(Arc::new)
    })
}

#[cfg(test)]
thread_local! {
    static WHOLE_READS: Cell<usize> = const { Cell::new(0) };
}

/// Whole-graph loads this test thread paid for.
#[cfg(test)]
pub(crate) fn whole_reads() -> usize {
    WHOLE_READS.with(Cell::get)
}

fn read_working_rows(
    graph: &Path,
) -> Result<Arc<Vec<serde_json::Value>>, crate::backlog::api::ApiError> {
    #[cfg(test)]
    WHOLE_READS.with(|reads| reads.set(reads.get() + 1));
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
}

/// The one daemon-wide slot of the whole graph rows. Every arm that reads
/// the working graph plus archive shares it, so a hit is a refcount bump and
/// one miss serves them all.
pub(crate) fn shared_rows(
    graph: &Path,
    extra: &[PathBuf],
    read: impl FnOnce() -> Result<Arc<Vec<serde_json::Value>>, ()>,
) -> Option<Arc<Vec<serde_json::Value>>> {
    static ROWS: Snapshot<Arc<Vec<serde_json::Value>>> = Snapshot::new();
    // Weak identity invalidates this slot on source refresh without
    // extending the source's freshness window. With no archive rows the slot
    // holds the source Arc itself, until the next read replaces it.
    let source = working_rows(graph).ok()?;
    ROWS.read_with_age(
        token(graph, extra).map(|t| t.with_source(source)),
        false,
        read,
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
        let _lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let claims = dir.path().join("claims");
        let _claims = crate::claims::EnvVarGuard::set("FNO_CLAIMS_ROOT", claims.to_str().unwrap());
        let graph = dir.path().join("graph.db");
        crate::graph_store::seed_rows(&graph, &[]).unwrap();
        assert_eq!(last_read_cpu_ns(&graph), None);
        let first = working_rows(&graph).unwrap();
        assert!(first.is_empty());
        assert!(Arc::ptr_eq(&first, &working_rows(&graph).unwrap()));
        let held = advisory(|| working_rows(&graph)).unwrap();
        assert!(Arc::ptr_eq(&first, &held));
        crate::graph_store::seed_rows(
            &graph,
            &[serde_json::json!({"id": "x-aaaa", "status": "ready"})],
        )
        .unwrap();
        let reused = advisory(|| working_rows(&graph)).unwrap();
        assert!(Arc::ptr_eq(&held, &reused));
        let fresh = advisory(|| {
            let _exact = exact();
            working_rows(&graph)
        })
        .unwrap();
        assert_eq!(fresh.len(), 1);
        assert!(held.is_empty());
        assert!(Arc::ptr_eq(
            &fresh,
            &advisory(|| working_rows(&graph)).unwrap()
        ));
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
            Ok(3)
        );
        if let Some((_, at, _)) = snap.slot.lock().unwrap().as_mut() {
            *at = Instant::now() - BACKGROUND_MAX_AGE;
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
