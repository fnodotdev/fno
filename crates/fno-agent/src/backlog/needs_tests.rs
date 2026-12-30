use super::*;

// A promise-intent loop_check (the review-wedge case). Non-wedge tests care
// about the other fields, so a promise intent is the convenient default.
fn loop_check(
    ts: &str,
    session: &str,
    decision: &str,
    ci: &str,
    pr_state: &str,
    reviewed: bool,
    fires: u64,
) -> String {
    loop_check_i(
        ts, session, decision, "promise", ci, pr_state, reviewed, fires,
    )
}

#[allow(clippy::too_many_arguments)]
fn loop_check_i(
    ts: &str,
    session: &str,
    decision: &str,
    intent: &str,
    ci: &str,
    pr_state: &str,
    reviewed: bool,
    fires: u64,
) -> String {
    format!(
        r#"{{"ts":"{ts}","type":"loop_check","source":"hook","data":{{"session_id":"{session}","decision":"{decision}","intent":"{intent}","ci":"{ci}","pr_state":"{pr_state}","reviewed":{reviewed},"fires":{fires}}}}}"#
    )
}

// The whole default window: since=0 lets every fixture ts through.
const ALL: u64 = 0;

#[test]
fn ac1_windowed_event_read_matches_full_fold_and_keeps_unparsed_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("repo/events.jsonl");
    std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
    let now = chrono::Utc::now().timestamp();
    let since = (now - DEFAULT_WINDOW_SECS as i64) as u64;
    let recent = crate::spawn::provider_cap::epoch_to_rfc3339(now - 60);
    let old = crate::spawn::provider_cap::epoch_to_rfc3339(now - (2 * DEFAULT_WINDOW_SECS) as i64);
    let rows = [
        serde_json::json!({"ts": recent, "type":"loop_check", "source":"test", "data":{"session_id":"recent","decision":"block","intent":"promise","ci":"SUCCESS","pr_state":"OPEN","reviewed":false,"fires":5}}),
        serde_json::json!({"ts": old, "type":"loop_check", "source":"test", "data":{"session_id":"old","decision":"block","intent":"promise","ci":"SUCCESS","pr_state":"OPEN","reviewed":false,"fires":5}}),
        serde_json::json!({"ts":"not-a-timestamp", "type":"loop_check", "source":"test", "data":{"session_id":"unparsed","decision":"block","intent":"promise","ci":"SUCCESS","pr_state":"OPEN","reviewed":false,"fires":5}}),
        serde_json::json!({"ts": old, "type":"operator_question", "source":"test", "data":{"question_id":"old-question","question":"still open","ask":"choose","node":"x-old"}}),
    ];
    let legacy_rows = rows.map(|row| row.to_string()).join("\n");
    std::fs::write(&journal, format!("{legacy_rows}\n")).unwrap();

    let full = crate::loopcheck::event_lines(&journal).unwrap().join("\n");
    let windowed = super::needs_event_lines(&journal, since).unwrap();
    let expected = super::fold(&full, &[], since, 0);
    let actual = super::fold(&windowed, &[], since, 0);
    assert_eq!(actual, expected);
    assert!(actual.iter().any(|item| item.session_id == "unparsed"));
    assert!(actual.iter().any(|item| item.session_id == "old-question"));
    assert!(!actual.iter().any(|item| item.session_id == "old"));

    let home = AgentsHome::at(tmp.path().join("agents"));
    let collected = super::collect_needs_items(
        &home,
        std::slice::from_ref(&journal),
        &tmp.path().join("runs.jsonl"),
        since,
        0,
        tmp.path(),
    );
    assert!(collected.iter().any(|item| item.session_id == "unparsed"));
    assert!(collected
        .iter()
        .any(|item| item.session_id == "old-question"));
    assert!(!collected.iter().any(|item| item.session_id == "old"));
}

#[test]
fn green_open_unreviewed_block_is_review_wedged() {
    let events = loop_check(
        "2026-07-03T02:00:00Z",
        "s",
        "block",
        "SUCCESS",
        "OPEN",
        false,
        5,
    );
    let items = fold(&events, &[], ALL, DEFAULT_FIRES_FLOOR);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, "review_wedged");
    assert_eq!(items[0].session_id, "s");
    assert!(items[0].evidence.contains("5 checks"));
}

/// A registry home with `rows` claude rows, each with a resolvable handle.
fn refused_home(tag: &str, rows: usize) -> AgentsHome {
    use std::sync::atomic::{AtomicU32, Ordering};
    static C: AtomicU32 = AtomicU32::new(0);
    let n = C.fetch_add(1, Ordering::Relaxed);
    let root = std::path::PathBuf::from(format!("/tmp/fnoneeds{tag}{}_{n}", std::process::id()));
    let home = AgentsHome::at(&root);
    home.ensure_root().unwrap();
    // Written as JSON rather than a struct literal: `RegistryEntry` has 30
    // optional fields with serde defaults and none of them matter here.
    let entries: Vec<serde_json::Value> = (0..rows)
        .map(|i| {
            serde_json::json!({
                "name": format!("worker-{i:02}"),
                "short_id": format!("{i:02}aaaaaa"),
                "harness": "claude",
                "harness_session_id": format!("sid-{i:02}"),
                "cwd": "/tmp",
                "project_root": "/tmp",
                "status": "live",
                "created_at": "2026-08-19T00:00:00Z",
            })
        })
        .collect();
    std::fs::write(
        home.registry_json(),
        serde_json::to_string(&serde_json::json!({
            "schema_version": 6,
            "agents": entries,
        }))
        .unwrap(),
    )
    .unwrap();
    home
}

fn refused_probe(model: &str) -> crate::truth_probe::TruthProbe {
    crate::truth_probe::TruthProbe {
        state: "working".into(),
        reachability: Some("reachable".into()),
        basis: Some("transcript".into()),
        last_activity_age_s: Some(1.0),
        last_activity_basis: None,
        last_event_at: None,
        last_message: None,
        observed_model: serde_json::json!({"kind": "observed", "model": model}),
        provider_refusal: None,
        harness_title: None,
    }
}

