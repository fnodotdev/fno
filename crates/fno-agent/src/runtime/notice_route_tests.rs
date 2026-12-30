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
        if argv.get(1).is_some_and(|step| step == "mail") {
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
    // The filing door refuses a tag whose facet it does not know, so the
    // fold's own tag has to pass that door's check.
    assert_eq!(
        crate::backlog::tags::check(&failure_tag("advance_failed:boom")),
        Ok(())
    );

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

    // The doubling question carries a floor: a small count that doubles
    // stays silent. The probe rows collapse to the same key as the AC13
    // rows above (the digit vanishes), so k names the same key here.
    let prow = |age| row(age, "advance_failed", "substrate pane 7");
    let mut small = FoldState::default();
    small.keys.insert(
        k.clone(),
        KeyState {
            node: Some("fno-abcd".to_string()),
            created_at: Some(now - day),
            ..Default::default()
        },
    );
    let mut rows: Vec<FoldRow> = vec![prow(day + 100), prow(day + 200)];
    for i in 0..4 {
        rows.push(prow(100 + 50 * i as i64));
    }
    let actions = fold_pass(&rows, &mut small, now);
    assert!(
        actions
            .iter()
            .all(|a| !matches!(a, FoldAction::Question { .. })),
        "a 2 -> 4 doubling under the floor asks nothing: {actions:?}"
    );

    // A real ramp clears the floor: 40 fresh rows after 2 prior ask
    // once, and the question names the filed node.
    let mut grown = FoldState::default();
    grown.keys.insert(
        k.clone(),
        KeyState {
            node: Some("fno-abcd".to_string()),
            created_at: Some(now - day),
            last_question_ts: now - 2 * day,
            ..Default::default()
        },
    );
    let mut rows: Vec<FoldRow> = vec![prow(day + 100), prow(day + 200)];
    for i in 0..40 {
        rows.push(prow(100 + 10 * i as i64));
    }
    let actions = fold_pass(&rows, &mut grown, now);
    let asked: Vec<&str> = actions
        .iter()
        .filter_map(|a| match a {
            FoldAction::Question { node, .. } => Some(node.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(asked.as_slice(), ["fno-abcd"], "{actions:?}");

    // A done node does not age unclaimed: 3 fresh rows over 2 prior
    // with a 4-day-old created_at would satisfy the old aged arm and
    // ask; the done gate routes the recurrence through Reopen alone.
    let mut done_key = FoldState::default();
    done_key.keys.insert(
        k.clone(),
        KeyState {
            node: Some("fno-abcd".to_string()),
            created_at: Some(now - 4 * day),
            completed_at: Some(now - day),
            ..Default::default()
        },
    );
    let mut rows: Vec<FoldRow> = vec![prow(day + 100), prow(day + 200)];
    for i in 0..3 {
        rows.push(prow(100 + 10 * i as i64));
    }
    let actions = fold_pass(&rows, &mut done_key, now);
    assert!(
        matches!(
            actions.as_slice(),
            [FoldAction::Reopen { node, .. }] if node == "fno-abcd"
        ),
        "{actions:?}"
    );

    // refresh_from_rows follows the supersession chain: the key's node
    // retargets to the live successor and a done successor completes
    // the key, so an alert names a node that can act. The timestamp
    // builds from the epoch, never as a literal.
    let done_ts = chrono::DateTime::from_timestamp(now - day, 0)
        .unwrap()
        .to_rfc3339();
    let graph_rows = vec![
        serde_json::json!({"id": "x-old", "status": "superseded", "superseded_by": "x-mid"}),
        serde_json::json!({"id": "x-mid", "status": "superseded", "superseded_by": "x-new"}),
        serde_json::json!({"id": "x-new", "status": "done", "completed_at": done_ts}),
    ];
    let mut chained = FoldState::default();
    chained.keys.insert(
        k.clone(),
        KeyState {
            node: Some("x-old".to_string()),
            created_at: Some(now - 5 * day),
            ..Default::default()
        },
    );
    refresh_from_rows(&mut chained, &graph_rows, now);
    let ks = chained.keys.get(&k).unwrap();
    assert_eq!(ks.node.as_deref(), Some("x-new"));
    assert_eq!(ks.completed_at, Some(now - day));

    // A dangling successor stops the walk at the last resolvable row:
    // the cached node stands and the key stays open.
    let graph_rows = vec![serde_json::json!(
        {"id": "x-old", "status": "superseded", "superseded_by": "x-gone"}
    )];
    let mut dangling = FoldState::default();
    dangling.keys.insert(
        k.clone(),
        KeyState {
            node: Some("x-old".to_string()),
            created_at: Some(now - 5 * day),
            ..Default::default()
        },
    );
    refresh_from_rows(&mut dangling, &graph_rows, now);
    let ks = dangling.keys.get(&k).unwrap();
    assert_eq!(ks.node.as_deref(), Some("x-old"));
    assert_eq!(ks.completed_at, None);

    // A key that reached a done successor through supersession stays
    // silent on the small tail: 5 fresh rows reopen nothing, file
    // nothing, and ask nothing. The flag rides the retarget.
    let chain = vec![
        serde_json::json!({"id": "x-old", "status": "superseded", "superseded_by": "x-mid"}),
        serde_json::json!({"id": "x-mid", "status": "superseded", "superseded_by": "x-new"}),
        serde_json::json!({"id": "x-new", "status": "done", "completed_at": done_ts}),
    ];
    let mut tail = FoldState::default();
    tail.keys.insert(
        k.clone(),
        KeyState {
            node: Some("x-old".to_string()),
            created_at: Some(now - 5 * day),
            ..Default::default()
        },
    );
    refresh_from_rows(&mut tail, &chain, now);
    let mut rows: Vec<FoldRow> = Vec::new();
    for i in 0..5 {
        rows.push(prow(100 + 10 * i as i64));
    }
    let actions = fold_pass(&rows, &mut tail, now);
    assert!(
        actions.is_empty(),
        "a supersession-resolved done successor stays closed on a small tail: {actions:?}"
    );

    // The same retargeted key at the floor reopens the live successor
    // once, and names it.
    let mut ramp = FoldState::default();
    ramp.keys.insert(
        k.clone(),
        KeyState {
            node: Some("x-old".to_string()),
            created_at: Some(now - 5 * day),
            ..Default::default()
        },
    );
    refresh_from_rows(&mut ramp, &chain, now);
    let mut rows: Vec<FoldRow> = Vec::new();
    for i in 0..20 {
        rows.push(prow(100 + 10 * i as i64));
    }
    let actions = fold_pass(&rows, &mut ramp, now);
    assert!(
        matches!(
            actions.as_slice(),
            [FoldAction::Reopen { node, .. }] if node == "x-new"
        ),
        "20 fresh rows reopen the live successor once: {actions:?}"
    );

    // A ledger written before the flag carries no retargeted field and
    // still loads; the serde default reads false.
    let ledger = serde_json::json!({
        "keys": {
            "agent_send_failed:k": {
                "node": "x-old",
                "created_at": now - day,
                "completed_at": null,
                "last_encounter_ts": 0,
                "last_question_ts": 0
            }
        }
    });
    let loaded: FoldState = serde_json::from_value(ledger).unwrap();
    let ks = loaded.keys.get("agent_send_failed:k").unwrap();
    assert!(!ks.retargeted);
}

#[test]
fn held_node_refusal_rides_the_notice_and_dedupes_by_node_and_reason() {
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

    // The fingerprint folds the cause, so a changed refusal reason is
    // a new notice, never a swallowed repeat (the reviewer's P2).
    let reason_b = reason.replace("only 4 merged", "only 5 merged");
    let raw_b = serde_json::json!({
        "promise_unmet": [{"node_id": "ab-d327", "reason": reason_b}]
    })
    .to_string();
    let warnings_b = read_reconcile(&raw_b);
    let fingerprint_a = fingerprint_of(&warnings);
    let fingerprint_b = fingerprint_of(&warnings_b);
    assert_ne!(fingerprint_a, fingerprint_b);
    let fingerprint_again = fingerprint_of(&warnings);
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

/// A sweep run inside a linked worktree writes its result under that
/// worktree's `.fno/`. The pass must widen each root with the worktrees
/// that hold a result file, and skip the ones that hold none.
#[test]
fn worktree_root_result_files_join_the_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let with_result = dir.path().join("wt-result");
    let with_orphan = dir.path().join("wt-orphan");
    let bare = dir.path().join("wt-bare");
    for tree in [&with_result, &with_orphan, &bare] {
        std::fs::create_dir_all(tree.join(".fno")).unwrap();
    }
    std::fs::write(with_result.join(".fno/.reconcile-result.json"), "{}").unwrap();
    std::fs::write(with_orphan.join(".fno/.orphan-plans-result.json"), "{}").unwrap();
    let listed = vec![with_result.clone(), with_orphan.clone(), bare];
    let roots = with_worktrees(vec![root.clone()], |_| listed.clone());
    assert_eq!(roots, vec![root, with_result, with_orphan]);
}

/// Every space keeps its rows in `events.db` and has no `events.jsonl`. The
/// fold reads those rows from each space, and an idle store is not opened.
#[test]
fn the_fold_reads_space_stores_that_have_no_raw_file() {
    let root = crate::paths::DeclaredRoot::declare("notice_fold_store");
    let now = now_epoch();
    let stamp = |age: i64| {
        chrono::DateTime::from_timestamp(now - age, 0)
            .unwrap()
            .to_rfc3339()
    };
    let commit = |space: &str, row: Value| {
        let journal = root.path().join(space).join("events.jsonl");
        crate::event_store::append_envelope(&journal, &row.to_string(), None).unwrap();
        assert!(!journal.exists(), "the store is the only file");
        crate::event_store::store_path(&journal)
    };
    let failed = |age: i64, error: &str| {
        serde_json::json!({"ts": stamp(age), "type": "advance_failed", "source": "backlog",
            "data": {"node_id": "x-1", "error": error}})
    };
    commit("a", failed(60, "boom 1"));
    commit("a", failed(8 * NOTICE_OPEN_SECS, "older than the window"));
    commit(
        "b",
        serde_json::json!({"ts": stamp(30), "type": "agent_send_failed", "source": "daemon",
            "data": {"stage": "unknown-name", "name": "01a29e6c"}}),
    );
    let idle = commit("idle", failed(45, "never opened"));
    let long_ago =
        std::time::SystemTime::now() - std::time::Duration::from_secs(8 * NOTICE_OPEN_SECS as u64);
    let mut wal = idle.as_os_str().to_owned();
    wal.push("-wal");
    for file in [idle, PathBuf::from(wal)] {
        if file.exists() {
            let handle = std::fs::File::options().write(true).open(&file).unwrap();
            handle.set_modified(long_ago).unwrap();
        }
    }

    let read: Vec<(String, String, Option<String>)> = scan_rows(now)
        .into_iter()
        .map(|row| (row.etype, row.error, row.node))
        .collect();
    let row = |etype: &str, error: &str, node: Option<&str>| {
        (etype.to_string(), error.to_string(), node.map(String::from))
    };
    assert_eq!(
        read,
        [
            row("advance_failed", "boom 1", Some("x-1")),
            row("agent_send_failed", "unknown-name", None),
        ]
    );
}

/// Three sessions that saw one warning fold as a banner. Three sessions whose
/// producer printed nothing share a hash too, and they never do.
#[test]
fn a_silent_producer_is_not_a_repeated_banner() {
    let root = crate::paths::DeclaredRoot::declare("notice_banner_store");
    let journal = root.path().join("a").join("events.jsonl");
    for session in ["s-1", "s-2", "s-3"] {
        let manifest =
            [("loud", 103, "h-loud"), ("silent", 0, "h-empty")].map(|(id, bytes, hash)| {
                serde_json::json!({"source_id": id, "status": "observed", "bytes": bytes,
                    "content_hash": hash})
            });
        let snapshot =
            crate::context_run::build_snapshot(session, "claude", "startup", &manifest, &[])
                .unwrap();
        crate::event_store::append_envelope(&journal, &snapshot.to_string(), None).unwrap();
    }
    let ids = ["loud", "silent"].map(String::from).into();
    let banners = scan_banners(now_epoch() + 1, &ids);
    assert_eq!(banners.len(), 3);
    assert!(banners.iter().all(|row| row.error == "loud"));
}

/// One failure files one node. The scan an hour later sees the same rows, and
/// the ledger read back from disk turns them into an encounter. With the
/// ledger gone, the tag on the graph row still names the node.
#[test]
fn a_second_hourly_scan_files_no_duplicate() {
    let root = crate::paths::DeclaredRoot::declare("notice_fold_twice");
    let now = now_epoch();
    let journal = root.path().join("a").join("events.jsonl");
    for n in 0..3 {
        let ts = chrono::DateTime::from_timestamp(now - 60 - n, 0).unwrap();
        let row = serde_json::json!({"ts": ts.to_rfc3339(), "type": "agent_send_failed",
            "source": "daemon", "data": {"stage": "unknown-name"}});
        crate::event_store::append_envelope(&journal, &row.to_string(), None).unwrap();
    }
    let key = fold_key("agent_send_failed", "unknown-name");

    let mut state = load_fold_state();
    let first = fold_pass(&scan_rows(now), &mut state, now);
    assert!(
        matches!(first.as_slice(), [FoldAction::FileNode { key: filed, .. }] if *filed == key),
        "{first:?}"
    );
    state.filed(&key, "x-1", now);
    save_fold_state(&state);

    let later = now + FOLD_INTERVAL_S as i64;
    let second = fold_pass(&scan_rows(later), &mut load_fold_state(), later);
    assert!(
        matches!(second.as_slice(), [FoldAction::Encounter { node, .. }] if node == "x-1"),
        "{second:?}"
    );

    let rows = [
        serde_json::json!({"id": "x-0", "tags": ["audience:internal"]}),
        serde_json::json!({"id": "x-1", "tags": [failure_tag(&key)]}),
    ];
    assert_eq!(
        node_tagged(&rows, &failure_tag(&key)).as_deref(),
        Some("x-1")
    );
    assert_eq!(node_tagged(&rows, &failure_tag("other:key")), None);
}

#[test]
fn a_small_tail_past_the_successors_first_week_is_told_once() {
    let now = 1_700_000_000_i64;
    let day = NOTICE_OPEN_SECS;
    let key = fold_key("agent_send_failed", "unknown-name");
    let done_ts = |age: i64| {
        chrono::DateTime::from_timestamp(now - age, 0)
            .unwrap()
            .to_rfc3339()
    };
    let tail = |done_age: i64, dated: bool| {
        let head = if dated {
            serde_json::json!({"id": "x-new", "status": "done", "completed_at": done_ts(done_age)})
        } else {
            serde_json::json!({"id": "x-new", "status": "done"})
        };
        let rows = [
            serde_json::json!({"id": "x-old", "status": "superseded", "superseded_by": "x-new"}),
            head,
        ];
        let mut state = FoldState::default();
        state.keys.insert(
            key.clone(),
            KeyState {
                node: Some("x-old".to_string()),
                created_at: Some(now - 9 * day),
                ..Default::default()
            },
        );
        refresh_from_rows(&mut state, &rows, now);
        let seen: Vec<FoldRow> = (0..5)
            .map(|i| FoldRow {
                ts: now - 100 - i,
                etype: "agent_send_failed".to_string(),
                error: "unknown-name".to_string(),
                node: None,
            })
            .collect();
        (fold_pass(&seen, &mut state, now), state, seen)
    };

    // Inside the first week the small tail stays closed; past it the floor
    // lifts and the live successor reopens, so the tail is told once.
    assert!(tail(2 * day, true).0.is_empty());
    let (late, mut state, seen) = tail(8 * day, true);
    assert!(
        matches!(late.as_slice(), [FoldAction::Reopen { node, .. }] if node == "x-new"),
        "{late:?}"
    );

    // The reopen clears the date, so the tail is not told a second time.
    refresh_from_rows(
        &mut state,
        &[serde_json::json!({"id": "x-new", "status": "triage"})],
        now,
    );
    assert!(state.keys.get(&key).unwrap().completed_at.is_none());
    assert!(fold_pass(&seen, &mut state, now).is_empty());

    // A done head with no date is dated once and keeps that date.
    let (_, mut undated, _) = tail(0, false);
    let first = undated.keys.get(&key).unwrap().completed_at;
    refresh_from_rows(
        &mut undated,
        &[serde_json::json!({"id": "x-new", "status": "done"})],
        now + 8 * day,
    );
    assert_eq!(undated.keys.get(&key).unwrap().completed_at, first);

    // A retarget drops the old node's done date: the successor's own date
    // decides when the floor lifts.
    let (_, mut stale, _) = tail(2 * day, true);
    stale.keys.get_mut(&key).unwrap().node = Some("x-old".to_string());
    stale.keys.get_mut(&key).unwrap().completed_at = Some(now - 20 * day);
    let rows = [
        serde_json::json!({"id": "x-old", "status": "superseded", "superseded_by": "x-new"}),
        serde_json::json!({"id": "x-new", "status": "done", "completed_at": done_ts(2 * day)}),
    ];
    refresh_from_rows(&mut stale, &rows, now);
    assert_eq!(
        stale.keys.get(&key).unwrap().completed_at,
        Some(now - 2 * day)
    );
}

/// A wait-only promise warning is stored for the next prompt, a warning that
/// needs a move goes live, and neither repeats on the next pass.
#[test]
fn wait_only_promise_warning_is_stored() {
    let root = crate::paths::DeclaredRoot::declare("notice_wait_only");
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", &root.path().to_string_lossy());
    std::fs::create_dir_all(root.path().join("agents")).unwrap();
    crate::registry_store::seed_raw(
        &root.path().join("agents/registry.json"),
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [{
                "name": "lead-a", "status": "live", "role_scope": "fno", "role_level": 1,
                "cwd": "/repo", "harness": "claude", "harness_session_id": "sess-lead",
                "log_path": "/tmp/lead-a.log", "created_at": "2026-09-25T12:00:00Z",
            }],
        })
        .to_string(),
    );
    let raw = serde_json::json!({
        "promise_unmet": [
            {"node_id": "n-1", "reason": "Refused: n-1 is split across 2 PRs; still unmerged: #548."},
            {"node_id": "n-2", "reason": "Refused: n-2 close_probe failed."}
        ]
    });
    let groups = || {
        let mut out = BTreeMap::new();
        out.insert(
            "g".to_string(),
            OwnerGroup {
                owner: crate::owner_ladder::Owner {
                    rung: crate::owner_ladder::Rung::NodeLead,
                    scope: Some("fno".to_string()),
                    holder: None,
                    session: Some("sess-lead".to_string()),
                },
                warnings: read_reconcile(&raw.to_string()),
            },
        );
        out
    };
    let live = std::cell::RefCell::new(Vec::<String>::new());
    let mut runner: crate::burn_watch::Runner = &mut |argv: &[String], _cwd: &str| {
        live.borrow_mut().push(argv.join(" "));
        (0, "msg-1 accepted-new-turn".to_string(), String::new())
    };
    let now = 1_796_000_000_i64;
    let mut detail = Vec::new();
    route_groups(groups(), now, &mut detail, &read_sent(), &mut runner);
    assert_eq!(live.borrow().len(), 1);
    assert!(live
        .borrow()
        .iter()
        .all(|call| call.contains("close_probe")));
    let bus = std::fs::read_to_string(crate::mail_paths::bus_log_path(root.path())).unwrap();
    assert_eq!(bus.lines().count(), 1);
    assert!(bus.contains("still unmerged") && bus.contains("\"routine\":true"));
    assert!(!bus.contains("close_probe"));

    route_groups(groups(), now + 20, &mut detail, &read_sent(), &mut runner);
    assert_eq!(live.borrow().len(), 1);
    let again = std::fs::read_to_string(crate::mail_paths::bus_log_path(root.path())).unwrap();
    assert_eq!(again.lines().count(), 1);
}
