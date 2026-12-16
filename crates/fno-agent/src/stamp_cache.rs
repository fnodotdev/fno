//! Read-once caches keyed on a path's length and mtime. A config file is
//! parsed again only when it changed, and a dir is listed again only when an
//! entry was created, removed or renamed in it (each moves the dir's mtime).
//! The daemon and the PR doors re-read the same config files and dirs
//! hundreds of times per call; these hold the answer between changes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

/// A path changed this recently is read again: a write landing in the same
/// mtime tick as the cached read would otherwise stay unseen.
const SETTLE: Duration = Duration::from_secs(2);
/// Past this many paths the map empties and refills, a bound not an LRU.
const CAP: usize = 50_000;

type Stamp = (u64, SystemTime);

pub(crate) struct StampCache<T>(OnceLock<Mutex<HashMap<PathBuf, (Stamp, T)>>>);

impl<T: Clone> StampCache<T> {
    pub(crate) const fn new() -> Self {
        StampCache(OnceLock::new())
    }

    /// `read(path)`, or the answer cached for the path's current stamp.
    /// `None` (an unreadable path) is never cached.
    pub(crate) fn get_or_read(
        &self,
        path: &Path,
        read: impl FnOnce(&Path) -> Option<T>,
    ) -> Option<T> {
        let Some(stamp) = settled_stamp(path) else {
            return read(path);
        };
        let cache = self.0.get_or_init(Default::default);
        if let Ok(map) = cache.lock() {
            if let Some((at, value)) = map.get(path) {
                if *at == stamp {
                    return Some(value.clone());
                }
            }
        }
        let value = read(path)?;
        if let Ok(mut map) = cache.lock() {
            if map.len() >= CAP {
                map.clear();
            }
            map.insert(path.to_path_buf(), (stamp, value.clone()));
        }
        Some(value)
    }
}

/// The path's stamp, or `None` when it cannot be read or changed within
/// [`SETTLE`]: either way the caller reads it fresh.
fn settled_stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let age = SystemTime::now().duration_since(mtime).ok()?;
    (age >= SETTLE).then_some((meta.len(), mtime))
}

#[cfg(test)]
mod tests {
    use super::StampCache;
    use std::cell::Cell;
    use std::time::{Duration, SystemTime};

    fn write_aged(path: &std::path::Path, text: &str, age_s: u64) {
        std::fs::write(path, text).unwrap();
        let at = SystemTime::now() - Duration::from_secs(age_s);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    #[test]
    fn an_unchanged_path_is_read_once_and_a_changed_or_fresh_one_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cache: StampCache<String> = StampCache::new();
        let reads = Cell::new(0);
        let read = |p: &std::path::Path| {
            reads.set(reads.get() + 1);
            std::fs::read_to_string(p).ok()
        };

        write_aged(&path, "a", 60);
        assert_eq!(cache.get_or_read(&path, read).as_deref(), Some("a"));
        assert_eq!(cache.get_or_read(&path, read).as_deref(), Some("a"));
        assert_eq!(
            reads.get(),
            1,
            "an unchanged settled file is served from the cache"
        );

        write_aged(&path, "bb", 30);
        assert_eq!(cache.get_or_read(&path, read).as_deref(), Some("bb"));
        assert_eq!(reads.get(), 2, "a changed stamp reads again");

        std::fs::write(&path, "cc").unwrap();
        assert_eq!(cache.get_or_read(&path, read).as_deref(), Some("cc"));
        assert_eq!(cache.get_or_read(&path, read).as_deref(), Some("cc"));
        assert_eq!(
            reads.get(),
            4,
            "a file written inside the settle window is never cached"
        );

        let missing = dir.path().join("missing.toml");
        assert_eq!(cache.get_or_read(&missing, read), None);
        assert_eq!(cache.get_or_read(&missing, read), None);
        assert_eq!(reads.get(), 6, "an unreadable path is never cached");
    }
}