#[test]
fn refused_leg_pays_exactly_one_batch_call_regardless_of_roster_size() {
    // this leg used to spawn one Python interpreter per registry
    // row on every `fno agent fleet needs`. One batch, one process, 24 rows.
    let home = refused_home("batchonce", 24);
    let calls = std::cell::RefCell::new(Vec::new());

    let items = refused_worker_items_with(&home, |handles: &[String]| {
        calls.borrow_mut().push(handles.to_vec());
        handles
            .iter()
            .map(|h| (h.clone(), refused_probe("gpt-5.6-luna")))
            .collect()
    });

    let calls = calls.into_inner();
    assert_eq!(calls.len(), 1, "one registry read, one probe process");
    assert_eq!(calls[0].len(), 24, "every row rides that one batch");
    assert_eq!(items.len(), 24, "and every row is still classified");
    assert!(items[0].title.as_ref().unwrap().contains("gpt-5.6-luna"));
    std::fs::remove_dir_all(home.root()).ok();
}

// --- operator_question (x-bbbb: NeedKind::Decision producer) --------------

#[test]
fn question_index_is_a_default_source_and_ask_is_folded_as_evidence() {
    let _root = crate::paths::DeclaredRoot::declare("question_index_is_a_default_");
    let tmp = tempfile::tempdir().unwrap();
    let state_dir = tmp.path().join(".fno");
    let home = AgentsHome::at(state_dir.join("agents"));
    std::fs::create_dir_all(&state_dir).unwrap();
    let index = state_dir.join("questions.jsonl");
    std::fs::write(
            &index,
            r#"{"ts":"2026-07-03T02:00:00Z","type":"operator_question","source":"target","data":{"question_id":"q-index-only","question":"long context","ask":"pick alpha or beta"}}
"#,
        )
        .unwrap();

    let (sources, _) = default_sources(&home, tmp.path());
    let events = sources
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect::<Vec<_>>()
        .join("\n");
    let items = fold(&events, &[], ALL, DEFAULT_FIRES_FLOOR);

    assert!(
        sources.contains(&index),
        "the machine-wide question index is read"
    );
    assert_eq!(items.len(), 1, "the index-only row reaches the needs fold");
    assert_eq!(items[0].session_id, "q-index-only");
    assert_eq!(items[0].evidence, "pick alpha or beta");
}

// --- held fold --------------------------------------------------

