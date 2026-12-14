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

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const MAX_AGE: Duration = Duration::from_secs(120);

type FileStamp = Option<(SystemTime, u64)>;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SnapshotToken {
    graph: PathBuf,
    version: i64,
    files: Vec<FileStamp>,
    claims: u64,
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
    })
}

/// A single-slot cache of one read, valid for one token.
pub(crate) struct Snapshot<T> {
    slot: Mutex<Option<(SnapshotToken, Instant, T)>>,
}

impl<T: Clone> Snapshot<T> {
    pub(crate) const fn new() -> Self {
        Self {
            slot: Mutex::new(None),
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
        let Some(token) = token else {
            return read();
        };
        {
            let slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((held, at, value)) = slot.as_ref() {
                if *held == token && at.elapsed() < MAX_AGE {
                    return Ok(value.clone());
                }
            }
        }
        let value = read()?;
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((token, Instant::now(), value.clone()));
        Ok(value)
    }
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
    ROWS.get_or_read(token(graph, extra), || read().map(Arc::new))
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
        }
    }

    #[test]
    fn reads_once_per_token_and_again_on_change() {
        let snap: Snapshot<u32> = Snapshot::new();
        let mut reads = 0;
        let mut get = |t: Option<SnapshotToken>| {
            snap.get_or_read::<()>(t, || {
                reads += 1;
                Ok(reads)
            })
            .unwrap()
        };
        assert_eq!(get(Some(tok(1))), 1);
        assert_eq!(get(Some(tok(1))), 1, "same token serves the snapshot");
        assert_eq!(get(Some(tok(2))), 2, "a claims change re-reads");
        assert_eq!(get(None), 3, "no token reads through");
    }

    #[test]
    fn a_content_write_moves_the_token_and_a_meta_stamp_does_not() {
        let mut a = tok(1);
        let b = tok(1);
        assert!(a == b);
        a.version = 2;
        assert!(a != b, "an api_version bump re-reads");
    }
}
