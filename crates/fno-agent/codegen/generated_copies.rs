//! The tracked-generated-copy guard, shared by `build.rs` and the guard
//! test.
//!
//! `build.rs` `#[path]`-includes this module (build scripts cannot depend on
//! their own crate), and `crates/fno-agent/tests/generated_copies_guard.rs`
//! includes the same file so the drift contract is pinned by a test instead
//! of only by a build that happens to fail. Std-only on purpose: the build
//! script links no crate code, and the test must compile the exact bytes the
//! build runs.

use std::path::Path;

/// Write `bytes` to `path` only when they differ from what is already there.
///
/// An unconditional write restamps the mtime on every build, which makes cargo
/// re-run downstream work forever. Write-on-difference converges. The write
/// lands in a sibling temp file and renames, so a concurrent reader (a
/// parallel `cargo build --workspace` compiling the copy) never sees a torn
/// file.
pub fn write_if_different(path: &Path, bytes: &[u8]) {
    if let Ok(existing) = std::fs::read(path) {
        if existing == bytes {
            return;
        }
    }
    let temp = path.with_extension(format!(
        "{}.tmp{}",
        path.extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default(),
        std::process::id()
    ));
    let written = std::fs::write(&temp, bytes).and_then(|()| std::fs::rename(&temp, path));
    if let Err(err) = written {
        // Best effort only: the rename already decided the outcome, and a
        // leftover temp file is the next build's noise, not this one's error.
        let _cleanup = std::fs::remove_file(&temp);
        println!(
            "cargo:warning=fno-agent build: could not write {}: {err}",
            path.display()
        );
    }
}

/// CHECK a tracked generated copy instead of writing it.
///
/// These copies ship in the crates.io packages (the generators' inputs cannot:
/// package include paths cannot leave the crate dir), so a build that rewrote
/// them dirtied the tree at any head whose committed copy lagged its source and
/// blocked the next git pull. A drift fails the build; the regen escape
/// (`FNO_REGEN_GENERATED_COPIES=1`; `FNO_SYNC_EVENTS_SCHEMA=1` still works)
/// restores produce behavior for the regen-and-commit flow.
pub fn check_generated_copy(path: &Path, bytes: &[u8], produce: bool) {
    if std::fs::read(path).is_ok_and(|existing| existing == bytes) {
        return;
    }
    if !produce {
        panic!(
            "tracked copy drifted from its source: {}. Rebuild once with \
             FNO_REGEN_GENERATED_COPIES=1 to regenerate it, then commit. \
             Without a build: python3 scripts/regen-generated-copies.py \
             (all plain twins and byte copies; events_limits.toml and the \
             two build-only copies need the build).",
            path.display()
        );
    }
    write_if_different(path, bytes);
}