fn operator_question_blocked(ts: &str, qid: &str, question: &str, blocks: &[&str]) -> String {
    let blocks = blocks
        .iter()
        .map(|b| format!("\"{b}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"{{"ts":"{ts}","type":"operator_question","source":"target","data":{{"question_id":"{qid}","question":"{question}","blocks":[{blocks}]}}}}"#
    )
}

fn fold_facts(
    statuses: &[(&str, &str)],
    merged: &[(&str, u64)],
) -> crate::question_sweep::RungFacts {
    let mut merged_prs: std::collections::BTreeMap<String, Vec<u64>> = Default::default();
    for (n, p) in merged {
        merged_prs.entry(n.to_string()).or_default().push(*p);
    }
    // The asker's checkout and every node sit in one repo.
    let repo = "github.com/o/r".to_string();
    crate::question_sweep::RungFacts {
        statuses: statuses
            .iter()
            .map(|(n, s)| (n.to_string(), s.to_string()))
            .collect(),
        merged_prs,
        merged_repos: merged
            .iter()
            .map(|(n, p)| (n.to_string(), vec![(*p, repo.clone())]))
            .collect(),
        pr_repos: statuses
            .iter()
            .map(|(n, _)| (n.to_string(), vec![repo.clone()]))
            .collect(),
        repos: [("/repo".to_string(), repo.clone())].into(),
        ..Default::default()
    }
}

#[test]
fn a_done_node_holds_a_question_until_the_pr_it_names_reads_closed() {
    // The two real spellings: the PR only in the text, and only in the
    // subject. An unread PR holds the row and moves nothing.
    for (text, subject) in [
        ("Close PR 3212 (x-gone)?", ""),
        ("Land or close it?", r#","subject":"pr-3212-land-or-close"#),
    ] {
        let subject = if subject.is_empty() {
            String::new()
        } else {
            format!(r#"{subject}""#)
        };
        let raw = format!(
            r#"{{"ts":"2026-10-19T17:08:01Z","type":"operator_question","source":"target","data":{{"question_id":"q-pr","question":"{text}","cwd":"/repo","node":"x-gone"{subject}}}}}"#
        );
        let mut facts = fold_facts(&[("x-gone", "done")], &[]);
        let key = ("/repo".to_string(), 3212);
        assert!(settled_questions(&raw, &facts).is_empty(), "{raw}");
        assert!(questions_for_the_lead(&raw, &facts, &[]).is_empty());
        assert!(prs_to_read(&raw, &facts).contains(&key));

        facts.pr_open.insert(key.clone(), true);
        assert!(settled_questions(&raw, &facts).is_empty(), "{raw}");
        let held = questions_for_the_lead(&raw, &facts, &[]);
        assert_eq!(held.len(), 1);
        assert_eq!((held[0].node.as_str(), held[0].pr), ("x-gone", 3212));

        facts.pr_open.insert(key, false);
        assert_eq!(
            settled_questions(&raw, &facts),
            vec![("q-pr".to_string(), "node-closed: x-gone done".to_string())]
        );
    }
    // The same number merged in another repo is not this node's PR.
    let raw = r#"{"ts":"t","type":"operator_question","source":"target","data":{"question_id":"q-far","question":"Close PR 3212?","cwd":"/repo","node":"x-gone"}}"#;
    let mut facts = fold_facts(&[("x-gone", "done")], &[]);
    facts.pr_open.insert(("/repo".to_string(), 3212), false);
    facts
        .pr_repos
        .insert("x-gone".into(), vec!["github.com/o/other".into()]);
    assert!(settled_questions(raw, &facts).is_empty());

    // A bare `#99` in prose names no PR, so it reads nothing and holds nothing.
    let raw = r#"{"ts":"t","type":"operator_question","source":"target","data":{"question_id":"q-opt","question":"Take option #99?","cwd":"/repo","node":"x-gone"}}"#;
    let facts = fold_facts(&[("x-gone", "done")], &[]);
    assert!(prs_to_read(raw, &facts).is_empty());
    assert_eq!(settled_questions(raw, &facts).len(), 1);
}

#[test]
fn a_classed_ask_on_the_user_board_outlives_its_closed_node() {
    let ask = |extra: &str| {
        format!(
            r#"{{"ts":"2026-11-13T18:18:56Z","type":"operator_question","source":"target","data":{{"question_id":"q-rel","question":"Approve the publish?","cwd":"/repo","node":"x-rel","class":"public-surface"{extra}}}}}"#
        )
    };
    let facts = fold_facts(&[("x-rel", "done")], &[]);
    // No rung yet reads the user's board: the node closing is no answer.
    assert!(settled_questions(&ask(""), &facts).is_empty());
    assert_eq!(stale_user_asks(&ask(""), &facts).len(), 1);
    // A lead holds the row on its rung, so the node closing still settles it.
    let lead = ask(r#","rung":{"level":"lead"}"#);
    assert_eq!(settled_questions(&lead, &facts).len(), 1);
    assert!(stale_user_asks(&lead, &facts).is_empty());

    let raw = r#"{"ts":"t","type":"operator_question","source":"target","data":{"question_id":"q-park","node":"x-park","question":"Waiting on PR 99","subject":"blocker:park-worker","class":"gate-override"}}"#;
    let done = fold_facts(&[("x-park", "done")], &[("x-park", 1534)]);
    assert_eq!(
        settled_questions(raw, &done),
        vec![(
            "q-park".into(),
            "node-closed: x-park done (PR 1534 merged)".into()
        )]
    );
    assert!(stale_user_asks(raw, &done).is_empty());
    assert!(prs_to_read(raw, &done).is_empty());
    let replaced = fold_facts(&[("x-park", "superseded")], &[]);
    assert_eq!(
        settled_questions(raw, &replaced),
        vec![("q-park".into(), "node-closed: x-park superseded".into())]
    );
    for status in ["in_review", "deferred"] {
        let active = fold_facts(&[("x-park", status)], &[("x-park", 1534)]);
        assert!(settled_questions(raw, &active).is_empty());
    }
    let choice = r#"{"ts":"t","type":"operator_question","source":"target","data":{"question_id":"q-choice","node":"x-park","question":"Proceed?","subject":"blocker:park-worker","class":"gate-override","options":["yes"]}}"#;
    let user = r#"{"ts":"t","type":"operator_question","source":"target","data":{"question_id":"q-user","node":"x-park","question":"Proceed?","why_user":"a product or taste call"}}"#;
    assert!(settled_questions(choice, &done).is_empty());
    assert!(settled_questions(user, &done).is_empty());
}

#[test]
fn sweep_closes_only_terminal_rungs() {
    let raw = operator_question_blocked("2026-07-03T02:00:00Z", "q-hold", "pick", &["x-bbbb"]);
    let mk = |status: &str| settled_questions(&raw, &fold_facts(&[("x-bbbb", status)], &[]));
    assert_eq!(
        mk("done"),
        vec![("q-hold".to_string(), "node-closed: x-bbbb done".to_string())]
    );
    assert_eq!(
        mk("superseded"),
        vec![(
            "q-hold".to_string(),
            "node-closed: x-bbbb superseded".to_string()
        )]
    );
    assert!(mk("in_progress").is_empty());
    assert!(mk("blocked").is_empty());
}

#[test]
fn a_probe_done_reading_settles_the_ask_and_a_done_baseline_does_not() {
    // The probe read the very action the ask waited on, so it settles
    // even a user-class ask; a done baseline (done before the ask) and
    // an unread state never close.
    let raw = r#"{"ts":"t","type":"operator_question","source":"target","data":{"question_id":"q-probe","question":"Approve release run 123456789?","cwd":"/repo","node":"x-open","why_user":"irreversible"}}"#;
    let mut facts = fold_facts(&[], &[]);
    use crate::question_probe::ProbeState::{Done, Unread, Waiting};
    let reading = |baseline, state| crate::question_probe::ProbeReading {
        kind: "run".to_string(),
        target: "123456789".to_string(),
        baseline,
        state,
        evidence: "completed success".to_string(),
        checked_at: 1,
    };
    facts
        .probes
        .insert("q-probe".to_string(), reading(Waiting, Done));
    assert_eq!(
        settled_questions(raw, &facts),
        vec![(
            "q-probe".to_string(),
            "probe-done: run 123456789 completed success".to_string()
        )]
    );
    // Done before the first check: the ask was about something else.
    facts
        .probes
        .insert("q-probe".to_string(), reading(Done, Done));
    assert!(settled_questions(raw, &facts).is_empty());
    // A failed read never closes.
    facts
        .probes
        .insert("q-probe".to_string(), reading(Waiting, Unread));
    assert!(settled_questions(raw, &facts).is_empty());
}

#[test]
fn a_question_blocking_two_nodes_stays_open_until_both_read_terminal() {
    // A question blocking two nodes closed on the first done node
    // while the other still blocked on the answer. Every node in the
    // set reads a terminal rung before the ask settles.
    let raw = operator_question_blocked(
        "2026-11-08T07:50:00Z",
        "q-two",
        "pick a lane",
        &["x-still", "x-done"],
    );
    let partial = fold_facts(&[("x-still", "blocked"), ("x-done", "done")], &[]);
    assert!(settled_questions(&raw, &partial).is_empty());
    assert!(prs_to_read(&raw, &partial).is_empty());
    assert!(questions_for_the_lead(&raw, &partial, &[]).is_empty());

    let both = fold_facts(&[("x-still", "done"), ("x-done", "done")], &[]);
    assert_eq!(
        settled_questions(&raw, &both),
        vec![(
            "q-two".to_string(),
            "node-closed: x-still done, x-done done".to_string()
        )]
    );
}

#[test]
fn a_user_class_ask_outlives_its_filing_node() {
    // The relay go/no-go shape: the row names its filer in `node`,
    // carries no blocks list, and the class is the user's. The filer
    // merging is the campaign finishing, not the question answered,
    // so the sweep neither closes it nor spends a REST read on PRs
    // it names.
    let raw = r#"{"ts":"2026-11-09T06:50:31Z","type":"operator_question","source":"target","data":{"question_id":"q-relay","question":"Turn the relay on for your workers? See PR 415.","cwd":"/repo","node":"x-filer","class":"money-security","why_user":"money-security","subject":"relay go/no-go"}}"#;
    let facts = fold_facts(&[("x-filer", "done")], &[]);
    assert!(settled_questions(raw, &facts).is_empty());
    assert!(prs_to_read(raw, &facts).is_empty());
    assert!(questions_for_the_lead(raw, &facts, &[]).is_empty());
}

#[test]
fn the_stored_class_alone_holds_the_ask_off_the_sweep() {
    // The intake validates the class field; the why_user prose may
    // carry no keyword. The judge holds on the stored class, so the
    // sweep reads the same field before it ever keyword-scans.
    let raw = r#"{"ts":"2026-11-09T07:00:00Z","type":"operator_question","source":"target","data":{"question_id":"q-look","question":"Does the page read well?","node":"x-filer","class":"taste","why_user":"whether the page reads well is the user's call"}}"#;
    let facts = fold_facts(&[("x-filer", "done")], &[]);
    assert!(settled_questions(raw, &facts).is_empty());
}

#[test]
fn a_node_named_twice_closes_with_one_mention() {
    // A row can name one node in both the node field and blocks; the
    // set reads each node once, so the close reason mentions it once.
    let raw = r#"{"ts":"2026-11-08T08:00:00Z","type":"operator_question","source":"target","data":{"question_id":"q-dup","question":"pick","node":"x-done","blocks":["x-done","x-b"]}}"#;
    let facts = fold_facts(&[("x-done", "done"), ("x-b", "done")], &[]);
    assert_eq!(
        settled_questions(raw, &facts),
        vec![(
            "q-dup".to_string(),
            "node-closed: x-done done, x-b done".to_string()
        )]
    );
}

#[test]
fn a_newer_head_supersedes_the_older_open_question_in_its_family() {
    // One open question per head family: the older ask closes
    // superseded when a newer ask re-asks the family at a different
    // head. The same family on another node is its own family, a
    // prefix of the same sha is the same head (no supersede), and a
    // non-head subject never supersedes.
    let mk = |qid: &str, hh: &str, subject: &str, node: &str| {
        format!(
            r#"{{"ts":"2026-07-03T{hh}:00:00Z","type":"operator_question","source":"target","data":{{"question_id":"{qid}","question":"does the paint look right?","node":"{node}","blocks":["{node}"],"subject":"{subject}"}}}}"#
        )
    };
    let raw = [
        mk("q-old", "02", "visual approval PR 7 at 1111111a", "x-aaaa"),
        mk("q-new", "05", "visual approval PR 7 at 2222222b", "x-aaaa"),
    ]
    .join("\n");
    let settled = settled_questions(&raw, &fold_facts(&[("x-aaaa", "in_progress")], &[]));
    assert_eq!(
        settled,
        vec![(
            "q-old".to_string(),
            "superseded: q-new re-asks at head 2222222b".to_string()
        )]
    );
    // The same family on two nodes: neither closes.
    let raw = [
        mk("q-a", "02", "visual approval PR 7 at 1111111a", "x-aaaa"),
        mk("q-b", "05", "visual approval PR 7 at 2222222b", "x-bbbb"),
    ]
    .join("\n");
    assert!(settled_questions(
        &raw,
        &fold_facts(&[("x-aaaa", "in_progress"), ("x-bbbb", "in_progress")], &[])
    )
    .is_empty());
    // A prefix of the same sha is the same head: no supersede.
    let raw = [
        mk("q-old", "02", "visual approval PR 7 at 1111111a", "x-aaaa"),
        mk("q-new", "05", "visual approval PR 7 at 1111111", "x-aaaa"),
    ]
    .join("\n");
    assert!(settled_questions(&raw, &fold_facts(&[("x-aaaa", "in_progress")], &[])).is_empty());
    // A subject whose last token is not a sha never supersedes.
    let raw = [
        mk("q-old", "02", "visual approval PR 7 at 1111111a", "x-aaaa"),
        mk("q-new", "05", "approve the rules", "x-aaaa"),
    ]
    .join("\n");
    assert!(settled_questions(&raw, &fold_facts(&[("x-aaaa", "in_progress")], &[])).is_empty());
    // head_scoped's shape: the split spellings, the hex gate, and the
    // no-family guard.
    assert_eq!(
        crate::question_sweep::head_scoped("visual approval PR 7 at 05ea5bcc"),
        Some(("visual approval PR 7 at", "05ea5bcc"))
    );
    assert_eq!(
        crate::question_sweep::head_scoped("merge-grant:footnote#3354@d2ad514dabc"),
        Some(("merge-grant:footnote#3354", "d2ad514dabc"))
    );
    assert_eq!(crate::question_sweep::head_scoped("lead-hold-cap"), None);
    assert_eq!(
        crate::question_sweep::head_scoped("visual approval PR 12 at defaced"),
        None
    );
    assert_eq!(crate::question_sweep::head_scoped("@abcdef1"), None);
}

// --- carveout_age_item ------------------------------------------------

// --- stale_claim_item ---------------------------------------------------

/// An open question row in the space journal, and the args for a mux
/// option answer against it. The [`DeclaredRoot`] guard rides the return
/// so the fixture outlives setup: dropping it restores the env and
/// deletes the root.
fn door_setup(tag: &str) -> (tempfile::TempDir, crate::paths::DeclaredRoot, NeedsArgs) {
    door_setup_in(crate::paths::DeclaredRoot::declare(tag))
}

fn door_setup_in(
    root: crate::paths::DeclaredRoot,
) -> (tempfile::TempDir, crate::paths::DeclaredRoot, NeedsArgs) {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("repo");
    let space = crate::paths::space_dir(&cwd).join("events.jsonl");
    std::fs::create_dir_all(crate::paths::space_dir(&cwd)).unwrap();
    let ask = serde_json::json!({
        "ts": "2026-09-26T05:00:00Z", "type": "operator_question", "source": "test",
        "data": {
            "question_id": "q-door", "question": "pick one", "ask": "pick one",
            "session_id": "s1", "cwd": "/repo/fno", "asker": "w1", "node": "x-1",
            "options": ["a", "b"]
        }
    });
    crate::event_store::append_envelope(&space, &ask.to_string(), None).unwrap();
    let args = NeedsArgs {
        since_epoch: None,
        fires_floor: 0,
        json: false,
        items: false,
        clear_settled: false,
        answer: Some("q-door".to_string()),
        option: Some(2),
        words: None,
        done: false,
        delegate: false,
        archive: vec![],
        sink: Some("mux".to_string()),
        email: None,
        device: None,
        events_override: vec![],
    };
    (dir, root, args)
}

#[test]
fn a_paired_device_answer_lands_trusted_and_stamps_the_device() {
    #[derive(serde::Deserialize)]
    struct Envelope<T> {
        data: T,
    }
    #[derive(serde::Deserialize)]
    struct Answer {
        item_id: String,
        sink: String,
        device: String,
        option: u32,
        authority: String,
        superseded: bool,
    }
    let env = crate::law_match::scope_tests::DoorEnv::new();
    let root = crate::paths::DeclaredRoot::declare_held("needs_remote_answer_");
    let (dir, _root, mut args) = door_setup_in(root);
    let cwd = dir.path().join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    let home = crate::paths::AgentsHome::from_env();
    args.sink = Some("remote".into());
    let question = serde_json::json!({"ts":"2026-12-22T00:00:00Z","type":"operator_question","source":"test","data":{"question_id":"q-door","question":"pick one","ask":"pick one","cwd":cwd,"asker":"w1","options":[{"n":1,"text":"a"},{"n":2,"text":"b"}]}});
    crate::event_store::append_envelope(
        &crate::provider_cap::questions_path(&home),
        &question.to_string(),
        None,
    )
    .unwrap();
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    args.device = Some("paired-phone".into());
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 0);
    let raw = crate::event_store::journal_text(
        &crate::provider_cap::questions_path(&home),
        &["attention_answer"],
    );
    let rows: Vec<Envelope<Answer>> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let row = rows
        .iter()
        .find(|row| row.data.item_id == "q-door")
        .unwrap();
    assert_eq!(row.data.sink, "remote");
    assert_eq!(row.data.device, "paired-phone");
    assert_eq!(row.data.option, 2);
    assert_eq!(row.data.authority, "sink");
    assert_eq!(
        trusted_answers(env.0.path()),
        [("q-door".to_string(), "b".to_string())]
    );
    args.option = Some(1);
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 0);
    let raw = crate::event_store::journal_text(
        &crate::provider_cap::questions_path(&home),
        &["attention_answer"],
    );
    let rows: Vec<Envelope<Answer>> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.iter().filter(|row| !row.data.superseded).count(), 1);
    assert!(rows
        .iter()
        .any(|row| row.data.superseded && row.data.option == 1));
}

/// The question and the text of each answer in the trust store.
fn trusted_answers(home: &std::path::Path) -> Vec<(String, String)> {
    let Ok(store) = rusqlite::Connection::open(home.join("trust/trust.db")) else {
        return Vec::new();
    };
    let mut statement = store
        .prepare(
            "SELECT json_extract(envelope, '$.data.question_id'),
                    json_extract(envelope, '$.data.decision') FROM rulings",
        )
        .unwrap();
    let answers = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    answers
}

/// A phone holds `answer`, not the right to merge. The same three answers on
/// the board grant, retract and supersede.
#[test]
fn a_paired_device_answer_grants_retracts_and_supersedes_nothing() {
    use crate::question_clear::Caveat;
    const GRANT: &str = "merge-grant:footnote#2739@a29b38c37b18e737eaf850e8765920498287cabf";
    for (sink, device) in [("remote", Some("phone")), ("mux", None)] {
        let env = crate::law_match::scope_tests::DoorEnv::new();
        let root = crate::paths::DeclaredRoot::declare_held("needs_device_power_");
        let (dir, _root, mut args) = door_setup_in(root);
        let cwd = dir.path().join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let home = crate::paths::AgentsHome::from_env();
        let index = crate::provider_cap::questions_path(&home);
        let graph = crate::graph_get::default_graph_path();
        let store = crate::backlog::api::Store::new(&graph);
        for (id, subject, text) in [
            (
                "d-aaaa1111",
                GRANT,
                "Cargo release builds run weekly on the shared linux builder with signed artifacts and pinned toolchains",
            ),
            ("d-bbbb2222", "labels", "Every chart names its unit"),
        ] {
            let law = serde_json::json!({"ts":"2026-12-01T00:00:00Z","type":"operator_decision","source":"target","data":{"decision_id":id,"subject":subject,"decision":text,"decided_by":"operator","authority_source":"operator"}});
            crate::backlog::api::decision_record(&store, law).unwrap();
        }
        args.sink = Some(sink.into());
        args.device = device.map(str::to_string);
        args.option = Some(1);
        let board = device.is_none();
        let caveat = (!board).then_some(Caveat::NeedsBoard);
        // The asker types the node, so a grant subject there grants nothing
        // to a device either.
        for (id, extra, text, caveat) in [
            (
                "q-near",
                serde_json::json!({"node": GRANT}),
                "Cargo release builds run nightly on the shared linux builder with signed artifacts and pinned toolchains",
                None,
            ),
            (
                "q-merge",
                serde_json::json!({"subject": GRANT}),
                "Merge it now",
                caveat,
            ),
            (
                "q-retract",
                serde_json::json!({"subject": "law-retract:d-bbbb2222"}),
                "Retract it",
                caveat,
            ),
        ] {
            let mut data = serde_json::json!({"question_id":id,"question":"pick one","ask":"pick one","cwd":cwd,"asker":"w1","options":[{"n":1,"text":text},{"n":2,"text":"Hold"}]});
            data.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let row = serde_json::json!({"ts":"2026-12-22T00:00:00Z","type":"operator_question","source":"test","data":data});
            crate::event_store::append_envelope(&index, &row.to_string(), None).unwrap();
            assert_eq!(run_answer(&home, &cwd, &args, id), 0);

            // The daemon replays the answer row to close the question.
            let result = crate::question_clear::run_clear(&crate::question_clear::ClearRequest {
                ids: vec![id.into()],
                answer: Some(text.into()),
                cap: crate::question_intake::QUESTION_CAP,
                provenance: serde_json::json!({"decided_by": "operator", "authority_source": "operator"}),
                closed_by: None,
                closed_via_succession: None,
                ground: None,
                caller: Some(crate::question_clear::ClearCaller::default()),
                home: Some(home.clone()),
                proven: false,
                journal_path: crate::paths::events_path(&cwd),
                index_path: index.clone(),
                decisions_path: crate::decision_index::default_state_path("decisions.jsonl"),
                graph: graph.clone(),
                repo_root: cwd.clone(),
            });

            assert_eq!(result.closed.len(), 1, "{sink} {id}: {:?}", result.lines);
            let told = result.deliveries.first().expect("the asker is told");
            assert_eq!(told.caveat, caveat, "{sink} {id}: {:?}", result.lines);
        }

        let (rows, _) = crate::law_match::all_decision_rows().unwrap();
        let has = |at: &str, want: &str| {
            rows.iter()
                .any(|row| row.pointer(at).and_then(|v| v.as_str()) == Some(want))
        };
        // The near law sits at the answer's own subject: an answer
        // supersedes only a ruling there.
        let answered = rows.iter().any(|row| {
            row.pointer("/subject").and_then(|v| v.as_str()) == Some(GRANT)
                && row.pointer("/decision_id").and_then(|v| v.as_str()) != Some("d-aaaa1111")
        });
        assert_eq!(answered, board, "{sink}: {rows:?}");
        assert_eq!(
            has("/target_decision_id", "d-bbbb2222"),
            board,
            "{sink}: {rows:?}"
        );
        assert_eq!(has("/supersedes", "d-aaaa1111"), board, "{sink}: {rows:?}");
        assert_eq!(trusted_answers(env.0.path()).len(), 3, "{sink}");
    }
}

/// The board proves the user and the command page does not. A process that
/// may not write `trust/` cannot answer as the board.
#[cfg(unix)]
#[test]
fn the_board_lands_trusted_and_the_command_page_lands_unproven() {
    use std::os::unix::fs::PermissionsExt;
    let env = crate::law_match::scope_tests::DoorEnv::new();
    let root = crate::paths::DeclaredRoot::declare_held("needs_board_answer_");
    let (dir, _root, mut args) = door_setup_in(root);
    let cwd = dir.path().join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    let home = crate::paths::AgentsHome::from_env();
    let index = crate::provider_cap::questions_path(&home);
    for id in ["q-board", "q-web", "q-worker"] {
        let row = serde_json::json!({"ts":"2026-12-22T00:00:00Z","type":"operator_question","source":"test","data":{"question_id":id,"question":"pick one","ask":"pick one","cwd":cwd,"asker":"w1","options":[{"n":1,"text":"a"},{"n":2,"text":"b"}]}});
        crate::event_store::append_envelope(&index, &row.to_string(), None).unwrap();
    }
    assert_eq!(run_answer(&home, &cwd, &args, "q-board"), 0);
    args.sink = Some("command_page".into());
    args.email = Some("ann@example.com".into());
    assert_eq!(run_answer(&home, &cwd, &args, "q-web"), 0);

    let trusted = [("q-board".to_string(), "b".to_string())];
    assert_eq!(trusted_answers(env.0.path()), trusted);
    let store = crate::backlog::api::Store::new(&crate::graph_get::default_graph_path());
    let decisions = crate::backlog::api::decisions(&store, None, None).unwrap();
    let unproven: Vec<_> = decisions
        .iter()
        .filter(|row| crate::decision_index::is_unproven(row))
        .filter_map(|row| row.pointer("/question_id")?.as_str())
        .collect();
    assert_eq!(unproven, ["q-web"], "{decisions:?}");

    // SAFETY: geteuid has no preconditions. Root ignores the mode bits.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let lock = env.0.path().join("trust/write.lock");
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o400)).unwrap();
    args.sink = Some("mux".into());
    args.email = None;
    assert_eq!(run_answer(&home, &cwd, &args, "q-worker"), 2);
    let raw = crate::event_store::journal_text(&index, &["attention_answer"]);
    assert!(!raw.contains("q-worker"), "{raw}");
}

