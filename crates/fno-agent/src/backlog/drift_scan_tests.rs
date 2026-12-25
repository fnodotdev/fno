use super::*;

fn open_node(extra: Value) -> Value {
    let mut base = json!({"id": "x-aaaa"});
    if let (Some(b), Some(e)) = (base.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            b.insert(k.clone(), v.clone());
        }
    }
    base
}

fn pr_row(number: i64, head: &str, state: &str) -> Value {
    json!({
        "number": number,
        "state": state,
        "title": format!("work {number}"),
        "headRefName": head,
        "url": format!("https://github.com/o/r/pull/{number}"),
        "mergedAt": "2026-10-01T00:00:00Z",
        "body": "Fixes x-aaaa",
    })
}

#[test]
fn a_node_surfaces_as_closed_only_when_every_ref_closed_unmerged() {
    let state_of = |pr: i64| PrMergeState {
        number: pr,
        state: if pr == 7 { "CLOSED" } else { "OPEN" }.into(),
        url: None,
        merged_at: None,
        merge_sha: None,
        changed_files: Vec::new(),
        files_truncated: false,
        body: None,
    };
    let node = |extra: Value| {
        let mut row = json!({
            "status": "in_review", "pr_number": 7,
            "pr_url": "https://github.com/o/r/pull/7", "cwd": ".",
        });
        if let (Some(r), Some(e)) = (row.as_object_mut(), extra.as_object()) {
            r.extend(e.clone());
        }
        vec![open_node(row)]
    };
    let scan =
        |entries: &[Value]| scan_merge_drift(entries, None, None, |pr, _, _, _| Ok(state_of(pr)));
    let records = scan(&node(json!({})));
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].pr_state, "CLOSED");
    assert!(!records[0].closeable());
    // A replacement PR still open keeps the node in_review.
    let open_extra = json!({"additional_prs": [{"number": 8, "url": null}]});
    assert!(scan(&node(open_extra)).is_empty());
    // A deferred node is already off the board's in-flight read.
    assert!(scan(&node(json!({"status": "deferred"}))).is_empty());
}

#[test]
fn a_merged_pr_closes_only_a_node_its_closing_line_names() {
    // The recorded shape: wave 1 of a multi-wave node merges with no
    // closing line, and the node must stay open for its later waves.
    let entries = vec![open_node(json!({
        "pr_number": 7,
        "pr_url": "https://github.com/o/r/pull/7",
        "cwd": ".",
    }))];
    let scan_listing = |body: &str| {
        let mut row = pr_row(7, "feature/x-aaaa", "MERGED");
        row["body"] = json!(body);
        let cache = ListingCache::new();
        cache
            .rows_for_with("merged", ".", |_| Ok(vec![row.clone()]))
            .expect("seed merged");
        cache
            .rows_for_with("open", ".", |_| Ok(Vec::new()))
            .expect("seed open");
        scan_merge_drift(&entries, None, Some(&cache), |_, _, _, _| {
            panic!("query owed nothing: the listing answered")
        })
    };
    assert!(scan_listing("wave 1 of 2").is_empty());
    // An approved Retarget hand-off names the new node, not this one.
    assert!(scan_listing("Fixes x-bbbb\n\nRetarget x-aaaa x-bbbb msg-123456").is_empty());
    let records = scan_listing("Fixes x-bbbb x-aaaa");
    assert_eq!(records.len(), 1, "{records:?}");
    assert!(records[0].closeable());

    let scan_query = |body: &str| {
        scan_merge_drift(&entries, None, None, |pr, _, _, _| {
            Ok(PrMergeState {
                number: pr,
                state: "MERGED".into(),
                url: None,
                merged_at: None,
                merge_sha: None,
                changed_files: Vec::new(),
                files_truncated: false,
                body: Some(body.to_string()),
            })
        })
    };
    assert!(scan_query("").is_empty());
    assert_eq!(scan_query("Fixes: x-aaaa").len(), 1);

    // A ref-less node matched by branch name holds to the same rule.
    let refless = vec![open_node(json!({"cwd": "."}))];
    let mut row = pr_row(11, "feature/x-aaaa", "MERGED");
    row["body"] = json!("part 1 of 4");
    let cache = ListingCache::new();
    cache
        .rows_for_with("merged", ".", |_| Ok(vec![row.clone()]))
        .expect("seed merged");
    assert!(reverse_map_unstamped(&refless, None, Some(&cache)).is_empty());
}

