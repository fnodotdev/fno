use super::*;
use std::os::unix::fs::PermissionsExt;

/// A claims dir whose state root (`graph.db` home) is private to the test.
fn scan_dir(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("kb-claims-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    root.join("claims")
}

#[test]
fn an_unreadable_dir_reads_unreadable_not_empty() {
    // the scan's old `read_dir` failure returned zero rows, and
    // zero rows means nobody holds anything. The read must say it failed.
    if unsafe { libc::geteuid() } == 0 {
        return; // root reads through mode 000; the assertion cannot fire
    }
    let dir = scan_dir("mode000");
    let root = dir.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let read = read_claims_in(&[dir.clone()]);
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).expect("chmod restore");
    assert!(!read.is_ok(), "mode-000 dir must not read ok: {read:?}");
    let error = read.error.expect("error names the fault");
    assert!(
        error.contains(&root.display().to_string()),
        "error names the unreadable state root: {error}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