#[test]
fn ac1_hp_the_mux_door_records_a_durable_answer_row() {
    let (dir, _root, args) = door_setup("needs_door_hp_open_");
    let cwd = dir.path().join("repo");
    let home = crate::paths::AgentsHome::from_env();
    let code = run_answer(&home, &cwd, &args, "q-door");
    assert_eq!(code, 0);
    let home2 = crate::paths::AgentsHome::from_env();
    let raw = crate::event_store::journal_text(&crate::provider_cap::questions_path(&home2), &[]);
    assert!(
        raw.contains("attention_answer") && raw.contains("\"sink\":\"mux\""),
        "the mux row landed: {raw}"
    );
    // The projection shows it answered.
    let fno_dir = home2.root().parent().map(Path::to_path_buf).unwrap();
    let (items, _, _) = crate::attention_arm::read_items_at(&fno_dir, &cwd);
    let item = items.iter().find(|i| i.id == "q-door").unwrap();
    assert_eq!(item.state, "answered");
}

#[test]
fn ac1_err_the_door_refuses_and_names_the_reason() {
    let (dir, _root, mut args) = door_setup("needs_door_err_refus");
    let cwd = dir.path().join("repo");
    let home = crate::paths::AgentsHome::from_env();
    // Absent id.
    assert_eq!(run_answer(&home, &cwd, &args, "q-none"), 2);
    // Sink other than mux (and a missing sink).
    args.sink = Some("file".to_string());
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    args.sink = None;
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    args.sink = Some("mux".to_string());
    // --done and --delegate never pair with a pick; notes cannot save a
    // --done pick. (--option beside --words is one pick now, not a refusal.)
    args.done = true;
    args.words = Some("nope".to_string());
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    args.done = false;
    args.delegate = true;
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    args.delegate = false;
    args.words = None;
    // Option out of range: below 1 and past the last option.
    args.option = Some(0);
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    args.option = Some(3);
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    args.option = None;
    // --done on a question.
    args.done = true;
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    // --delegate on an unstated, an irreversible, and a reversible call
    // with no live team over its node: each stays the user's.
    args.done = false;
    args.delegate = true;
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    let space = crate::paths::space_dir(&cwd).join("events.jsonl");
    for (id, rev) in [("q-rev-no", "no"), ("q-rev-yes", "yes")] {
        let ask = serde_json::json!({
            "ts": "2026-09-26T05:00:00Z", "type": "operator_question", "source": "test",
            "data": {"question_id": id, "question": "pick", "asker": "w1", "node": "x-1",
                     "options": ["a", "b"], "context": {"reversible": rev}}
        });
        crate::event_store::append_envelope(&space, &ask.to_string(), None).unwrap();
        assert_eq!(run_answer(&home, &cwd, &args, id), 2, "{id}");
    }
    // No pick named at all is also a refusal.
    args.delegate = false;
    args.option = None;
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    // Nothing landed: the door writes nothing on a refusal.
    let home2 = crate::paths::AgentsHome::from_env();
    let raw = crate::event_store::journal_text(&crate::provider_cap::questions_path(&home2), &[]);
    assert!(
        !raw.contains("attention_answer"),
        "refusals write nothing: {raw}"
    );
}

