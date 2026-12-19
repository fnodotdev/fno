use super::*;

const RENDEZVOUS: &str = "events.jsonl.shell-writers.d";

fn token(dir: &Path, name: &str) -> PathBuf {
    let token = dir.join(name);
    std::fs::create_dir_all(&token).unwrap();
    std::fs::write(token.join("owner"), "ps output").unwrap();
    token
}

/// Rewrite an entry's mtime backwards, the same way session_report's
/// orphan fixtures age their files. Seconds, not days: the age floor is
/// exact, so the boundary test needs control below the day grain.
fn backdate(path: &Path, seconds_ago: u64) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as libc::time_t
        - seconds_ago as libc::time_t;
    let times = [
        libc::timespec {
            tv_sec: secs,
            tv_nsec: 0,
        },
        libc::timespec {
            tv_sec: secs,
            tv_nsec: 0,
        },
    ];
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: a valid C string from an owned path; the call only sets
    // times. NOFOLLOW, because the sweep judges the entry's own mtime:
    // a symlinked token is aged as the link, never its target.
    unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        );
    }
}

fn probe_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-shw{tag}{}_{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn swept_directory_stays_small() {
    // The contract the node asks for by name: residue accumulates only
    // within the last day, so after a pass the directory holds exactly
    // the entries a live writer could still own.
    let dir = probe_dir("small");
    let rendezvous = dir.join(RENDEZVOUS);
    for i in 0..50 {
        let stale = token(&rendezvous, &format!("4021.{i}"));
        backdate(&stale, 2 * 86_400);
    }
    for i in 0..3 {
        token(&rendezvous, &format!("9999.{i}"));
    }
    let report = shell_writers_sweep_in(&[dir.clone()]);
    assert_eq!(
        report,
        ShellWritersSweepReport {
            swept: 50,
            dirs_removed: 0,
        }
    );
    let remaining = std::fs::read_dir(&rendezvous).unwrap().count();
    assert_eq!(remaining, 3, "the directory must stay small after a pass");
}

#[test]
fn a_symlinked_entry_unlinks_as_a_link_and_its_target_survives() {
    let dir = probe_dir("link");
    let rendezvous = dir.join(RENDEZVOUS);
    let target_dir = dir.join("elsewhere");
    std::fs::create_dir_all(&target_dir).unwrap();
    let stale = token(&rendezvous, "4021.1");
    std::fs::remove_dir_all(&stale).unwrap();
    std::os::unix::fs::symlink(&target_dir, &stale).unwrap();
    backdate(&stale, 2 * 86_400);
    let report = shell_writers_sweep_in(&[dir.clone()]);
    assert_eq!(report.swept, 1);
    assert!(target_dir.is_dir(), "the symlink target must survive");
    assert!(!rendezvous.exists(), "the emptied rendezvous is dropped");
}
