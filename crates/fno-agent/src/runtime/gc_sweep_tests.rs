use super::*;

/// PR 1781's safety rule: a repo's batched open-pulls listing answers
/// "open" only. A PR the listing does not name - whether a sibling in its
/// group is listed or the whole group comes back empty - must still take
/// the per-PR read (land in `remaining`), and must never be answered here
/// as closed (`Some(false)`) merely for being absent from the list.
#[test]
fn partition_batch_answer_defers_an_absent_pr_to_the_per_pr_read_not_closed() {
    let group = vec![("repo-a".to_string(), 10u64), ("repo-a".to_string(), 11u64)];
    let open: std::collections::HashSet<u64> = [10u64].into_iter().collect();

    let (answered, remaining) = partition_batch_answer(group, &open);

    assert_eq!(answered, vec![(("repo-a".to_string(), 10u64), Some(true))]);
    // PR 11 is absent from the batch's open list: it owes the per-PR
    // read, and this function answers nothing for it - in particular,
    // never `Some(false)`.
    assert_eq!(remaining, vec![("repo-a".to_string(), 11u64)]);
    assert!(!answered
        .iter()
        .any(|((_, pr), answer)| *pr == 11 && *answer == Some(false)));

    // An empty batch answer (every PR in the group missing from the
    // listing) sends the whole group to the per-PR read; none invented
    // as closed.
    let group = vec![("repo-b".to_string(), 20u64), ("repo-b".to_string(), 21u64)];
    let empty: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let (answered, remaining) = partition_batch_answer(group.clone(), &empty);
    assert!(answered.is_empty());
    assert_eq!(remaining, group);
}

/// Candidate selection follows the min-seq pull_requests row, which supplies
/// the primary PR facts in the node JSON.
#[test]
fn pr_guard_candidates_follow_the_primary_pr_row() {
    let tmp = tempfile::tempdir().unwrap();
    let home = crate::paths::AgentsHome::at(tmp.path().join("agents"));
    let graph = graph_path(&home);
    let extra = serde_json::json!({"number": 12, "merge_status": serde_json::Value::Null});
    let rows = vec![
        serde_json::json!({"id": "n-open", "title": "n-open", "status": "in_review",
            "pr_number": 7, "merge_status": serde_json::Value::Null}),
        serde_json::json!({"id": "n-merged", "title": "n-merged", "status": "done",
            "pr_number": 8, "merge_status": "merged"}),
        serde_json::json!({"id": "n-closed", "title": "n-closed", "status": "done",
            "pr_number": 9, "merge_status": "closed"}),
        serde_json::json!({"id": "n-nopr", "title": "n-nopr", "status": "ready"}),
        serde_json::json!({"id": "n-merged-open-extra", "title": "n-merged-open-extra",
            "status": "done", "pr_number": 11, "merge_status": "merged",
            "additional_prs": [extra]}),
    ];
    crate::graph_store::seed_rows(&graph, &rows).unwrap();
    assert_eq!(
        pr_guard_candidates(&graph).unwrap(),
        vec!["n-open".to_string()]
    );
}

/// With no archive rows the joined read is the working rows' own Arc, so
/// the daemon keeps one copy. An archive row makes a joined copy of both.
#[test]
fn graph_rows_share_the_working_rows_until_an_archive_has_rows() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let claims = tmp.path().join("claims");
    let _claims = crate::claims::EnvVarGuard::set("FNO_CLAIMS_ROOT", claims.to_str().unwrap());
    let home = crate::paths::AgentsHome::at(tmp.path().join("agents"));
    let graph = graph_path(&home);
    crate::graph_store::seed_rows(
        &graph,
        &[serde_json::json!({"id": "x-work", "status": "ready"})],
    )
    .unwrap();
    let alone = read_graph_rows_uncached(&home).unwrap();
    let working = graph_snapshot::working_rows(&graph).unwrap();
    assert!(std::sync::Arc::ptr_eq(&alone, &working));

    std::fs::write(
        tmp.path().join("graph-archive.json"),
        serde_json::json!({"entries": [{"id": "x-arch", "status": "done"}]}).to_string(),
    )
    .unwrap();
    let joined = read_graph_rows_uncached(&home).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&joined, &working));
    let ids: Vec<&str> = joined.iter().filter_map(RowFacts::id_of).collect();
    assert_eq!(ids, vec!["x-work", "x-arch"]);
}