#[test]
fn ac2_hp_the_door_pairs_notes_with_an_option_pick() {
    // One send records the option and its notes in one row. The notes are
    // trimmed, and whitespace-only notes ride as none. The first answer
    // wins: a later send on the answered item refuses, so the bare-notes
    // send targets its own fresh question.
    let (dir, _root, mut args) = door_setup("needs_door_hp_notes_");
    let cwd = dir.path().join("repo");
    let home = crate::paths::AgentsHome::from_env();
    args.words = Some("  check legal first  ".to_string());
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 0);
    args.option = Some(1);
    args.words = Some("   ".to_string());
    assert_eq!(run_answer(&home, &cwd, &args, "q-door"), 2);
    let space = crate::paths::space_dir(&cwd).join("events.jsonl");
    let ask = serde_json::json!({
        "ts": "2026-09-26T05:00:00Z", "type": "operator_question", "source": "test",
        "data": {"question_id": "q-door-bare", "question": "pick one", "ask": "pick one",
                 "session_id": "s1", "cwd": "/repo/fno", "asker": "w1", "node": "x-1",
                 "options": ["a", "b"]}
    });
    crate::event_store::append_envelope(&space, &ask.to_string(), None).unwrap();
    assert_eq!(run_answer(&home, &cwd, &args, "q-door-bare"), 0);
    let home2 = crate::paths::AgentsHome::from_env();
    let raw = crate::event_store::journal_text(&crate::provider_cap::questions_path(&home2), &[]);
    let rows: Vec<Value> = raw
        .lines()
        .filter(|l| l.contains("attention_answer"))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 2, "one row per question: {raw}");
    let row = |id: &str| {
        rows.iter()
            .find(|r| r.pointer("/data/item_id").and_then(Value::as_str) == Some(id))
            .unwrap_or_else(|| panic!("no answer row for {id}: {raw}"))
    };
    let paired = row("q-door");
    assert_eq!(
        paired.pointer("/data/option").and_then(Value::as_u64),
        Some(2)
    );
    assert_eq!(
        paired.pointer("/data/words").and_then(Value::as_str),
        Some("check legal first")
    );
    assert_eq!(
        paired.pointer("/data/superseded").and_then(Value::as_bool),
        Some(false)
    );
    let bare = row("q-door-bare");
    assert_eq!(
        bare.pointer("/data/option").and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        bare.pointer("/data/words").and_then(Value::as_str),
        Some("")
    );
    assert_eq!(
        bare.pointer("/data/superseded").and_then(Value::as_bool),
        Some(false)
    );
}

