//! GitHub facts that never change once read, kept on disk beside the status
//! cache so a refresh does not buy them again. A PR's file list is fixed at
//! one head, and a finished check run's annotations are fixed for good. Each
//! status refresh re-read both, and on 2026-10-22 the two reads were 41% of
//! the fleet's core spend.
//!
//! Each kind lives in its own subdirectory. The status cache prunes every
//! `{slug}-{pr}-` file in its own directory and never recurses, so a memo
//! there would be deleted on the next status write. The state sweep reaps
//! each kind's directory on the status cache's retention window.

use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) const PAYLOAD_CODE: &str = "payload-code";
pub(crate) const RUN_ANNOTATIONS: &str = "run-annotations";
pub(crate) const GREEN_VERDICT: &str = "green-verdict";
/// Written by `scripts/ci/check-merge-result.sh`, one file per step and input.
pub(crate) const MERGE_STEPS: &str = "merge-steps";
pub(crate) const KINDS: [&str; 4] = [PAYLOAD_CODE, RUN_ANNOTATIONS, GREEN_VERDICT, MERGE_STEPS];

/// Memo name prefix for one PR, the payload-code naming
/// (reviews::payload_is_code): `@` cannot occur in a GitHub owner or repo
/// name, so PR 7 of `o/r` never shares a prefix with PR 1 of `o/r-7`.
pub(crate) fn memo_prefix(slug: &str, pr: u64) -> String {
    format!("{}@{pr}@", slug.replace('/', "--"))
}

fn memo_path(cwd: &Path, kind: &str, name: &str) -> Option<PathBuf> {
    let dir = crate::agents_config::pr_status_cache_dir(cwd)?.join(kind);
    Some(dir.join(format!("{name}.json")))
}

/// The stored value, or None. A missing or corrupt memo is a miss, never an
/// error: the network read is the truth.
pub(crate) fn read(cwd: &Path, kind: &str, name: &str) -> Option<Value> {
    let path = crate::state_layout_home::cache_read(&memo_path(cwd, kind, name)?);
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Whether any memo of `kind` whose name starts with `prefix` holds `true`.
pub(crate) fn any_true(cwd: &Path, kind: &str, prefix: &str) -> bool {
    let Some(path) = memo_path(cwd, kind, prefix) else {
        return false;
    };
    let Some(dir) = path.parent() else {
        return false;
    };
    crate::state_layout_home::cache_read_dirs(dir)
        .into_iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .any(|entry| {
            let file = entry.file_name();
            let file = file.to_string_lossy();
            file.starts_with(prefix)
                && file.ends_with(".json")
                && std::fs::read_to_string(entry.path())
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    == Some(Value::Bool(true))
        })
}

/// Store `value`, then delete the kind's other files that start with
/// `superseded` (an older head of the same PR). A failed write is ignored:
/// the next refresh reads the network again.
pub(crate) fn write(cwd: &Path, kind: &str, name: &str, value: &Value, superseded: Option<&str>) {
    let Some(path) = memo_path(cwd, kind, name) else {
        return;
    };
    let Some(dir) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, value.to_string()).is_err() || std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    let Some(prefix) = superseded else {
        return;
    };
    let keep = format!("{name}.json");
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = entry.file_name();
        let file = file.to_string_lossy();
        if file.starts_with(prefix) && file.ends_with(".json") && file != keep {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
#[path = "memo_tests.rs"]
mod tests;
