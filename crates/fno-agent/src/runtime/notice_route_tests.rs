use super::*;

/// done_means: an unchanged warning set reaches a lead once per
/// window. Sweep 1 rides the held lane (mail queued durably, the
/// already-queued resume not delivered live) and records; sweep 2
/// runs 20s later against the same store and must send nothing.
#[test]
fn two_sweeps_of_an_unchanged_set_send_once() {
    let _root = crate::paths::DeclaredRoot::declare("notice_two_sweeps");
    let raw = serde_json::json!({
        "promise_unmet": [
            {"node_id": "n-1", "error": "gate exit 6"},
            {"node_id": "n-2", "error": "gate exit 6"},
            {"node_id": "n-3", "error": "route up"},
            {"node_id": "node-x-9f2", "error": "gate exit 6"}
        ]
    });
    let warnings = read_reconcile(&raw.to_string());
    assert_eq!(warnings.len(), 4);
    let group = || OwnerGroup {
        owner: crate::owner_ladder::Owner {
            rung: crate::owner_ladder::Rung::NodeLead,
            scope: Some("fno".to_string()),
            holder: None,
            session: Some("s-lead".to_string()),
        },
        warnings: warnings.clone(),
    };
    // Cell counters: the runner must stay borrowed across both sweeps,
    // so the asserts between them read through shared captures.
    let mail_sends = std::cell::Cell::new(0usize);
    let resume_calls = std::cell::Cell::new(0usize);
    let mut runner: crate::burn_watch::Runner = &mut |argv: &[String], _cwd: &str| {
        if argv.get(2).is_some_and(|step| step == "mail") {
            mail_sends.set(mail_sends.get() + 1);
            let stdout = format!(
                "{}\n{}",
                crate::mail_receipt::demotion(
                    "fmail-x",
                    Some("not-confirmed"),
                    6.0,
                    Some("s-lead"),
                    None,
                    None,
                    None,
                    None,
                ),
                crate::mail_receipt::held_for_turn("fmail-x", "s-lead"),
            );
            (0, stdout, String::new())
        } else {
            resume_calls.set(resume_calls.get() + 1);
            (16, String::new(), String::new())
        }
    };
    let now = 1_796_000_000_i64;
    // Sweep 1: one mail leg and one already-queued resume; the
    // record lands in the sent store, so sweep 2 sends nothing.
    let mut groups = BTreeMap::new();
    groups.insert("g".to_string(), group());
    let mut detail: Vec<String> = Vec::new();
    let (acted, terminal) = route_groups(groups, now, &mut detail, &read_sent(), &mut runner);
    assert_eq!(acted, 1);
    assert_eq!(mail_sends.get(), 1);
    assert_eq!(resume_calls.get(), 1);
    // Sweep 2, 20s later, same warnings, same store: nothing sends.
    let mut groups2 = BTreeMap::new();
    groups2.insert("g".to_string(), group());
    let mut detail2: Vec<String> = Vec::new();
    let (acted2, _t2) = route_groups(groups2, now + 20, &mut detail2, &read_sent(), &mut runner);
    assert_eq!(acted2, 0);
    assert_eq!(mail_sends.get(), 1, "the unchanged set must not send again");
    assert_eq!(
        resume_calls.get(),
        1,
        "the unchanged set must not resume again"
    );
    assert!(terminal.contains("g"));
}