#[test]
fn expand_eq_splits_an_inline_words_value_once_at_the_flag() {
    // answer_as sends notes as `--words=<notes>`. The pre-pass splits
    // that token at the first `=` only, so notes that themselves carry
    // `=` arrive at the door whole.
    let got = super::expand_eq(&["--words=--x=y".to_string()]);
    assert_eq!(got, vec!["--words".to_string(), "--x=y".to_string()]);
    let first_eq = super::expand_eq(&["--words=a=b".to_string()]);
    assert_eq!(first_eq, vec!["--words".to_string(), "a=b".to_string()]);
}

#[test]
fn the_archive_door_withdraws_open_items_and_refuses_the_rest() {
    let (dir, _root, mut args) = door_setup("needs_door_archive_");
    let cwd = dir.path().join("repo");
    let home = crate::paths::AgentsHome::from_env();
    let space = crate::paths::space_dir(&cwd).join("events.jsonl");
    let index = crate::provider_cap::questions_path(&home);
    let ask = |id: &str| {
        serde_json::json!({
            "ts": "2026-09-26T05:00:00Z", "type": "operator_question", "source": "test",
            "data": {"question_id": id, "question": "pick one", "asker": "w1",
                     "session_id": "s1", "cwd": "/repo/fno", "options": ["a", "b"]}
        })
    };
    crate::event_store::append_envelope(&space, &ask("q-two").to_string(), None).unwrap();
    for id in ["q-door", "q-two"] {
        crate::provider_cap::append_questions_row(&index, &ask(id)).unwrap();
    }
    args.answer = None;
    args.archive = vec!["q-door".into(), "q-two".into(), "q-none".into()];
    // An unknown id is refused by name; the open ones still close.
    assert_eq!(run_archive(&home, &cwd, &args, Some(Default::default())), 2);
    let closes = |path: &Path| {
        crate::event_store::journal_text(path, &[])
            .matches("operator_question_closed")
            .count()
    };
    assert_eq!(closes(&space), 2, "one project close each");
    assert_eq!(closes(&index), 2, "one index close each");
    let fno_dir = home.root().parent().map(Path::to_path_buf).unwrap();
    let (items, _, _) = crate::attention_arm::read_items_at(&fno_dir, &cwd);
    assert!(items.iter().all(|i| i.state != "open"), "{items:?}");
    // A closed id is refused and writes nothing more.
    args.archive = vec!["q-door".into()];
    assert_eq!(run_archive(&home, &cwd, &args, Some(Default::default())), 2);
    assert_eq!(closes(&index), 2);
    // --archive beside --answer is a usage error.
    let rest: Vec<String> = ["--archive", "q-door", "--answer", "q-door", "--sink", "mux"]
        .map(String::from)
        .to_vec();
    assert_eq!(
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(run_needs(&rest, &home)),
        2
    );
}

