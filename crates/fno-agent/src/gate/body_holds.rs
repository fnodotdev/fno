//! Body holds: CI check rows whose failure a PR body edit heals. The red
//! is real, but the fix is not a commit: appending the closure line (or
//! editing the body) re-runs the guards while the head's code runs keep
//! testing the code that would merge, so cancelling those runs buys
//! nothing and costs green evidence. Two readers share this list: the
//! ci-cadence daemon (`ci_cadence::decide`) and the shared cancel filter
//! (`pr_status::cancellable_rows`), which serves the wait's cancel path
//! and the push's in-flight read.

/// PR-body guard rows: a red on one is fixed by a body edit, never by a
/// new commit. The closure guard reads the PR body against the branch's
/// node ids; its job in guards.yml carries no name override, so the
/// check-run name is the job id.
pub const CHECKS: &[&str] = &["check-pr-node-closure"];

/// Whether a failing check name names a body hold. GitHub renders a
/// matrix leg as "{job} ({row-id})", so the row id is matched as a
/// substring, and a suffixed leg of the same row matches too.
pub fn is_body_hold(name: &str) -> bool {
    CHECKS.iter().any(|row| name.contains(row))
}
