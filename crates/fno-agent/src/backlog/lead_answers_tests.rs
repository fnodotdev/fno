use super::*;

#[test]
fn held_lines_name_the_last_check_and_survive_an_unreadable_cache() {
    // A home whose cache file is absent: every row degrades to the
    // not-machine-checkable suffix and the reading never fails. The
    // DoorEnv lock serializes the env mutation against the other
    // env-touching tests.
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join(".fno").join("agents");
    std::fs::create_dir_all(&home).expect("mkdir");
    let prior = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &home);
    let lines = held_lines(&[crate::lead_checkin::Reading::took(
        "held",
        serde_json::json!({"rows": [
            {"question_id": "q-held1", "node": "x-node"},
            {"question_id": "q-held2"}
        ]}),
    )]);
    match prior {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    assert_eq!(lines.len(), 3, "{lines:?}");
    let row_line = |n: usize| {
        lines
            .get(n)
            .expect("row line present")
            .ends_with("(not machine-checkable)")
    };
    assert!(row_line(1), "{lines:?}");
    assert!(row_line(2), "{lines:?}");
    a_due_question_lists_once_per_window_and_other_scopes_keep_their_record();
    a_re_scoped_lead_still_sees_its_open_questions();
    a_question_the_store_closed_leaves_held();
    while_away_only_a_work_order_lists();
}

fn a_due_question_lists_once_per_window_and_other_scopes_keep_their_record() {
    let row = |window: u64| json!({"question_id": "q-1", "window": window});
    let other = std::collections::HashMap::from([("other|q-9".to_string(), 3)]);
    let (shown, folded, seen) = fold_reported(vec![row(0)], &other, "lead");
    assert_eq!((shown.len(), folded), (1, 0), "first sight lists");
    assert_eq!(seen.get("other|q-9"), Some(&3));
    let (shown, folded, seen) = fold_reported(vec![row(0)], &seen, "lead");
    assert_eq!(
        (shown.len(), folded),
        (0, 1),
        "same window folds into quiet"
    );
    let (shown, folded, _) = fold_reported(vec![row(1)], &seen, "lead");
    assert_eq!((shown.len(), folded), (1, 0), "a newer window lists again");
    let order = json!({"question_id": "q-1", "window": 0, "overdue": "overdue: take option 2 and record it"});
    let (shown, folded, _) = fold_reported(vec![order], &seen, "lead");
    assert_eq!(
        (shown.len(), folded),
        (1, 0),
        "a default to take always lists"
    );
}

fn texts(items: &[&str]) -> Vec<String> {
    items.iter().map(|t| t.to_string()).collect()
}

/// A tag the record merely quotes never reads as the worker's help: a
/// re-arm note in inline code, the recovery nudge's own bare `<help>`,
/// and a skill injection quoting the protocol whole. The worker's own
/// RESULT after an injected record still reads. A parked worker's
/// watching tag is its report, and a lead reads by its transcript's age:
/// neither healthy session renders READER FAILED.
#[test]
fn the_quiet_line_names_the_real_state_and_never_a_quoted_help() {
    let rearm = "Re-arming; `<help class=\"held\">` only if this wedges";
    assert_eq!(last_report(&texts(&[rearm])), None);
    let nudge = "control: quiet 15 min on x-9, what blocks you? continue or emit <help>. [quiet-recovery:sid:work:nudge]";
    assert_eq!(last_report(&texts(&[nudge])), None);
    let skill = "<command-message>fno:target</command-message>\n<command-name>/fno:target</command-name>\nOn red CI emit <help class=\"stuck\" reason=\"ci\"> and stop.";
    assert_eq!(last_report(&texts(&[skill])), None);
    let tail = texts(&[skill, "RESULT: SUCCESS shipped"]);
    assert_eq!(
        last_report(&tail).as_deref(),
        Some("RESULT: SUCCESS shipped"),
        "the injected record drops; the worker's own RESULT reads"
    );
    let parked = "Held on a user look.\n`<watching reason=\"ci\" pr=\"4081\" timeout=\"15m\">`";
    assert_eq!(
        last_report(&texts(&[parked])).as_deref(),
        Some("watching ci on PR 4081 (timeout 15m)")
    );
    assert_eq!(last_report(&texts(&["I end on <watching> tags."])), None);
    let lead = json!({"role": "L2 x-team", "status_age_s": 1260.0});
    let never = || -> Tail { panic!("a lead is never peeked") };
    assert_eq!(
        quiet_line(&lead, never),
        "lead (L2 x-team), last active 21 min ago"
    );
    let worker = json!({"role": null, "status_age_s": 600.0});
    let none = quiet_line(&worker, || Tail::Silent);
    assert!(
        !none.contains("READER FAILED") && none.ends_with("quiet 10 min"),
        "{none}"
    );
    let failed = quiet_line(&worker, || Tail::Unreadable("transcript unreadable".into()));
    assert_eq!(failed, "READER FAILED transcript unreadable");
    // A worker mid-task is quiet for minutes between tool calls: only
    // one past the floor lists. An unknown age stays listed.
    let aged = |name: &str, age: Value| json!({"name": name, "node": "x-9", "status": "quiet", "status_age_s": age});
    let rows = vec![
        aged("t-fresh", json!(120.0)),
        aged("t-stale", json!(2900.0)),
        aged("t-unknown", Value::Null),
    ];
    let scope: BTreeSet<String> = ["x-9".to_string()].into();
    let listed: Vec<String> = quiet_scope_workers(&rows, Some(&scope), 1800.0)
        .into_iter()
        .map(|(name, _, _)| name)
        .collect();
    assert_eq!(listed, ["t-stale", "t-unknown"]);
    // A rung-0 portfolio lead lists every quiet worker with a node, on-scope or
    // not, and a provider-refused worker leads.
    let foreign = vec![
        aged("t-foreign", json!(2900.0)),
        json!({"name": "t-nonode", "status": "quiet", "status_age_s": 2900.0}),
    ];
    let other: BTreeSet<String> = ["x-1".to_string()].into();
    assert!(quiet_scope_workers(&foreign, Some(&other), 1800.0).is_empty());
    assert_eq!(quiet_scope_workers(&foreign, None, 1800.0).len(), 1);
    let mixed = vec![
        aged("t-a", json!(2900.0)),
        json!({"name": "t-refused", "node": "x-9", "status": "quiet", "status_age_s": 2900.0, "progress": "refused"}),
    ];
    let first = quiet_scope_workers(&mixed, None, 1800.0);
    assert_eq!(first.first().map(|row| row.0.as_str()), Some("t-refused"));
}

