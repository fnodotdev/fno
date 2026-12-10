use super::*;
use crate::reclaim::tests::ENV_LOCK;

fn temp_spaces_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-stale-spaces-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The `space_slug` shape: every `/` becomes a `-`, so the leading slash
/// mints the leading dash. Built by split-and-join.
fn slug_of(path: &Path) -> String {
    path.to_string_lossy()
        .split('/')
        .collect::<Vec<&str>>()
        .join("-")
}

fn age(path: &Path, minutes: u64) {
    let old = SystemTime::now() - Duration::from_secs(minutes * 60);
    let file = std::fs::File::options().read(true).open(path).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(old))
        .unwrap();
}

struct SpacesPin(PathBuf, Option<std::ffi::OsString>);

impl SpacesPin {
    fn new(root: &Path) -> Self {
        let old = std::env::var_os("FNO_SPACES_DIR");
        std::env::set_var("FNO_SPACES_DIR", root);
        SpacesPin(root.to_path_buf(), old)
    }
}

impl Drop for SpacesPin {
    fn drop(&mut self) {
        match self.1.take() {
            Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
            None => std::env::remove_var("FNO_SPACES_DIR"),
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn dead_source_space_is_reaped_and_live_source_is_kept() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = temp_spaces_root("dead-live");
    let _pin = SpacesPin::new(&root);
    let now = SystemTime::now();

    let live_src = root.join("live-repo");
    std::fs::create_dir_all(&live_src).unwrap();
    let live_slug = slug_of(&live_src);
    let live_space = root.join(&live_slug);
    std::fs::create_dir_all(&live_space).unwrap();
    std::fs::write(live_space.join("events.db"), b"live").unwrap();

    let dead = root.join("-tmp-fno-stale-spaces-test-7q3z-dead");
    std::fs::create_dir_all(&dead).unwrap();
    std::fs::write(dead.join("events.db"), b"dead").unwrap();
    // Age the file first, then the dir: writing the file would refresh
    // the dir's mtime and the quiet window reads the newest entry.
    age(&dead.join("events.db"), 25 * 60);
    age(&dead, 25 * 60);

    let fresh = root.join("-tmp-fno-stale-spaces-test-7q3z-fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    age(&fresh, 5);

    let dry = sweep(false, now);
    assert!(dry.reaped.contains(&dead), "the dead space is listed");
    assert!(
        !dry.reaped.contains(&live_space),
        "the live space is never listed"
    );
    assert!(
        !dry.reaped.contains(&fresh),
        "a space inside the grace window is kept"
    );
    assert!(
        dead.exists() && live_space.exists() && fresh.exists(),
        "a dry run removes nothing"
    );

    let applied = sweep(true, now);
    assert!(applied.reaped.contains(&dead));
    assert!(!dead.exists(), "apply removes the dead space");
    assert!(live_space.exists(), "apply keeps the live space");
    assert!(
        fresh.exists(),
        "apply keeps a space inside the grace window"
    );
    assert!(
        applied.bytes > 0,
        "the receipt carries the dead space's bytes"
    );
}

#[test]
fn scratch_dirs_are_swept_after_the_grace_and_other_unminted_names_are_kept() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = temp_spaces_root("shape");
    let _pin = SpacesPin::new(&root);
    let now = SystemTime::now();

    let stale = root.join(".tmpXXXX-4cfa15a4");
    std::fs::create_dir_all(&stale).unwrap();
    age(&stale, 25 * 60);
    let fresh = root.join(".tmpYYYY-9d1e0b27");
    std::fs::create_dir_all(&fresh).unwrap();
    age(&fresh, 5);
    let project = root.join("project-b82ad7cd");
    std::fs::create_dir_all(&project).unwrap();
    age(&project, 25 * 60);

    let dry = sweep(false, now);
    assert!(dry.reaped.contains(&stale), "a quiet scratch dir is listed");
    assert!(!dry.reaped.contains(&fresh) && !dry.reaped.contains(&project));
    assert!(stale.exists(), "a dry run removes nothing");
    let applied = sweep(true, now);
    assert!(!stale.exists(), "apply removes the quiet scratch dir");
    assert!(
        fresh.exists() && project.exists(),
        "a scratch dir inside the grace and an unminted name are kept"
    );
    assert!(
        applied.note.contains("not slugs"),
        "the note names the kept shape count"
    );
}
