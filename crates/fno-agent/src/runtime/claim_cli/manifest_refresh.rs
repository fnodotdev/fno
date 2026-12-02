//! Heal the session manifest a claim handover was once refused under.
//!
//! `fno do target init` writes `target_claim_blocked_reason:
//! claim_held_by_other` (hooks/helpers/init-target-state.sh) when the worker's
//! acquire meets the spawn window claim and the handover adopt does not fire.
//! The window claim stays adoptable, and when the handover later completes the
//! stale line plus the init-authored `.target-cancelled` sentinel keep the
//! stop gate refusing every watching tag (the manifest carries no
//! `target_claim_key`/`target_claim_holder` pair to renew). This module is the
//! refresh at that completion point: called from the `--handover-from`
//! success arm beside `stamp_do_on_acquire`, it drops the blocked line,
//! appends the claim lines the gate scans, and consumes only the init-authored
//! sentinel - a user cancel is never touched.
//!
//! Best-effort end to end, exactly like the stamp: every failure is a named
//! stderr skip and never fails the acquire.

use std::io::Write as _;
use std::path::Path;

/// Read one `field: value` line from anywhere in the manifest, quotes
/// stripped. Mirrors the scan the stop gate runs (`loopcheck`'s
/// `scan_manifest_field`), so the refresh guards on exactly what a reader
/// would see.
fn scan_field(content: &str, field: &str) -> Option<String> {
    let prefix = format!("{field}:");
    content.lines().find_map(|line| {
        let line = line.trim();
        line.strip_prefix(&prefix)
            .map(|v| v.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
            .filter(|v| !v.is_empty())
    })
}

/// The flock handle for `<manifest>.lock`. Dropping it closes the file and
/// releases the lock.
pub(crate) struct ManifestLock {
    _file: std::fs::File,
}

/// Take the same `<manifest>.lock` flock `fno do state set` holds while it
/// rewrites the manifest (the Python `atomic_write` flocked this path with a
/// 10s filelock timeout; the native commands mirror the ~5s budget). Best-effort:
/// `None` after ~5s of contention means the caller skips rather than racing
/// the other writer. `pub(crate)`: the `state-cli` door shares the lock.
pub(crate) fn lock_manifest(manifest: &Path) -> Option<ManifestLock> {
    use std::os::fd::AsRawFd;
    let name = manifest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("target-state.md");
    let lock_path = manifest.with_file_name(format!("{name}.lock"));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .open(&lock_path)
        .ok()?;
    let fd = file.as_raw_fd();
    for try_index in 0..10 {
        let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Some(ManifestLock { _file: file });
        }
        if try_index + 1 < 10 {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    eprintln!(
        "claim handover: manifest refresh skipped: {} stayed locked",
        lock_path.display()
    );
    None
}

/// The entry point the acquire leaf calls: resolves the manifest for this
/// process's cwd.
pub(crate) fn refresh_manifest_on_handover(key: &str, new_holder: &str, ttl: Option<&str>) {
    let cwd = match std::env::current_dir() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("claim handover: manifest refresh skipped for {key}: no cwd ({e})");
            return;
        }
    };
    refresh_manifest_on_handover_at(&cwd, key, new_holder, ttl);
}