#[test]
fn shared_questions_match_cold_folds_after_append_close_and_replacement() {
    let _root = crate::paths::DeclaredRoot::declare("shared_questions_match_cold");
    let tmp = tempfile::tempdir().unwrap();
    let journals = [tmp.path().join("one.jsonl"), tmp.path().join("two.jsonl")];
    let [first, second] = &journals;
    let ask = |qid: &str, node: &str| {
        json!({"type":"operator_question", "source":"test", "ts":"2026-07-03T02:00:00Z", "data":{"question_id":qid,"blocks":[node],"question":"choose","subject":node}}).to_string()
    };
    let close = json!({"type":"operator_question_closed","source":"test","ts":"2026-07-03T03:00:00Z","data":{"question_id":"q-one"}}).to_string();
    let check = || {
        let mut cold = HeldFold::default();
        let mut raw = String::new();
        for journal in &journals {
            let text = crate::event_store::journal_text(journal, QUESTION_TYPES);
            cold.absorb(&text);
            raw.push_str(&text);
            raw.push('\n');
        }
        let snapshot = question_snapshot(&journals);
        assert_eq!(
            serde_json::to_value(&snapshot.held).unwrap(),
            serde_json::to_value(cold.finish()).unwrap()
        );
        let expected = open_question_rows(&crate::event_store::activity_text(&raw));
        assert_eq!(open_question_rows(&snapshot.raw), expected);
        assert_eq!(
            open_question_rows(&question_snapshot(&journals).raw),
            expected
        );
    };
    crate::event_store::append_envelope(first, &ask("q-one", "node-one"), None).unwrap();
    check();
    crate::event_store::append_envelope(second, &ask("q-two", "node-two"), None).unwrap();
    check();
    crate::event_store::append_envelope(first, &close, None).unwrap();
    check();
    // Journal order wins over commit order for a repeated question id.
    crate::event_store::append_envelope(first, &ask("q-two", "earlier-journal"), None).unwrap();
    check();
    let store = crate::event_store::store_path(second);
    std::fs::rename(&store, store.with_extension("old")).unwrap();
    crate::event_store::append_envelope(second, &ask("q-three", "node-three"), None).unwrap();
    check();
    std::fs::write(
        first.with_extension("jsonl.2"),
        ask("q-legacy", "legacy-node") + "\n",
    )
    .unwrap();
    std::fs::write(first, ask("q-tail", "tail-node") + "\n{torn").unwrap();
    check();
}

