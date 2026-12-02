//! The merged both-roots claim scan (claims.cli._merge_claims_across_roots).
use super::SourceRead;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Claims: the merged both-roots scan (claims.cli._merge_claims_across_roots)
// ---------------------------------------------------------------------------

/// One root's live + dead claim rows (core._list_claims_impl with
/// include_stale=true): every `.lock` file, classified, dead states kept.
///
/// A role-prefixed row (a launch window, a requeue reservation) STAYS in the
/// scan: it is workflow state, but the board's probe layer is what decides
/// whether a worker stands behind it, and a lease must never answer that
/// question itself (the ruling: a lease must never suppress the row -
/// held a fresh lease while deadlocked, and the dispatch that
/// commissioned this fix minted its own handover claim on the very node being
/// fixed). A role row whose window lapsed with no worker taking over is the
/// stale row `stale_claim` exists to name.
///
/// An unreadable directory is an ERR, never an empty row list: empty means
/// "nobody holds anything", and a failed read must not say that.
pub(crate) fn read_claims_in(dirs: &[PathBuf]) -> SourceRead {
    let records = match crate::claims::list_in(dirs, Some("node:"), true) {
        Ok(records) => records,
        Err(e) => return SourceRead::err(format!("claims unreadable: {e}")),
    };
    SourceRead::ok(Value::Array(
        records
            .iter()
            .map(|rec| {
                json!({
                    "key": rec.key,
                    "state": crate::claims::classify(rec, None).as_str(),
                    "holder": rec.holder,
                    "host": rec.host,
                    "pid": rec.pid,
                    "session_id": rec.session_id,
                    // Epoch MILLISECONDS; the distress staleness compare
                    // divides by 1000 before reading it against a row ts.
                    "acquired_at": rec.acquired_at,
                })
            })
            .collect(),
    ))
}

/// Both roots (the global claims root, then the canonical checkout's own),
/// deduped by canonicalized path, read through [`read_claims_in`].
pub(crate) fn read_claims(cwd: &Path) -> SourceRead {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let push = |dir: Option<PathBuf>,
                seen: &mut std::collections::HashSet<PathBuf>,
                dirs: &mut Vec<PathBuf>| {
        if let Some(d) = dir {
            let resolved = d.canonicalize().unwrap_or_else(|_| d.clone());
            if seen.insert(resolved) {
                dirs.push(d);
            }
        }
    };
    // The global root (claims_root_for("node:") = FNO_CLAIMS_ROOT or $HOME),
    // then the canonical checkout's own root; dedup when they are the same.
    push(crate::claims::claims_dir_for(None), &mut seen, &mut dirs);
    let canonical = crate::paths::canonical_repo_root(cwd);
    push(
        canonical.and_then(|c| crate::claims::claims_dir_for(Some(&c))),
        &mut seen,
        &mut dirs,
    );
    if dirs.is_empty() {
        return SourceRead::err("agents claim list: no claims root resolves");
    }
    read_claims_in(&dirs)
}

#[cfg(test)]
#[path = "claims_tests.rs"]
mod tests;