/// The testable core: heal the session manifest for `cwd`, if it names this
/// node and still carries the poison. `ttl` rides through as the raw `--ttl`
/// string the acquire was given; when absent no ttl line is written and the
/// stop gate's 2h default applies.
pub(crate) fn refresh_manifest_on_handover_at(
    cwd: &Path,
    key: &str,
    new_holder: &str,
    ttl: Option<&str>,
) {
    let Some(node_id) = key.strip_prefix("node:").filter(|id| !id.is_empty()) else {
        return;
    };
    let Some(manifest_path) = crate::state_path::resolve("target-state", cwd) else {
        return;
    };
    if !manifest_path.exists() {
        // No session manifest here: a handover can complete outside any
        // target session, and an absent manifest is a nothing, not a skip
        // worth a line. A poisoned manifest is the only thing this module
        // exists to heal.
        return;
    }
    // Serialize with `fno do state set`, which rewrites the manifest under
    // the same `<path>.lock` flock. A lost update in either direction would
    // either erase a legal plan_path first-fill or resurrect the blocked
    // line.
    let Some(_lock) = lock_manifest(&manifest_path) else {
        return;
    };
    let Ok(content) = std::fs::read_to_string(&manifest_path) else {
        eprintln!(
            "claim handover: manifest refresh skipped for {key}: unreadable {}",
            manifest_path.display()
        );
        return;
    };
    // Identity guard: only the manifest of THIS node's own session heals. A
    // bystander's manifest naming another node is never touched, whatever its
    // state.
    match scan_field(&content, "graph_node_id") {
        Some(id) if id == node_id => {}
        Some(other) => {
            eprintln!(
                "claim handover: manifest refresh skipped for {key}: manifest names node {other}"
            );
            return;
        }
        None => {
            eprintln!("claim handover: manifest refresh skipped for {key}: manifest names no node");
            return;
        }
    }
    // Only the manifest's own session takes over its claim identity. A manual
    // or programmatic acquire under any other holder must not rewrite this
    // manifest's claim lines or consume its init sentinel.
    let own_session = new_holder
        .strip_prefix("target-session:")
        .is_some_and(|holder_session| {
            [
                scan_field(&content, "session_id"),
                scan_field(&content, "harness_session_id"),
            ]
            .iter()
            .flatten()
            .any(|sid| sid == holder_session)
        });
    if !own_session {
        eprintln!(
            "claim handover: manifest refresh skipped for {key}: holder {new_holder} is not this manifest's session"
        );
        return;
    }
    let blocked_marker = "target_claim_blocked_reason:";
    let had_blocked = content
        .lines()
        .any(|l| l.trim().starts_with(blocked_marker));
    if !had_blocked {
        // Nothing this module owns is wrong with the manifest; the healthy
        // claim lines (if any) are already the reader's truth.
        return;
    }
    let kept: Vec<&str> = content
        .lines()
        .filter(|l| !l.trim().starts_with(blocked_marker))
        .collect();
    let mut out = kept.join("\n");
    if content.ends_with('\n') && !out.ends_with('\n') && !out.is_empty() {
        // lines() drops the trailing newline; the rewritten manifest keeps
        // whatever the original ended with.
        out.push('\n');
    }
    if scan_field(&content, "target_claim_key").is_none() {
        if !out.ends_with('\n') && !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("target_claim_key: \"{key}\"\n"));
        out.push_str(&format!("target_claim_holder: \"{new_holder}\"\n"));
        if let Some(t) = ttl.map(str::trim).filter(|t| !t.is_empty()) {
            out.push_str(&format!("target_claim_ttl: \"{t}\"\n"));
        }
    }
    if let Err(e) = atomic_write(&manifest_path, &out) {
        eprintln!(
            "claim handover: manifest refresh failed for {key}: could not write {} ({e})",
            manifest_path.display()
        );
        return;
    }
    eprintln!(
        "claim handover: manifest refreshed for {key} (blocked line dropped, claim lines {})",
        if scan_field(&content, "target_claim_key").is_none() {
            "appended"
        } else {
            "kept"
        }
    );
    consume_init_sentinel(&manifest_path.with_file_name(".target-cancelled"));
    consume_init_sentinel(&cwd.join(".fno").join(".target-cancelled"));
}

/// Consume `.target-cancelled` only when init authored it for this exact
/// refusal (`author: init` + `reason: claim_held_by_other`). Any other author,
/// reason, or a `via: user` cancel stays.
fn consume_init_sentinel(path: &Path) {
    let claim_path = path.with_file_name(format!(
        ".{}.consumed-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("target-cancelled"),
        std::process::id()
    ));
    // Rename first, judge second: the file leaves the sentinel path
    // atomically, so an operator cancel written between the read and the
    // remove can never be consumed - the worst case renames the operator's
    // fresh sentinel aside and best-effort renames it back.
    if std::fs::rename(path, &claim_path).is_err() {
        return;
    }
    let Ok(content) = std::fs::read_to_string(&claim_path) else {
        // The renamed claim vanished; nothing left to restore or judge.
        return;
    };
    let (author, reason, _via) = crate::cancel_sentinel::parse_cancel_payload(&content);
    if author.as_deref() != Some("init") || reason.as_deref() != Some("claim_held_by_other") {
        // Not ours to consume: put it back, best-effort.
        let _ = std::fs::rename(&claim_path, path);
        return;
    }
    if let Err(e) = std::fs::remove_file(&claim_path) {
        eprintln!(
            "claim handover: could not remove the consumed init sentinel copy at {} ({e})",
            claim_path.display()
        );
    }
}

/// Write via a sibling tempfile and rename, so a reader never sees a half
/// manifest.
pub(crate) fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = dir.join(format!(
        ".{}.refresh-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("target-state.md"),
        std::process::id()
    ));
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    };
    match write() {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

#[cfg(test)]
#[path = "manifest_refresh_tests.rs"]
mod tests;
