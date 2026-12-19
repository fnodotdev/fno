use super::*;

// ── the fork log died, the mirror survived (global-journal merge) ──

/// A mirrored attestation: what `emit_to_both` leaves in the global
/// journal after the project-log copy died with a deleted review
/// checkout. Measured on PR 2137: three attestations for one head, zero
/// copies in any surviving project log.
fn global_attest_line(ts: &str, head: &str, branch: &str, repo: &str) -> String {
    format!(
                "{{\"ts\":\"{ts}\",\"type\":\"review_attestation\",\"source\":\"subagent\",\"data\":{{\"reviewer\":\"code-review\",\"head_sha\":\"{head}\",\"verdict\":\"pass\",\"session_id\":\"fork-session\",\"branch\":\"{branch}\",\"attester_session_id\":\"fork-session\",\"repo\":\"{repo}\"}}}}"
            )
}

#[test]
fn global_journal_rows_are_repo_scoped_and_deduped_against_the_project_log() {
    let mine = global_attest_line("t1", "aaaaaaaaaa", "feature/x", "github.com/o/r");
    let foreign = global_attest_line("t2", "bbbbbbbbbb", "other/branch", "github.com/o/other");
    let unscoped = "{\"type\":\"review_attestation\",\"data\":{\"reviewer\":\"code-review\",\"head_sha\":\"cccccccccc\",\"verdict\":\"pass\"}}";
    let global = format!("{mine}\n{foreign}\n{unscoped}\n");
    // A repo-less global row is unscoped evidence: never admitted.
    // A foreign-repo row describes another checkout's work: never admitted.
    let merged = missing_global_attestations(&global, "", "github.com/o/r");
    assert_eq!(merged, format!("{mine}\n"));
    // The project log already holds the same attestation identity: the
    // mirror must not double it.
    let merged = missing_global_attestations(&global, &format!("{mine}\n"), "github.com/o/r");
    assert_eq!(merged, String::new());
    // No repo identity resolved: the global arm contributes nothing.
    assert_eq!(missing_global_attestations(&global, "", ""), String::new());
}
