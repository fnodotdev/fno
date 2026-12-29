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

    // The store narrows the same way before the merge sees a row: no
    // coverage row and no foreign repo. A live line it has not ingested has
    // no columns to narrow on and still answers.
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    let repo = "github.com/o/r";
    let ts = |minute: u32| format!("2026-12-01T00:{minute:02}:00Z");
    let stored = [
        global_attest_line(&ts(1), "aaaaaaaaaa", "feature/x", repo),
        global_attest_line(&ts(2), "bbbbbbbbbb", "feature/x", "github.com/o/other"),
        format!(
            "{{\"ts\":\"{}\",\"type\":\"review_coverage\",\"source\":\"target\",\"data\":{{\"repo\":\"{repo}\"}}}}",
            ts(3)
        ),
    ];
    let mut text = stored.join("\n") + "\n";
    std::fs::write(&journal, &text).unwrap();
    crate::event_store::import_all(&journal).unwrap();
    text.push_str(&global_attest_line(&ts(4), "dddddddddd", "feature/x", repo));
    text.push('\n');
    std::fs::write(&journal, &text).unwrap();
    let narrowed = crate::event_store::repo_attestation_text(&journal, repo, &[]);
    let rows: Vec<&str> = narrowed.lines().collect();
    assert!(
        matches!(rows.as_slice(), [stored, live]
            if stored.contains("aaaaaaaaaa") && live.contains("dddddddddd")),
        "{narrowed}"
    );
    // Named texts narrow the stored rows byte for byte. The live line still
    // answers, and after the caller's own check nothing is lost or added.
    let kept = |text: &str, name: &str| -> Vec<String> {
        let lines = text.lines().filter(|line| line.contains(name));
        lines.map(str::to_string).collect()
    };
    let whole = crate::event_store::review_text(&journal);
    for (name, stored) in [
        ("bbbbbbbbbb", 1),
        ("feature/x", 2),
        ("feature_x", 0),
        ("FEATURE", 0),
    ] {
        let named = crate::event_store::review_text_naming(&journal, name);
        assert_eq!(named.lines().count(), stored + 1, "{name}: {named}");
        assert_eq!(kept(&named, name), kept(&whole, name), "{name}");
    }
    let names = ["nothing", "aaaaaaaaaa"];
    let named = crate::event_store::repo_attestation_text(&journal, repo, &names);
    assert_eq!(named, narrowed);
}
