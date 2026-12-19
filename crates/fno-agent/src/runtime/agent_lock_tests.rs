use super::*;
use std::fs;

/// A Python waiter that times out reads this file to name the holder. When
/// acquire leaves an earlier holder's JSON in place, it reports a dead pid
/// as the live owner, which is the lie the stamp exists to remove.
#[test]
fn acquire_replaces_any_earlier_holder_stamp() {
    let dir = std::env::temp_dir().join(format!("fno-lock-stamp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("locks")).unwrap();
    let lock_path = dir.join("locks").join("red.lock");
    fs::write(
        &lock_path,
        "{\"pid\": 999999, \"name\": \"red\", \"acquired_at\": \"1999-01-01T00:00:00Z\"}\n",
    )
    .unwrap();

    let home = AgentsHome::at(&dir);
    {
        let _lock = AgentLock::acquire(&home, "red", Duration::from_secs(2)).unwrap();
        let raw = fs::read_to_string(&lock_path).unwrap();
        assert_eq!(raw.lines().count(), 1, "stamp must stay one line: {raw}");
        let parsed: serde_json::Value = serde_json::from_str(raw.trim()).unwrap();
        assert_eq!(
            parsed["pid"].as_u64().unwrap(),
            u64::from(std::process::id())
        );
        assert_eq!(parsed["name"].as_str().unwrap(), "red");
        assert_ne!(
            parsed["acquired_at"].as_str().unwrap(),
            "1999-01-01T00:00:00Z"
        );
        // Same rendering as Python's `datetime.isoformat()`, so one holder
        // line does not read two ways depending on who took the lock.
        let at = parsed["acquired_at"].as_str().unwrap();
        assert!(at.ends_with("+00:00"), "offset, not a bare Z: {at}");
        assert_eq!(at.len(), 32, "microsecond precision, like Python: {at}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn agent_lock_revalidates_inode_after_path_replacement() {
    use std::os::unix::fs::MetadataExt;

    let dir = std::env::temp_dir().join(format!("fno-lock-inode-race-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("locks")).unwrap();
    let path = dir.join("locks/race.lock");
    fs::write(&path, b"").unwrap();
    let home = AgentsHome::at(&dir);

    let lock = AgentLock::acquire_with_after_open(&home, "race", Duration::from_secs(1), || {
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"").unwrap();
    })
    .unwrap();

    let fd_meta = lock._file.metadata().unwrap();
    let path_meta = fs::metadata(&path).unwrap();
    assert_eq!(
        (fd_meta.dev(), fd_meta.ino()),
        (path_meta.dev(), path_meta.ino())
    );
    drop(lock);
    let _ = fs::remove_dir_all(&dir);
}