/// AC10-AC17 over the pure pieces: the result-file readers, the
/// fingerprint dedupe against the sent store, and the fold's
/// decisions. The mail/page/door legs are shelled doors verified by
/// composition; the hook leg is bash, checked by `bash -n` in verify.
#[test]
fn ac10_to_ac17_readers_dedupe_and_fold_decisions() {
    // AC10 shape: each bucket lifts into a Warning with the node and
    // the cause text the hook printed.
    let raw = serde_json::json!({
        "promise_unmet": [{"node_id": "n-1"}],
        "promise_unknown": [{"node_id": "n-2"}],
        "sync_catchup": {"outcome": "failed", "detail": "locked", "stale": false}
    })
    .to_string();
    let warnings = read_reconcile(&raw);
    assert_eq!(warnings.len(), 3);
    assert_eq!(warnings[0].kind, "promise_unmet");
    assert_eq!(warnings[0].node.as_deref(), Some("n-1"));
    assert!(warnings[0].cause.contains("promise gate"));
    assert_eq!(warnings[1].kind, "promise_unknown");
    assert!(warnings[1].cause.contains("Do not force"));
    assert_eq!(warnings[2].kind, "sync_catchup");
    assert!(warnings[2].cause.contains("canonical-sync"));

    let (orphan_warnings, dir) = read_orphan(
        serde_json::json!({
            "plans_dir": "/p",
            "rows": [
                {"node_id": "n-3", "verdict": "bound_now"},
                {"node_id": "n-4", "verdict": "bind_failed"}
            ]
        })
        .to_string()
        .as_str(),
    );
    assert_eq!(orphan_warnings.len(), 2);
    assert_eq!(orphan_warnings[0].kind, "orphan_bound");
    assert_eq!(orphan_warnings[1].kind, "orphan_held");
    assert_eq!(dir.as_deref(), Some("/p"));

    // A terminal-rung plan reads history: its verdict must ride the
    // same silent arm as bound and terminal, or a shipped plan mails
    // its lead asking for a rebind.
    let (history_warnings, _) = read_orphan(
        serde_json::json!({
            "plans_dir": "/p",
            "rows": [
                {"node_id": "n-9", "verdict": "history"},
                {"node_id": "n-8", "verdict": "unfinalized"}
            ]
        })
        .to_string()
        .as_str(),
    );
    assert_eq!(history_warnings.len(), 1);
    assert_eq!(history_warnings[0].node.as_deref(), Some("n-8"));

    // AC11: the same fingerprint is not resent inside the open window.
    let _root = crate::paths::DeclaredRoot::declare("notice_sent_dedupe");
    let fp = fingerprint_of(&warnings);
    let now = now_epoch();
    let sent = read_sent();
    assert!(!sent_recently_in(&sent, &fp, now));
    record_sent(&fp, "scope-a", now);
    let sent = read_sent();
    assert!(sent_recently_in(&sent, &fp, now));
    let other = fingerprint_of(&orphan_warnings);
    assert!(!sent_recently_in(&sent, &other, now));

    // The key: digits and hex runs collapse to one token, so a count
    // or an id inside the error never splits one failure in two.
    assert_eq!(normalize_error("port 5432 refused"), "port # refused");
    assert_eq!(
        fold_key("advance_failed", "substrate pane 2727709ed7"),
        "advance_failed:substrate pane #"
    );
    // AC17 shape: a banner key counts as a failure and names the id.
    assert!(foldable("banner"));
    assert!(foldable("advance_failed"));
    assert!(!foldable("context_snapshot"));
    assert_eq!(
        fold_key("banner", "reconcile-session-start"),
        "banner_repeated:reconcile-session-start"
    );
    assert!(steady_noise("transition_rejected"));
    assert!(!steady_noise("advance_failed"));

    // AC13: three rows of one key in 24h and no filed node -> one
    // FileNode, and no action for the two-row key below the bar.
    let now = 1_700_000_000_i64;
    let day = NOTICE_OPEN_SECS;
    let row = |age: i64, etype: &str, error: &str| FoldRow {
        ts: now - age,
        etype: etype.to_string(),
        error: error.to_string(),
        node: None,
    };
    let mut state = FoldState::default();
    let rows = vec![
        row(day - 100, "advance_failed", "substrate pane 1"),
        row(day - 200, "advance_failed", "substrate pane 2"),
        row(day - 300, "advance_failed", "substrate pane 3"),
        row(day - 100, "session_finalize_failed", "boom 9"),
        row(day - 150, "session_finalize_failed", "boom 9"),
    ];
    let actions = fold_pass(&rows, &mut state, now);
    let k = fold_key("advance_failed", "substrate pane 1");
    assert_eq!(actions.len(), 1, "{actions:?}");
    match &actions[0] {
        FoldAction::FileNode { key, count, .. } => {
            assert_eq!(key, &k);
            assert_eq!(*count, 3);
        }
        other => panic!("expected FileNode, got {other:?}"),
    }

    // AC14: the key now has an open node; two more rows add ONE
    // Encounter and never a second node. The pass is pure and never
    // touches state, so the test plays the shell layer: persist the
    // KeyState the executed FileNode would have written back.
    state.keys.insert(
        k.clone(),
        KeyState {
            node: Some("fno-abcd".to_string()),
            created_at: Some(now - day),
            ..Default::default()
        },
    );
    let rows = vec![
        row(100, "advance_failed", "substrate pane 4"),
        row(200, "advance_failed", "substrate pane 5"),
    ];
    let actions = fold_pass(&rows, &mut state, now);
    assert_eq!(actions.len(), 1, "{actions:?}");
    match &actions[0] {
        FoldAction::Encounter { node, count, .. } => {
            assert_eq!(node, "fno-abcd");
            assert_eq!(*count, 2);
        }
        other => panic!("expected Encounter, got {other:?}"),
    }

    // AC15: a done node whose key recurs after completed_at reopens.
    state.keys.get_mut(&k).unwrap().completed_at = Some(now - 2 * day);
    let rows = vec![row(100, "advance_failed", "substrate pane 6")];
    let actions = fold_pass(&rows, &mut state, now);
    match &actions[0] {
        FoldAction::Reopen { node, .. } => assert_eq!(node, "fno-abcd"),
        other => panic!("expected Reopen, got {other:?}"),
    }

    // AC16: steady noise stays silent at its average and files past
    // three times it. week = 70 rows, so the bar is 3 * (70 / 7) = 30.
    // The spike must out-run a bar that grows with the week: 36 fresh
    // rows put n24 at 46 against a week of 106, bar 3 * 15 = 45.
    let mut steady: Vec<FoldRow> = Vec::new();
    for i in 0..10 {
        steady.push(row(3_600 + i as i64, "transition_rejected", "stale"));
    }
    for i in 0..60 {
        steady.push(row(day + 3_600 + i * 6_000, "transition_rejected", "stale"));
    }
    let mut fresh = FoldState::default();
    let actions = fold_pass(&steady, &mut fresh, now);
    assert!(
        actions.is_empty(),
        "steady noise at its average: {actions:?}"
    );
    let mut spike: Vec<FoldRow> = steady;
    for i in 0..36 {
        spike.push(row(100 + i as i64, "transition_rejected", "stale"));
    }
    let actions = fold_pass(&spike, &mut fresh, now);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, FoldAction::FileNode { .. })),
        "a spike past three times the 7-day average files: {actions:?}"
    );
}