#[test]
fn scan_surfacing_refuses_a_repoless_query() {
    let entries = vec![open_node(json!({"pr_number": 7}))];
    let records = scan_merge_drift(&entries, None, None, |_, _, _, _| {
        Err(PrReadError::new("gh down", "availability"))
    });
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].pr_state, "UNKNOWN");
    let error = records[0].error.as_deref().unwrap_or_default();
    assert!(error.contains("no repo context"), "{error}");
    assert_eq!(records[0].error_kind.as_deref(), Some("repository_context"));
    assert!(!records[0].closeable());
}

#[test]
fn an_aliased_recorded_url_closes_through_a_resolving_reader() {
    // The done-when probe: the close path hands an aliased record
    // (fnodotdev/fno-web) to the reader unchanged and closes on its
    // answer, instead of refusing a dead repo name. The resolution
    // itself lives in merge_state (query_pr_merge_state,
    // repo_slug_or_err) and is pinned there.
    let node = open_node(json!({
        "pr_number": 273,
        "pr_url": "https://github.com/fnodotdev/fno-web/pull/273",
        "cwd": ".",
    }));
    let asked = std::sync::Mutex::new(None);
    let records = scan_merge_drift(&[node], None, None, |pr, repo, _, _| {
        *asked.lock().unwrap() = repo.map(str::to_string);
        Ok(PrMergeState {
            number: pr,
            state: "MERGED".into(),
            url: None,
            merged_at: Some("2026-11-21T00:00:00Z".into()),
            merge_sha: None,
            changed_files: Vec::new(),
            files_truncated: false,
            body: Some("Fixes x-aaaa".into()),
        })
    });
    assert_eq!(
        asked.lock().unwrap().as_deref(),
        Some("fnodotdev/fno-web"),
        "the record's repo reaches the reader, which resolves the alias"
    );
    assert_eq!(records.len(), 1, "{records:?}");
    let record = records.first().expect("one record");
    assert_eq!(record.pr_state, "MERGED");
    assert!(record.closeable(), "the node closes on the reader's answer");
}

#[test]
fn the_missing_verdict_heal_decision_table() {
    let no_query = |_: i64, _: Option<&str>, _: Option<&str>, _: bool| {
        panic!("query owed nothing: no primary-closed read was owed")
    };
    // A finished node records the branch-named open PR as a follow-up.
    let done = json!({
        "id": "x-aaaa",
        "completed_at": "2026-09-12T00:00:00Z",
        "pr_number": 1720,
        "pr_url": "https://github.com/o/r/pull/1720",
        "merge_status": "merged",
    });
    let heal = heal_for_missing_verdict(&done, 1813, None, ".", &no_query, &mut Vec::new())
        .expect("done node earns a heal");
    assert!(heal.followup);
    assert!(!heal.rebind);
    assert_eq!(heal.pr_number, 1813);
    // An open node with no refs fills its primary.
    let refless = open_node(json!({}));
    let heal = heal_for_missing_verdict(&refless, 5, None, ".", &no_query, &mut Vec::new())
        .expect("refless open node earns a fill");
    assert!(!heal.followup && !heal.rebind);
    // An open node whose primary closed rebinds.
    let closed_primary = open_node(json!({
        "pr_number": 7,
        "pr_url": "https://github.com/o/r/pull/7",
    }));
    let closed_query =
        |pr: i64, _: Option<&str>, _: Option<&str>, _: bool| -> Result<PrMergeState, PrReadError> {
            Ok(PrMergeState {
                number: pr,
                state: "CLOSED".into(),
                url: None,
                merged_at: None,
                merge_sha: None,
                changed_files: Vec::new(),
                files_truncated: false,
                body: None,
            })
        };
    let heal = heal_for_missing_verdict(
        &closed_primary,
        9,
        None,
        ".",
        &closed_query,
        &mut Vec::new(),
    )
    .expect("closed primary earns a rebind");
    assert!(heal.rebind && !heal.followup);
    // An open node whose primary is still open earns nothing.
    let open_query =
        |pr: i64, _: Option<&str>, _: Option<&str>, _: bool| -> Result<PrMergeState, PrReadError> {
            Ok(PrMergeState {
                number: pr,
                state: "OPEN".into(),
                url: None,
                merged_at: None,
                merge_sha: None,
                changed_files: Vec::new(),
                files_truncated: false,
                body: None,
            })
        };
    assert!(
        heal_for_missing_verdict(&closed_primary, 9, None, ".", &open_query, &mut Vec::new())
            .is_none()
    );
}

