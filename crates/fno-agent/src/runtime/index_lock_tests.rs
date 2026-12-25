use super::*;
use std::fs;
use std::time::SystemTime;

#[test]
fn cleanup_preserves_uncertain_or_changed_locks() {
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("index.lock");
    let old = SystemTime::now() - MIN_AGE - Duration::from_secs(1);
    for case in [
        "free",
        "young",
        "nonempty",
        "held",
        "unknown",
        "changed",
        "new_holder",
        "replaced",
    ] {
        fs::write(
            &lock,
            if case == "nonempty" {
                &b"data"[..]
            } else {
                &b""[..]
            },
        )
        .unwrap();
        let file = fs::OpenOptions::new().write(true).open(&lock).unwrap();
        file.set_modified(if case == "young" {
            SystemTime::now()
        } else {
            old
        })
        .unwrap();
        let calls = std::cell::Cell::new(0);
        let result = cleanup(&lock, &|| {
            let n = calls.get();
            calls.set(n + 1);
            if case == "replaced" && n == 1 {
                fs::rename(&lock, dir.path().join("previous.lock")).unwrap();
                fs::write(&lock, b"").unwrap();
                fs::File::options()
                    .write(true)
                    .open(&lock)
                    .unwrap()
                    .set_modified(old)
                    .unwrap();
            }
            if case == "changed" {
                fs::write(&lock, b"new").unwrap();
            }
            match case {
                "held" => Holders::Held,
                "unknown" => Holders::Unknown,
                "new_holder" if n > 0 => Holders::Held,
                _ => Holders::Free,
            }
        });
        assert_eq!(matches!(result, Outcome::Removed), case == "free", "{case}");
        assert_eq!(lock.exists(), case != "free", "{case}");
    }
}

#[test]
fn git_resolves_a_separate_directory_and_lsof_keeps_an_open_lock() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let gitdir = dir.path().join("git-data");
    let result = crate::loopcheck::bounded_read_unadmitted(
        "git".as_ref(),
        &[
            "init",
            "-q",
            "--separate-git-dir",
            gitdir.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
        dir.path(),
        "index-lock-test",
        Duration::from_secs(10),
    )
    .unwrap_or_else(|_| panic!("git init probe did not complete"));
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr_tail)
    );
    assert_eq!(canonical_root(&repo), Some(repo.canonicalize().unwrap()));
    let lock = lock_path(&repo).unwrap();
    assert_eq!(lock, gitdir.canonicalize().unwrap().join("index.lock"));
    let file = fs::File::create(&lock).unwrap();
    file.set_modified(SystemTime::now() - MIN_AGE - Duration::from_secs(1))
        .unwrap();
    assert_ne!(
        holders(&lock),
        Holders::Free,
        "held or unreadable must preserve the lock"
    );
    assert!(matches!(
        cleanup(&lock, &|| holders(&lock)),
        Outcome::Kept(_)
    ));
    assert!(lock.exists());
}
