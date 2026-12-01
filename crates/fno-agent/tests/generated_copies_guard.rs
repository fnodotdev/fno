//! The tracked-generated-copy guard: a drifted committed copy fails the
//! build naming the regen escape, a fresh copy is left alone, and the escape
//! regenerates. The module under test is the exact file `build.rs`
//! `#[path]`-includes, so the test pins the bytes the build runs.

#[path = "../codegen/generated_copies.rs"]
mod generated_copies;

use generated_copies::check_generated_copy;
use std::path::{Path, PathBuf};

fn workdir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-gc-guard{}_{}", std::process::id(), label));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn copy_path(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, "committed bytes\n").unwrap();
    path
}

#[test]
fn a_fresh_copy_passes_without_a_write() {
    let dir = workdir("fresh");
    let path = copy_path(&dir, "rules.rs");
    check_generated_copy(&path, b"committed bytes\n", false);
    assert_eq!(std::fs::read(&path).unwrap(), b"committed bytes\n");
}

#[test]
fn a_drifted_copy_fails_naming_the_path_and_the_escape() {
    let dir = workdir("drift");
    let path = copy_path(&dir, "rules.rs");
    let display = path.display().to_string();
    std::panic::set_hook(Box::new(|_| {}));
    let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check_generated_copy(&path, b"edited bytes\n", false);
    }));
    let _ = std::panic::take_hook();
    let message = payload
        .err()
        .and_then(|p| p.downcast_ref::<String>().cloned())
        .expect("a drifted copy with produce off must panic");
    assert!(
        message.contains(&display),
        "names the drifted copy: {message}"
    );
    assert!(
        message.contains("FNO_REGEN_GENERATED_COPIES=1"),
        "names the regen escape: {message}"
    );
    assert!(
        message.contains("scripts/regen-generated-copies.py"),
        "names the no-build regen path: {message}"
    );
    // The failed check wrote nothing: the committed bytes still read.
    assert_eq!(std::fs::read(&path).unwrap(), b"committed bytes\n");
}

#[test]
fn the_escape_regenerates_a_drifted_copy() {
    let dir = workdir("produce");
    let path = copy_path(&dir, "rules.rs");
    check_generated_copy(&path, b"edited bytes\n", true);
    assert_eq!(std::fs::read(&path).unwrap(), b"edited bytes\n");
}