#[test]
fn held_node_refusal_rides_the_page_and_dedupes_by_node_and_reason() {
    // The result row's reason (node, reason, remedy) verbatim; a row
    // without one keeps the generic bucket text.
    let reason = "Refused: ab-d327 promised 11 ships; only 4 merged.\n  plan: internal/fno/p.md\n\n  Two legal exits:\n    ship the rest, then close; or\n    file the remainder (`fno backlog idea`) and close with\n      --force --reason \"remaining ships filed as <id>\"";
    let raw = serde_json::json!({
        "promise_unmet": [{"node_id": "ab-d327", "reason": reason}]
    })
    .to_string();
    let warnings = read_reconcile(&raw);
    assert!(warnings[0]
        .cause
        .contains("promised 11 ships; only 4 merged"));
    assert!(warnings[0].cause.contains("Two legal exits"));
    assert!(warnings[0].cause.contains("fno backlog idea"));

    let bare = read_reconcile(
        serde_json::json!({"promise_unmet": [{"node_id": "ab-d327"}]})
            .to_string()
            .as_str(),
    );
    assert!(bare[0].cause.contains("promise gate"));
    assert!(bare[0].cause.contains("--force --reason"));

    // The page subject flattens the refusal to one capped line, and
    // the page body carries it as the title the intake stores. The
    // subject is deterministic: two passes over the same warning set
    // produce the same dedupe subject, so the intake door's own
    // subject+node dedup holds one open question.
    let group = OwnerGroup {
        owner: crate::owner_ladder::Owner {
            rung: crate::owner_ladder::Rung::NodeLead,
            scope: Some("scope-a".to_string()),
            holder: None,
            session: None,
        },
        warnings,
    };
    let subject = refusal_subject(&group);
    assert!(!subject.contains('\n'));
    assert!(subject.contains("ab-d327"));
    assert!(subject.contains("fno backlog idea"));
    assert!(subject.chars().count() <= 400);
    let again = refusal_subject(&group);
    assert_eq!(subject, again);
    let body = question_page_body(&group, &subject);
    let title_line = body
        .lines()
        .find(|l| l.starts_with("# "))
        .expect("page carries a title heading");
    assert!(title_line.contains("ab-d327"));

    // A set whose size grows mints a new subject even when the added
    // warning's text is beyond the cap: the trailing count keeps
    // sets of different sizes apart.
    let mut grown = group.warnings.clone();
    grown.push(Warning {
        kind: "promise_unmet",
        node: Some("ab-9999".to_string()),
        cause: "last sweep held ab-9999 open on the promise gate".to_string(),
    });
    let grown_group = OwnerGroup {
        owner: group.owner.clone(),
        warnings: grown,
    };
    let grown_subject = refusal_subject(&grown_group);
    assert_ne!(subject, grown_subject);
    assert!(grown_subject.contains("(+1 more warning(s) in the page body)"));

    // The fingerprint folds the cause, so a changed refusal reason is
    // a new notice, never a swallowed repeat (the reviewer's P2).
    let reason_b = reason.replace("only 4 merged", "only 5 merged");
    let raw_b = serde_json::json!({
        "promise_unmet": [{"node_id": "ab-d327", "reason": reason_b}]
    })
    .to_string();
    let warnings_b = read_reconcile(&raw_b);
    let fingerprint_a = fingerprint_of(&group.warnings);
    let fingerprint_b = fingerprint_of(&warnings_b);
    assert_ne!(fingerprint_a, fingerprint_b);
    let fingerprint_again = fingerprint_of(&group.warnings);
    assert_eq!(fingerprint_a, fingerprint_again);
}