#[test]
fn worker_finished_reads_three_witnesses() {
    let grace = 900i64;
    let mut e = state::RegistryEntry::default();
    // Witness 1: a transcript older than the grace window.
    assert!(worker_finished(&e, Some(901), grace, None));
    // Witness 2: a held pid that answers ESRCH.
    e.pid = Some(2_000_000_000);
    assert!(worker_finished(&e, Some(10), grace, None));
    // Witness 3: a terminal state on the roster outranks a fresh
    // transcript.
    assert!(worker_finished(
        &e,
        Some(5),
        grace,
        Some("row p present, state done")
    ));
    // Nothing decisive: not finished, liveness alone never vetoes a
    // retirement but never proves one either.
    e.pid = None;
    assert!(!worker_finished(&e, Some(20), grace, None));
    // An unresolved transcript is not a quiet one.
    assert!(!worker_finished(&e, None, grace, None));
    // Witness 3's producer decides fno-first: an fno-Live row holds
    // against a vendor `done` and names the disagreement as drift; an
    // fno-Finished row retires on fno's word alone, no roster read
    // needed; an Unknown row still takes the vendor's positive witness,
    // and an unread roster proves nothing on its own.
    let mut held = state::RegistryEntry::default();
    held.harness = Some("claude".into());
    held.harness_session_id = Some("9a1b2c3d-0000-0000-0000-000000000000".into());
    held.pid = Some(std::process::id());
    let listed = crate::claude_roster::ClaudeAgentsSnapshot::known(vec![
        crate::claude_roster::ClaudeAgentRow::new("9a1b2c3d", Some("done")),
    ]);
    let (death, drift) = crate::daemon::roster_death::row_death_and_drift(&held, &listed);
    assert!(death.is_none());
    assert!(drift.is_some_and(|d| d.contains("done")));
    held.status = crate::AgentStatus::Exited;
    let (death, drift) = crate::daemon::roster_death::row_death_and_drift(&held, &listed);
    assert!(death.is_some());
    assert!(drift.is_none());
    held.status = crate::AgentStatus::Idle;
    held.pid = None;
    assert!(crate::daemon::row_death_reason(&held, &listed).is_some());
    assert!(crate::daemon::row_death_reason(
        &held,
        &crate::claude_roster::ClaudeAgentsSnapshot::unknown("timed out")
    )
    .is_none());
}