#[test]
fn a_done_node_heals_its_branch_named_open_pr_as_a_followup() {
    let done = open_node(json!({
        "completed_at": "2026-09-12T00:00:00Z",
        "pr_number": 1720,
        "pr_url": "https://github.com/o/r/pull/1720",
        "cwd": ".",
    }));
    let entries = vec![
        done,
        open_node(json!({
            "id": "x-bbbb",
            "completed_at": "2026-09-12T00:00:00Z",
            "cwd": "/nonexistent-dead-cwd",
        })),
    ];
    let mut row = pr_row(1813, "shrink/x-aaaa-cli-net", "");
    row["body"] = json!("");
    let cache = ListingCache::new();
    cache
        .rows_for_with("open", ".", |_| Ok(vec![row.clone()]))
        .expect("seed open");
    let (heals, advisories) =
        collect_open_binding_heals(&entries, None, Some(&cache), |_, _, _, _| {
            panic!("query owed nothing: no primary-closed read was owed")
        });
    // The dead-cwd candidate is skipped, and the skip is loud.
    assert!(
        advisories
            .iter()
            .any(|a| a.contains("x-bbbb") && a.contains("cwd")),
        "{advisories:?}"
    );
    assert_eq!(heals.len(), 1, "{heals:?}");
    assert_eq!(heals[0].node_id, "x-aaaa");
    assert_eq!(heals[0].pr_number, 1813);
    assert!(heals[0].followup);
    assert!(!heals[0].rebind);
}

#[test]
fn a_retargeted_binding_survives_an_open_binding_sweep() {
    // A retargeted PR inside the recipe's window: the recipe unbound the
    // branch-named node, bound the moved-to node, and the body edit has
    // not landed. The sweep must leave the unbound node alone instead of
    // re-stamping it from the stale branch name.
    let url = "https://github.com/o/r/pull/3770";
    let entries = vec![
        open_node(json!({"cwd": "."})),
        open_node(json!({
            "id": "x-bbbb",
            "pr_number": 3770,
            "pr_url": url,
            "cwd": ".",
        })),
    ];
    let mut row = pr_row(3770, "bugfix/x-aaaa-retargeted-binding", "");
    row["body"] = json!("");
    let cache = ListingCache::new();
    cache
        .rows_for_with("open", ".", |_| Ok(vec![row.clone()]))
        .expect("seed open");
    let (heals, advisories) =
        collect_open_binding_heals(&entries, None, Some(&cache), |_, _, _, _| {
            panic!("query owed nothing: no primary-closed read was owed")
        });
    assert!(heals.is_empty(), "{heals:?}");
    assert!(advisories.is_empty(), "{advisories:?}");
}

