use super::*;

fn record(cwd: Option<&str>) -> MergeDriftRecord {
    MergeDriftRecord {
        node_id: "x-aaaa".into(),
        plan_path: None,
        pr_number: 42,
        pr_url: Some("https://github.com/o/r/pull/42".into()),
        pr_state: "MERGED".into(),
        merged_at: Some("2026-10-01T00:00:00Z".into()),
        error: None,
        session_id: None,
        cwd: cwd.map(str::to_string),
        merge_sha: None,
        changed_files: Vec::new(),
        files_truncated: false,
        closure_claims: Vec::new(),
        error_kind: None,
        remedy: None,
    }
}

fn state_file(dir: &Path, status: &str, pr: i64) -> PathBuf {
    let wt = dir.join("wt");
    std::fs::create_dir_all(wt.join(".fno")).expect("mkdir");
    let path = wt.join(".fno").join("target-state.md");
    std::fs::write(
        &path,
        format!("---\nstatus: {status}\npr_number: {pr}\nsession_id: sess-abc123\n---\n\n# body\n"),
    )
    .expect("write");
    path
}

/// The store is the acknowledgement boundary: read the envelopes back
/// from `events.db` beside the journal, not the legacy file.
fn store_text(journal: &std::path::Path) -> String {
    let store = crate::event_store::open_read(&crate::event_store::store_path(journal))
        .expect("store open");
    let mut stmt = store
        .prepare("SELECT line FROM events ORDER BY ts_ms")
        .expect("stmt");
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect();
    rows.join("\n")
}

#[test]
fn a_live_session_with_a_matching_pr_gets_the_satisfied_event() {
    let dir = std::env::temp_dir().join(format!("fno-de-live-{}", std::process::id()));
    let state = state_file(&dir, "IN_PROGRESS", 42);
    let wt = state.parent().unwrap().parent().unwrap();
    let events =
        emit_session_satisfied_for_record(&record(wt.to_str()), "reconcile_detected_merge");
    let journal = events.expect("emitted");
    let text = store_text(&journal);
    assert!(text.contains("session_satisfied"), "{text}");
    assert!(text.contains("sess-abc123"), "{text}");
    assert!(text.contains("gate_state_hash"), "{text}");
    assert!(
        text.contains("\"source\": \"pr_merge\"") || text.contains("\"source\":\"pr_merge\""),
        "{text}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_gate_escape_needs_a_pr_and_at_least_one_required_bot() {
    let mut no_pr = record(None);
    no_pr.pr_number = 0;
    assert!(emit_gate_escape_for_record(&no_pr, &["codex".into()], None).is_none());
    let rec = record(None);
    assert!(emit_gate_escape_for_record(&rec, &[], None).is_none());
}