/// The mail-discipline fixes: settled-node rows drop at consume, a
/// stale file's consume decision, per-warning dedupe against a
/// re-partition, and one row per distinct warning in a group.
#[test]
fn mail_discipline_settled_stale_and_per_warning_dedupe() {
    let _root = crate::paths::DeclaredRoot::declare("notice_mail_discipline");
    let now = 1_700_000_000_i64;

    // A world whose entries mark n-1 done; n-2 is open; n-3 rides no
    // entry at all.
    let w = crate::owner_ladder::World {
        teams: Vec::new(),
        entries: vec![serde_json::json!({"id": "n-1", "status": "done"})],
        projects: Ok(std::collections::HashMap::new()),
        beats: BTreeMap::new(),
        load: BTreeMap::new(),
        now,
    };

    // Settled-node drop: n-1's row never survives the filter; the
    // open and the entry-less rows do.
    let raw = serde_json::json!({
        "promise_unmet": [
            {"node_id": "n-1"},
            {"node_id": "n-2"},
            {"node_id": "n-3"}
        ]
    })
    .to_string();
    let warnings = read_reconcile(&raw);
    assert_eq!(warnings.len(), 3);
    let kept: Vec<&Warning> = warnings
        .iter()
        .filter(|warn| !warning_settled(warn, &w))
        .collect();
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().all(|warn| warn.node.as_deref() != Some("n-1")));

    // Per-warning keys: the same triple is one key under any
    // partition; a changed cause mints a new one.
    let a = Warning {
        kind: "promise_unmet",
        node: Some("n-2".to_string()),
        cause: "cause one".to_string(),
    };
    let a_again = a.clone();
    let a_changed = Warning {
        kind: "promise_unmet",
        node: Some("n-2".to_string()),
        cause: "cause two".to_string(),
    };
    assert_eq!(warning_fingerprint(&a), warning_fingerprint(&a_again));
    assert_ne!(warning_fingerprint(&a), warning_fingerprint(&a_changed));

    // Re-partition immunity: a delivered key in the sent map keeps
    // the warning out of the unsent slice even inside a group put
    // together under a different owner resolution.
    let b = Warning {
        kind: "promise_unmet",
        node: Some("n-3".to_string()),
        cause: "cause three".to_string(),
    };
    let store_dir = tempfile::tempdir().unwrap();
    let store = crate::signal::Store::at(store_dir.path());
    store.record(
        &crate::signal::condition(crate::signal::NOTICE_ROUTE, store_dir.path()),
        &[warning_fingerprint(&a)],
        "",
        "s",
        now,
    );
    let sent = store.read();
    let repartitioned = OwnerGroup {
        owner: crate::owner_ladder::Owner {
            rung: crate::owner_ladder::Rung::User,
            scope: Some("s".to_string()),
            holder: None,
            session: None,
        },
        warnings: vec![a.clone(), b.clone()],
    };
    let unsent = unsent_of(&repartitioned, &sent, now);
    assert_eq!(unsent.len(), 1);
    assert_eq!(unsent[0].node.as_deref(), Some("n-3"));
    // The long quiet window: inside it the warning stays deduped;
    // past it the unchanged cause re-notifies.
    assert!(sent_recently_in(
        &sent,
        &warning_fingerprint(&a),
        now + NOTICE_OPEN_SECS - 1
    ));
    assert!(!sent_recently_in(
        &sent,
        &warning_fingerprint(&a),
        now + NOTICE_OPEN_SECS + 1
    ));

    // The stale-file consume decision: terminal consumes at any age;
    // an unterminated group consumes only past one reconcile period;
    // an unreadable mtime stays fresh.
    assert!(consume_decision(true, None));
    assert!(!consume_decision(false, None));
    assert!(!consume_decision(false, Some(RECONCILE_PERIOD_S - 1)));
    assert!(consume_decision(false, Some(RECONCILE_PERIOD_S)));

    // One row per distinct warning in a group: the same triple twice
    // in one file (or across roots) mails once.
    let res = _root.path().join("dup-result.json");
    std::fs::write(
        &res,
        serde_json::json!({
            "promise_unmet": [
                {"node_id": "n-9"},
                {"node_id": "n-9"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let mut groups = BTreeMap::new();
    let (_, fed, dropped, identity) =
        consume_file(&res, &w, &mut groups, ReconcileReader).expect("readable result file");
    assert_eq!(dropped, 0);
    assert_eq!(fed.len(), 1);
    let group = groups.values().next().expect("one group");
    assert_eq!(group.warnings.len(), 1);
    // The identity names the instance that was read: equal to the
    // path's identity now, unequal after the writer replaces it.
    assert_eq!(identity, path_identity(&res));
    std::fs::write(&res, "{\"promise_unmet\": []}").unwrap();
    assert_ne!(identity, path_identity(&res));

    // A file whose every row is settled reports an empty fed list, so
    // the caller consumes it with nothing routed.
    let done_res = _root.path().join("done-result.json");
    std::fs::write(
        &done_res,
        serde_json::json!({"promise_unmet": [{"node_id": "n-1"}]}).to_string(),
    )
    .unwrap();
    let mut done_groups = BTreeMap::new();
    let (_, fed_done, dropped_done, _) =
        consume_file(&done_res, &w, &mut done_groups, ReconcileReader)
            .expect("readable result file");
    assert_eq!(dropped_done, 1);
    assert!(fed_done.is_empty());
    assert!(done_groups.is_empty());

    // A payload this reader cannot route and cannot settle stays on
    // disk: a future reader may understand the shape.
    let bad_res = _root.path().join("bad-result.json");
    std::fs::write(&bad_res, "{not json").unwrap();
    let mut bad_groups = BTreeMap::new();
    let bad = consume_file(&bad_res, &w, &mut bad_groups, ReconcileReader);
    assert!(bad.is_none());
}

/// The durable lane records: a `queued (durable)` receipt means the
/// bytes sit in the worker's queue and land at its next turn, so the
/// mail leg must return true and store every member fingerprint, or a
/// busy lead's unchanged set re-mails on every beat (the 2026-11-27
/// resend storm).
#[test]
fn durable_receipt_records_and_reads_delivered() {
    let _root = crate::paths::DeclaredRoot::declare("notice_durable_reach");
    let now = 1_700_000_000_i64;
    let mut durable_runner = |_argv: &[String], _cwd: &str| -> (i32, String, String) {
        (0, "queued (durable)".to_string(), String::new())
    };
    let warnings = vec![
        Warning {
            kind: "promise_unmet",
            node: Some("n-7".to_string()),
            cause: "last sweep held n-7 open on the promise gate: short one ship".to_string(),
        },
        Warning {
            kind: "promise_unmet",
            node: Some("n-8".to_string()),
            cause: "last sweep held n-8 open on the promise gate: short two ships".to_string(),
        },
    ];
    let group = OwnerGroup {
        owner: crate::owner_ladder::Owner {
            rung: crate::owner_ladder::Rung::NodeLead,
            scope: Some("scope-t".to_string()),
            holder: None,
            session: Some("sid-under-test".to_string()),
        },
        warnings: warnings.clone(),
    };
    let unsent = unsent_of(&group, &crate::signal::Snapshot::default(), now);
    assert_eq!(unsent.len(), 2);
    assert!(
        mail_owner("sid-under-test", &group, &unsent, now, &mut durable_runner),
        "a durable queue reads delivered"
    );

    // Every member key sits in the store, so the same set arriving on
    // a later pass (the fresh result file a sweep rewrites) routes
    // nothing: the once-per-set contract.
    let sent = read_sent();
    for w in &warnings {
        assert!(
            sent_recently_in(&sent, &warning_fingerprint(w), now),
            "missing key for {}",
            w.node.as_deref().unwrap_or("?")
        );
    }
    assert!(unsent_of(&group, &sent, now).is_empty());

    // A changed blocker text mints a key the store lacks: it rides.
    let mut changed = warnings.clone();
    let first = changed.first_mut().expect("two warnings");
    first.cause = "last sweep held n-7 open on the promise gate: short zero ships".to_string();
    let changed_unsent = unsent_of(
        &OwnerGroup {
            owner: group.owner.clone(),
            warnings: changed,
        },
        &sent,
        now,
    );
    assert_eq!(changed_unsent.len(), 1);
    assert_eq!(
        changed_unsent.first().and_then(|w| w.node.as_deref()),
        Some("n-7")
    );
}