#[test]
fn an_idle_answer_set_drops_out_and_rebuilds_byte_equal() {
    let _root = crate::paths::DeclaredRoot::declare("idle_answer_set");
    let tmp = tempfile::tempdir().unwrap();
    let [shared, mine, other] =
        ["shared", "mine", "other"].map(|n| tmp.path().join(format!("{n}.jsonl")));
    for (journal, qid) in [
        (&shared, "q-shared"),
        (&mine, "q-mine"),
        (&other, "q-other"),
    ] {
        let ask = json!({"type":"operator_question", "source":"test", "ts":"2026-07-03T02:00:00Z", "data":{"question_id":qid,"blocks":["node"],"question":"choose","subject":"node"}});
        crate::event_store::append_envelope(journal, &ask.to_string(), None).unwrap();
    }
    let set = [shared.clone(), mine.clone()];
    let next = [shared.clone(), other];
    let mut caches = QuestionCaches::default();
    let start = std::time::Instant::now();
    let first = question_snapshot_in(&mut caches, &set, start);
    // A second read at the same revisions lends the same text.
    let lent = question_snapshot_in(&mut caches, &set, start);
    assert!(std::sync::Arc::ptr_eq(&first.raw, &lent.raw));
    question_snapshot_in(&mut caches, &next, start + ANSWER_IDLE / 2);
    assert!(
        caches.answers.contains_key(set.as_slice()),
        "inside the window"
    );
    // Past the window the unread set drops out, with the journal only it named.
    question_snapshot_in(&mut caches, &next, start + ANSWER_IDLE);
    assert!(!caches.answers.contains_key(set.as_slice()));
    assert!(!caches.journals.contains_key(&mine));
    assert!(caches.journals.contains_key(&shared));
    let again = question_snapshot_in(&mut caches, &set, start + ANSWER_IDLE);
    assert_eq!((&*again.raw, &*again.open), (&*first.raw, &*first.open));
    assert!(first.raw.contains("q-mine") && first.open.contains("q-shared"));
}