fn stale_state_home(tag: &str) -> (std::path::PathBuf, AgentsHome) {
    let base = std::env::temp_dir().join(format!(
        "fno-expire-stale-state-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let home = AgentsHome::at(base.join("agents"));
    home.ensure_root().unwrap();
    (base, home)
}

fn age_file(path: &std::path::Path, days: u64) {
    let modified = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(days * 86_400))
        .unwrap();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

/// The dir twin of [`age_file`]: a dir cannot open for writing, but its
/// owner may backdate it through a read handle.
fn age_dir(path: &std::path::Path, days: u64) {
    let modified = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(days * 86_400))
        .unwrap();
    std::fs::File::options()
        .read(true)
        .open(path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

#[cfg(unix)]
#[test]
fn expire_stale_state_keeps_and_names_entries_whose_age_cannot_be_read() {
    use std::os::unix::fs::symlink;

    let (base, home) = stale_state_home("unknown-age");
    let expired = base.join("claims/.expired");
    std::fs::create_dir_all(&expired).unwrap();
    let broken = expired.join("broken-claim");
    symlink(expired.join("missing-target"), &broken).unwrap();

    let summary = reap_state_files(
        &home,
        crate::agents_config::StateReapConfig::default(),
        true,
    );

    assert!(broken.symlink_metadata().is_ok());
    assert_eq!(summary.expired_claims.kept.len(), 1);
    assert_eq!(
        summary.expired_claims.kept[0].path,
        "claims/.expired/broken-claim"
    );
    assert!(summary.expired_claims.kept[0]
        .reason
        .contains("metadata failed"));
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn expire_stale_locks_deletes_only_unheld_old_zero_byte_files() {
    let (base, home) = stale_state_home("locks");
    let plan_dir = base.join("locks");
    let agent_dir = base.join("agents/locks");
    let cache_dir = base.join("cache/pr-status");
    for dir in [&plan_dir, &agent_dir, &cache_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let old = plan_dir.join("plan-old.lock");
    let held = agent_dir.join("held.lock");
    let nonzero = cache_dir.join("nonzero.lock");
    std::fs::write(&old, b"").unwrap();
    std::fs::write(&held, b"").unwrap();
    std::fs::write(&nonzero, b"holder").unwrap();
    for path in [&old, &held, &nonzero] {
        age_file(path, 8);
    }
    let held_file = std::fs::File::options()
        .read(true)
        .write(true)
        .open(&held)
        .unwrap();
    held_file.try_lock().unwrap();

    let summary = reap_state_files(
        &home,
        crate::agents_config::StateReapConfig::default(),
        true,
    );

    assert!(!old.exists());
    assert!(held.exists());
    assert!(nonzero.exists());
    assert!(summary
        .plan_locks
        .deleted_entries
        .iter()
        .any(|entry| entry.path == "locks/plan-old.lock"));
    assert!(summary
        .agent_locks
        .kept
        .iter()
        .any(|entry| entry.path == "agents/locks/held.lock" && entry.reason.contains("held")));
    assert!(summary
        .pr_status_cache
        .kept
        .iter()
        .any(|entry| entry.path == "cache/pr-status/nonzero.lock"
            && entry.reason.contains("nonzero")));
    held_file.unlock().unwrap();
    std::fs::remove_dir_all(&base).ok();
}

/// One reap pass sweeps every family, so one declaration reads its summary
/// slots together. The cursor families reach aged per-file locks and both
/// dir-lock ages: a stale bare .lock reaps like any other lock file, an
/// in-window dir lock stays, and a held file is kept by name. The
/// eval-projects family sweeps both sandbox roots the pin's resolver can
/// answer: the legacy `<state>/evals/claude-config/projects` while it
/// exists, plus the layout table's `evals` row. Aged transcript dirs go; a
/// fresh dir stays in its window, and a bare file at the root is not this
/// family's.
#[test]
fn expire_stale_reaps_cursor_locks_and_eval_project_dirs_in_one_pass() {
    let (base, home) = stale_state_home("reap-families");
    let cursors = crate::state_layout::place_dir(&base, "announce-cursors").unwrap();
    let rules = crate::state_layout::place_dir(&base, "rules-seen").unwrap();
    std::fs::create_dir_all(&cursors).unwrap();
    std::fs::create_dir_all(&rules).unwrap();
    let aged_cursor = cursors.join("sess-old.json.lock");
    let aged_rules = rules.join("doors.json.lock");
    let fresh_dir_lock = cursors.join(".lock");
    let aged_dir_lock = rules.join(".lock");
    let held = rules.join("live.json.lock");
    for path in [
        &aged_cursor,
        &aged_rules,
        &fresh_dir_lock,
        &aged_dir_lock,
        &held,
    ] {
        std::fs::write(path, b"").unwrap();
    }
    for path in [&aged_cursor, &aged_rules, &aged_dir_lock, &held] {
        age_file(path, 8);
    }
    let held_file = std::fs::File::options()
        .read(true)
        .write(true)
        .open(&held)
        .unwrap();
    held_file.try_lock().unwrap();

    let legacy = base.join("evals/claude-config/projects");
    let layout = crate::state_layout::place_dir(&base, "evals")
        .unwrap()
        .join("claude-config/projects");
    for dir in [&legacy, &layout] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let aged = legacy.join("old-cwd");
    let fresh = layout.join("fresh-cwd");
    std::fs::create_dir_all(&aged).unwrap();
    std::fs::create_dir_all(&fresh).unwrap();
    std::fs::write(aged.join("session.jsonl"), b"{}").unwrap();
    age_dir(&aged, 8);
    let temps = crate::state_layout_home::worker_temps_dir(&base);
    let (unused, used) = (temps.join("unused"), temps.join("used"));
    std::fs::create_dir_all(unused.join("deep")).unwrap();
    std::fs::create_dir_all(&used).unwrap();
    age_dir(&unused, 8);
    age_dir(&used, 8);
    crate::codex_profile::renew(&used).unwrap();
    let stray = legacy.join("stray.json");
    std::fs::write(&stray, b"not a transcript dir").unwrap();
    age_file(&stray, 8);

    let summary = reap_state_files(
        &home,
        crate::agents_config::StateReapConfig::default(),
        true,
    );

    assert!(!aged_cursor.exists());
    assert!(!aged_rules.exists());
    assert!(
        !aged_dir_lock.exists(),
        "a stale bare .lock is reaped like any other lock file"
    );
    assert!(fresh_dir_lock.exists(), "the in-window dir lock stays");
    assert!(held.exists());
    assert!(summary
        .announce_cursor_locks
        .deleted_entries
        .iter()
        .any(|entry| entry.path.ends_with("announce-cursors/sess-old.json.lock")));
    assert!(summary
        .rules_seen_locks
        .kept
        .iter()
        .any(|entry| entry.path.ends_with("rules-seen/live.json.lock")
            && entry.reason.contains("held")));
    assert!(!aged.exists());
    assert!(fresh.exists(), "a fresh transcript dir stays");
    assert!(!unused.exists());
    assert!(used.exists(), "a turn renewed this worker's temp folder");
    assert!(
        stray.exists(),
        "a bare file at the root is not this family's to touch"
    );
    assert!(summary
        .eval_projects
        .deleted_entries
        .iter()
        .any(|entry| entry.path == "evals/claude-config/projects/old-cwd"));
    assert_eq!(summary.eval_projects.scanned, 2);
    assert_eq!(
        summary.eval_projects.bytes, 2,
        "bytes count the transcript tree, not the dir inode size"
    );
    held_file.unlock().unwrap();
    std::fs::remove_dir_all(&base).ok();
}

// The cross-check runs even when the reverse join answers: a name
// resolving a DIFFERENT node than sessions[] holds the row, it does not
// retire on the join's answer alone.
#[test]
fn a_name_contradicting_the_session_join_holds_the_row() {
    use std::collections::HashMap;
    let mut e = crate::state::RegistryEntry::new(
        Some("sid-77".into()),
        crate::state::Lineage::unproven("test row"),
    );
    e.name = "target-N2".into();
    e.origin = Some("spawn".into());
    let graph = GraphRead {
        index: HashMap::from([(
            crate::graph_store::work_state_key("sid-77"),
            vec![("N1".to_string(), "review".to_string())],
        )]),
        statuses: HashMap::from([
            ("N1".to_string(), "done".to_string()),
            ("N2".to_string(), "open".to_string()),
        ]),
        pr_state: HashMap::from([("N1".to_string(), (Some("merged".into()), 0, 0))]),
        ..Default::default()
    };
    let verdict = provenance_verdict(&e, "sid-77", &graph, None, None);
    assert_eq!(
        verdict.hold,
        Some(ProvenanceHold::NodeConflict {
            // Both witnesses ride the hold: the first source's
            // answer names itself beside the dissenting one.
            a: "sessions N1".into(),
            b: "name N2".into()
        }),
        "the contradicting witness holds the row"
    );
    assert!(
        matches!(verdict.work, WorkState::NoProvenance),
        "a conflict leaves no work verdict to retire on"
    );
}

/// The AllDone confirm's GitHub read: a done node with a recorded PR,
/// no recorded merge outcome, and this session's own do row on it.
fn all_done_row_with_pr() -> (state::RegistryEntry, GraphRead) {
    let mut e = state::RegistryEntry::default();
    e.name = "worker".into();
    e.cwd = "/repo/wt".into();
    let graph = GraphRead {
        index: HashMap::from([(
            "sess-1".to_string(),
            vec![("N1".to_string(), "done".to_string())],
        )]),
        work_index: HashMap::from([(
            "sess-1".to_string(),
            vec![("N1".to_string(), "done".to_string())],
        )]),
        statuses: HashMap::from([("N1".to_string(), "done".to_string())]),
        pr_state: HashMap::from([("N1".to_string(), (None, 0, 0))]),
        pr_number: HashMap::from([("N1".to_string(), Some(1943))]),
        do_nodes: HashMap::from([(
            "sess-1".to_string(),
            std::collections::HashSet::from(["N1".to_string()]),
        )]),
        ..Default::default()
    };
    (e, graph)
}

/// The staged-reader seam the sweep builds: answers come from
/// `pr_reads`; a miss would fall through to gh (never in these tests).
fn staged_reader(graph: &GraphRead) -> impl FnMut(u64, &str) -> Option<bool> + '_ {
    |pr: u64, cwd: &str| {
        graph
            .pr_reads
            .get(&(cwd.to_string(), pr))
            .copied()
            .flatten()
    }
}

#[test]
fn all_done_unreadable_pr_answer_is_not_evidence() {
    let (e, mut graph) = all_done_row_with_pr();
    graph.pr_reads.insert(("/repo/wt".to_string(), 1943), None);
    let mut read = staged_reader(&graph);
    let verdict = provenance_verdict(&e, "sess-1", &graph, None, Some(&mut read));
    assert_eq!(
        verdict.hold, None,
        "a failed read is not evidence: the transcript-only gates decide"
    );
    assert_eq!(
        verdict.merge_note,
        vec!["N1:unread".to_string()],
        "the unread answer rides the retire basis as the mark"
    );
}

/// The production row shape for a node that finished without a PR: the
/// graph writes the fields as explicit nulls, never as absent keys.
fn one_done_no_pr_entry(id: &str) -> Value {
    serde_json::json!({
        "id": id, "title": "No PR by design", "slug": id, "type": "feature",
        "status": "done", "priority": "p2", "pr_number": null, "merge_status": null,
        "created_at": "2026-10-13T00:00:00+00:00",
        "completed_at": "2026-10-13T02:00:00+00:00",
        "sessions": [{"phase": "execute", "harness": "claude", "session_id": "s-nopr",
                      "started_at": "2026-10-13T01:00:00+00:00"}]
    })
}

/// A recorded PR URL with a null `pr_number` is still a recorded PR: the
/// stamp pass reads that url, and an open or unreadable answer leaves
/// the merge unrecorded, so the row holds.
#[test]
fn done_node_with_pr_url_only_holds() {
    let mut entry = one_done_no_pr_entry("x-url");
    entry["pr_url"] = serde_json::json!("https://github.com/owner/repo/pull/4242");
    assert!(
        stale_open_do_rows(&[entry]).is_empty(),
        "a recorded url keeps the merge question open"
    );
}

/// The failures predicate reads every family the summary carries: the
/// totals enumerate all eight, and a claim-tmp delete failure recorded by
/// the same `delete failed` reason as any other family must fail the reap
/// (it is the `reap --state-files-only` exit code). A healthy claim-tmp
/// kept entry stays quiet, so the family is not simply always-fail.
#[test]
fn state_reap_has_failures_reads_the_claim_tmp_family() {
    assert!(!state_reap_has_failures(&StateFilesReapSummary::default()));
    let mut healthy = StateFilesReapSummary::default();
    keep_state_file(
        &mut healthy.claim_tmp,
        "claims/target-init.lock.tmp".to_string(),
        "within retention window",
    );
    assert!(!state_reap_has_failures(&healthy));
    let mut failed = StateFilesReapSummary::default();
    keep_state_file(
        &mut failed.claim_tmp,
        "claims/target-init.lock.tmp".to_string(),
        "delete failed: Permission denied (os error 13)",
    );
    assert!(
        state_reap_has_failures(&failed),
        "a claim_tmp delete failure marks the sweep failed"
    );
}

/// Two linked worktrees of one repo share the same `.git` common dir, so
/// `repo_identity` reads the same value for both - the whole point of
/// keying the open-PR batch by this instead of by the raw cwd, which a
/// worktree fleet almost never shares. Two unrelated repos never collide:
/// each resolves to its own `.git`.
#[test]
fn repo_identity_matches_across_worktrees_and_differs_across_repos() {
    let tmp = tempfile::tempdir().unwrap();
    let main_git = tmp.path().join("main").join(".git");
    std::fs::create_dir_all(&main_git).unwrap();

    let wt_admin = main_git.join("worktrees").join("wt1");
    std::fs::create_dir_all(&wt_admin).unwrap();
    std::fs::write(wt_admin.join("commondir"), "../..\n").unwrap();

    let wt_root = tmp.path().join("wt1");
    std::fs::create_dir_all(&wt_root).unwrap();
    std::fs::write(
        wt_root.join(".git"),
        format!("gitdir: {}\n", wt_admin.display()),
    )
    .unwrap();

    let main_identity = repo_identity(tmp.path().join("main").to_str().unwrap());
    let wt_identity = repo_identity(wt_root.to_str().unwrap());
    assert!(main_identity.is_some());
    assert_eq!(main_identity, wt_identity);

    std::fs::create_dir_all(tmp.path().join("repo-b").join(".git")).unwrap();
    let other_identity = repo_identity(tmp.path().join("repo-b").to_str().unwrap());
    assert!(other_identity.is_some());
    assert_ne!(main_identity, other_identity);
}