#[test]
fn owed_pr_reads_run_in_parallel_and_once_per_pr() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let entries: Vec<Value> = (0..12)
        .map(|i| {
            open_node(json!({
                "id": format!("x-{i:04x}"),
                "status": "in_review",
                "pr_number": 100 + i % 6,
                "pr_url": format!("https://github.com/o/r/pull/{}", 100 + i % 6),
            }))
        })
        .collect();
    let calls = AtomicUsize::new(0);
    let in_flight = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);
    let records = scan_merge_drift_prefetched(&entries, None, None, |pr, _, _, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        peak.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(40));
        in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(PrMergeState {
            number: pr,
            state: "OPEN".into(),
            url: None,
            merged_at: None,
            merge_sha: None,
            changed_files: Vec::new(),
            files_truncated: false,
            body: None,
        })
    });
    assert!(records.is_empty(), "{records:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 6, "one read per distinct PR");
    assert!(peak.load(Ordering::SeqCst) > 1, "reads must overlap");
}

#[test]
fn merged_listing_stop_stops_only_below_the_oldest_candidate() {
    // Rows arrive newest-created first (the pinned sort), so the predicate
    // reads only the oldest row fetched against the cutoff.
    let row = |created: &str| json!({"createdAt": created, "mergedAt": created});
    let rows = vec![
        row("2026-06-01T00:00:00Z"),
        row("2026-05-01T00:00:00Z"),
        row("2026-01-01T00:00:00Z"),
    ];
    let cutoff = Some("2026-03-01T00:00:00Z");
    // Newest page still holds rows the candidates could own: keep walking.
    let (newest_page, _) = rows.split_at(2);
    assert!(!merged_listing_stop(newest_page, cutoff));
    // The oldest row predates every candidate node: deeper pages are dead.
    assert!(merged_listing_stop(&rows, cutoff));
    // No cutoff snapshot: the full page budget stays loud.
    assert!(!merged_listing_stop(&rows, None));
    // A row with no usable stamp never earns an early stop.
    assert!(!merged_listing_stop(&[json!({"createdAt": null})], cutoff));
    assert!(!merged_listing_stop(&[], cutoff));
}

#[test]
fn effective_reconcile_cwd_maps_a_foreign_recorded_cwd_through_the_projects_local_root() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let local_root = tempfile::tempdir().unwrap();
    let cfg_dir = tempfile::tempdir().unwrap();
    let cfg = cfg_dir.path().join("settings.yaml");
    std::fs::write(
        &cfg,
        format!(
            "work:\n  projects:\n    fno:\n      path: {}\n",
            local_root.path().display()
        ),
    )
    .unwrap();
    let prior = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", &cfg);

    // A node bound on another machine records that machine's own cwd,
    // which does not exist here; the node's `project` is the only thing
    // that still resolves to a real local directory.
    assert_eq!(
        effective_reconcile_cwd("/Users/other-machine/code/fnodotdev/fno", Some("fno")),
        local_root.path().display().to_string()
    );
    // A cwd that already names this project's own local root answers the
    // same path either way: unchanged if it reads as a live checkout, or
    // remapped to the identical project root otherwise.
    assert_eq!(
        effective_reconcile_cwd(local_root.path().to_str().unwrap(), Some("fno")),
        local_root.path().display().to_string()
    );
    // No project, or a project with no local mapping: the foreign cwd
    // passes through unchanged (callers fail closed from there).
    assert_eq!(
        effective_reconcile_cwd("/Users/other-machine/code/fnodotdev/fno", None),
        "/Users/other-machine/code/fnodotdev/fno"
    );
    assert_eq!(
        effective_reconcile_cwd(
            "/Users/other-machine/code/fnodotdev/fno",
            Some("no-such-project")
        ),
        "/Users/other-machine/code/fnodotdev/fno"
    );

    match prior {
        Some(v) => std::env::set_var("FNO_CONFIG", v),
        None => std::env::remove_var("FNO_CONFIG"),
    }
}
