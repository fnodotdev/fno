use super::*;
use std::fs;
use std::io::Write;

fn tmp_path(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("fno_drift_{}_{}_{tag}", std::process::id(), {
        use std::sync::atomic::{AtomicU32, Ordering};
        static C: AtomicU32 = AtomicU32::new(0);
        C.fetch_add(1, Ordering::Relaxed)
    }));
    p
}

fn write_file(path: &Path, bytes: &[u8]) {
    let mut f = fs::File::create(path).unwrap();
    f.write_all(bytes).unwrap();
    f.flush().unwrap();
}

#[test]
fn of_roundtrips_and_tracks_size_change() {
    let p = tmp_path("rt");
    write_file(&p, b"hello");
    let a = ExeFingerprint::of(&p).expect("fingerprint");
    let b = ExeFingerprint::of(&p).expect("fingerprint again");
    assert_eq!(a, b, "same file fingerprints equal");
    assert_eq!(a.size, 5);

    // A larger rewrite changes the size -> a distinct fingerprint, even if
    // the coarse mtime did not advance.
    write_file(&p, b"hello world!!");
    let c = ExeFingerprint::of(&p).expect("fingerprint after grow");
    assert_ne!(a, c, "size change yields a different fingerprint");
    assert_eq!(c.size, 13);
    fs::remove_file(&p).ok();
}

#[test]
fn classify_content_drift_when_size_differs() {
    // AC1-HP (classification half): same path, different content -> Drifted.
    let p = tmp_path("content");
    write_file(&p, b"old");
    let running = ExeFingerprint::of(&p).unwrap();
    let on_disk = ExeFingerprint {
        size: running.size + 7,
        ..running.clone()
    };
    match classify(Some(&running), Some(&on_disk)) {
        DriftState::Drifted { .. } => {}
        other => panic!("expected Drifted, got {other:?}"),
    }
    fs::remove_file(&p).ok();
}

#[test]
fn self_drift_reads_fresh_then_drifted_after_a_rewrite() {
    let p = tmp_path("self");
    write_file(&p, b"bin");
    let fp = ExeFingerprint::of(&p).unwrap();
    assert_eq!(drift_label(&self_drift(&fp)), "fresh");
    write_file(&p, b"bin by a newer build");
    assert_eq!(drift_label(&self_drift(&fp)), "drifted");
    fs::remove_file(&p).ok();
}

#[test]
fn the_vendored_fno_copy_matches_by_contract() {
    // The parity guard for crates/fno/src/install/build_drift.rs (vendored for
    // the mux server's quiet retirement): both copies must return the
    // same verdict for the same inputs, so the daemon and the mux server
    // can never disagree about whether the same installed build is
    // stale. The types are distinct across the two crates, so the guard
    // compares the one-word labels for identical field values. Dev-only
    // link (see Cargo.toml); when the publish gate allows the real
    // dependency, delete the vendored copy and read the signal from fno
    // directly.
    let cases = [
        ("/opt/a/fno", 1u64, "/opt/a/fno", 1u64),
        ("/opt/a/fno", 1, "/opt/a/fno", 2),
        ("/opt/a/fno", 1, "/opt/b/fno", 1),
    ];
    for (rpath, rsize, dpath, dsize) in cases {
        let running = ExeFingerprint {
            path: PathBuf::from(rpath),
            mtime_nanos: 1,
            size: rsize,
        };
        let on_disk = ExeFingerprint {
            path: PathBuf::from(dpath),
            mtime_nanos: 1,
            size: dsize,
        };
        let theirs_running = fno::build_drift::ExeFingerprint {
            path: PathBuf::from(rpath),
            mtime_nanos: 1,
            size: rsize,
        };
        let theirs_disk = fno::build_drift::ExeFingerprint {
            path: PathBuf::from(dpath),
            mtime_nanos: 1,
            size: dsize,
        };
        assert_eq!(
            drift_label(&classify(Some(&running), Some(&on_disk))),
            fno::build_drift::drift_label(&fno::build_drift::classify(
                Some(&theirs_running),
                Some(&theirs_disk)
            )),
            "verdict disagrees at {rpath}/{rsize} vs {dpath}/{dsize}"
        );
    }
    // Unknown parity: no basis to prove drift on either side.
    assert_eq!(
        drift_label(&classify(None, None)),
        fno::build_drift::drift_label(&fno::build_drift::classify(None, None)),
    );
}

#[test]
fn drift_warning_names_restart_command() {
    // AC1-HP (message half): a Drifted state warns, names the restart command,
    // and weaves in the pid when present.
    let msg = drift_warning(&drift_state(), Some(91627)).expect("warns on drift");
    assert!(
        msg.contains("fno agent restart"),
        "names the remedy command"
    );
    assert!(msg.contains("build"), "describes a build mismatch");
    assert!(msg.contains("91627"), "names the pid when known");
    assert!(
        !msg.contains("operator"),
        "the restart is not operator-only"
    );
    assert!(!msg.contains("--mux"), "the restart has no mux leg");
    assert!(!msg.contains('\n'), "stays on one line");
}

fn drift_state() -> DriftState {
    let fp = ExeFingerprint {
        path: PathBuf::from("/x"),
        mtime_nanos: 1,
        size: 1,
    };
    DriftState::Drifted {
        running: fp.clone(),
        on_disk: fp,
    }
}

#[test]
fn keeper_note_names_the_path_and_marks_a_worktree_build() {
    // AC13: the note is a positive marker - it names the path the keeper
    // runs from, and marks what it is, by its own string.
    let commands = vec![
            "Google Chrome Helper (Renderer)".to_string(),
            "/Users/dev/.fno/worktrees/footnote/x-aaaa/target/debug/fno-agent --store-keeper --sock /tmp/x".to_string(),
        ];
    let note = keeper_path_note(&commands, None).expect("note");
    assert!(
        note.contains("/Users/dev/.fno/worktrees/footnote"),
        "{note}"
    );
    assert!(note.contains("not the installed release path"), "{note}");
}

#[test]
fn keeper_note_says_when_the_keeper_is_the_installed_release() {
    // The keeper detector matches argv0's basename, so the staged file
    // must be named like the real binary.
    let dir = std::env::temp_dir().join(format!(
        "fno_drift_keeper_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("fno-agent");
    write_file(&p, b"bin");
    let commands = vec![format!("{} --store-keeper --sock /tmp/x", p.display())];
    let note = keeper_path_note(&commands, Some(&p)).expect("note");
    assert!(note.contains("the installed release path"), "{note}");
    fs::remove_file(&p).ok();
    fs::remove_dir(&dir).ok();
}

#[test]
fn keeper_note_is_none_without_a_keeper_row() {
    let commands = vec![
        "/usr/bin/rustc --edition=2021".to_string(),
        "claude bg-spare --bg-spare /tmp/spare".to_string(),
    ];
    assert_eq!(keeper_path_note(&commands, None), None);
}