fn open_page(question_id: &str, team: &str) -> (String, String) {
    let text = format!(
            "---\nquestion_id: {question_id}\nstatus: open\nasked_at: 2026-10-20T15:32:09Z\nteam: {team}\nnode: lead-node\n---\nbody\n"
        );
    (format!("{question_id}-ask"), text)
}

/// A lead re-scoped with one more node added still sees the questions its
/// pages were written under, and a lead whose scope shares no node does not.
fn a_re_scoped_lead_still_sees_its_open_questions() {
    let old_team = "lead-a,lead-b,lead-c,lead-d,lead-e,lead-f,lead-g,lead-h";
    let pages = vec![
        open_page("q-63c90fdc", old_team),
        open_page("q-499a7db0", old_team),
        open_page("q-other01", "lead-x,lead-y"),
    ];
    let widened = format!("{old_team},lead-w");
    let rows = held_from_pages(&pages, &widened, &[], &HashSet::new(), 0);
    let ids: Vec<&str> = rows
        .iter()
        .filter_map(|r| r["question_id"].as_str())
        .collect();
    assert_eq!(ids, ["q-63c90fdc", "q-499a7db0"], "{rows:?}");
    let own = held_from_pages(&pages, "lead-x,lead-y", &[], &HashSet::new(), 0);
    let own_ids: Vec<&str> = own
        .iter()
        .filter_map(|r| r["question_id"].as_str())
        .collect();
    assert_eq!(own_ids, ["q-other01"], "{own:?}");
    let narrower = held_from_pages(&pages, "lead-x", &[], &HashSet::new(), 0);
    assert!(
        narrower.is_empty(),
        "a page team wider than the scope stays off: {narrower:?}"
    );
    let mut partly = pages.clone();
    partly.push(open_page("q-partly1", "lead-a,lead-z"));
    let rows = held_from_pages(&partly, &widened, &[], &HashSet::new(), 0);
    assert_eq!(
        rows.len(),
        2,
        "a page with a node outside the scope stays off: {rows:?}"
    );
}

/// A page still reads `status: open` after the store closed its question;
/// held counts the open one and drops the closed one.
fn a_question_the_store_closed_leaves_held() {
    let pages = vec![
        open_page("q-0pen0001", "lead-a"),
        open_page("q-c1053d01", "lead-a"),
    ];
    let closed = HashSet::from(["q-c1053d01@host1".to_string()]);
    let rows = held_from_pages(&pages, "lead-a", &[], &closed, 0);
    let ids: Vec<&str> = rows
        .iter()
        .filter_map(|r| r["question_id"].as_str())
        .collect();
    assert_eq!(ids, ["q-0pen0001"], "{rows:?}");
}

fn while_away_only_a_work_order_lists() {
    let due = vec![
        serde_json::json!({"question_id": "q-1", "overdue": "overdue: waits (irreversible)"}),
        serde_json::json!({"question_id": "q-2", "overdue": "overdue: take option 1 and record it"}),
    ];
    let (listed, waiting) = split_while_away(due.clone(), true);
    assert_eq!((listed.len(), waiting), (1, 1));
    assert_eq!(split_while_away(due, false).1, 0);
}
