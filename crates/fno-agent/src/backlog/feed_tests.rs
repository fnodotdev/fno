use super::*;

// The nd-aaaa shape: a blueprint row with only ended_at, a do row and a
// ship row each with started_at, on a node carrying pr_number and
// completed_at.
fn graph_fixture() -> Vec<Value> {
    vec![serde_json::json!({
        "id": "nd-aaaa",
        "status": "done",
        "title": "feed marker node",
        "pr_number": 1395,
        "pr_url": "https://github.com/fnodotdev/fno/pull/1395",
        "created_at": "2026-09-01T08:00:00Z",
        "cwd": "/workspace/node-project",
        "source_session_id": "s-do",
        "source_harness": "claude",
        "source_model": "claude-opus-5",
        "source_effort": "high",
        "source_parent_session": "s-parent",
        "source_team": "L2 e-0001",
        "completed_at": "2026-09-05T16:41:25Z",
        "sessions": [
            {"phase": "blueprint", "harness": "claude", "session_id": "s-blue",
             "ended_at": "2026-09-02T16:00:00Z"},
            {"phase": "execute", "harness": "claude", "session_id": "s-do",
             "observed_model": {"kind": "observed", "model": "claude-opus-5", "samples": 12},
             "effort": "high",
             "started_at": "2026-09-02T17:12:52Z"},
            {"phase": "ship", "harness": "claude", "session_id": "s-ship",
             "started_at": "2026-09-02T18:27:06Z"}
        ]
    })]
}

fn questions_fixture() -> String {
    [
            r#"{"ts":"2026-09-02T17:00:00Z","type":"operator_question","source":"target","data":{"question_id":"q-1","question":"line one\nline two","session_id":"s-ask","node":"nd-aaaa"}}"#,
            r#"{"ts":"2026-09-02T19:00:00Z","type":"operator_question_closed","source":"operator","data":{"question_id":"q-1","answer":"ruling: yes\ndo it","closed_by":"s-op"}}"#,
            r#"{"ts":"2026-09-03T09:00:00Z","type":"operator_decision","source":"operator","data":{"decision_id":"d-1","decision":"strict equality stands","subject":"revert-dispute","decided_by":"s-op"}}"#,
        ]
        .join("\n")
}

fn kinds(rows: &[FeedRow]) -> Vec<&str> {
    rows.iter().map(|r| r.kind.as_str()).collect()
}

#[test]
fn filter_gate_rows() {
    let p = project(
        &questions_fixture(),
        &graph_fixture(),
        &[],
        "",
        "",
        "",
        "",
        None,
    );
    let node_rows = filter_rows(
        p.rows.clone(),
        &Page::default(),
        &Prefilter {
            node: Some("nd-aaaa".into()),
            ..Default::default()
        },
        None,
        None,
    );
    // The fixture question carries node nd-aaaa, so a node filter keeps it
    // alongside the lifecycle rows - and its CLOSURE now too, because the
    // closure inherits the association from the row that asked.
    assert_eq!(
        kinds(&node_rows),
        [
            "node_created",
            "question_asked",
            "node_started",
            "node_shipped",
            "question_closed",
            "node_ended"
        ]
    );
    let ship_rows = filter_rows(
        p.rows.clone(),
        &Page::default(),
        &Prefilter {
            session: Some("s-ship".into()),
            ..Default::default()
        },
        None,
        None,
    );
    assert_eq!(kinds(&ship_rows), ["node_shipped", "node_ended"]);
    let shipped = ship_rows.iter().find(|r| r.kind == "node_shipped").unwrap();
    assert_eq!(
        shipped.url.as_deref(),
        Some("https://github.com/fnodotdev/fno/pull/1395"),
        "the ship row carries the PR URL the provenance action opens"
    );
    let newest_two = filter_rows(
        p.rows,
        &Page {
            limit: Some(2),
            ..Page::default()
        },
        &Prefilter::default(),
        None,
        None,
    );
    assert_eq!(kinds(&newest_two), ["decision_recorded", "node_ended"]);

    // The live shape: `decided_by` is the literal command on every decision
    // row, and `closed_by` is a mechanism name on most closure rows.
    let questions = [
            r#"{"ts":"2026-09-02T17:00:00Z","type":"operator_question","source":"t","data":{"question_id":"q-1","question":"ask","node":"x-1111"}}"#,
            r#"{"ts":"2026-09-02T19:00:00Z","type":"operator_question_closed","source":"d","data":{"question_id":"q-1","answer":"superseded","closed_by":"stale-escalate"}}"#,
            r#"{"ts":"2026-09-03T09:00:00Z","type":"operator_decision","source":"d","data":{"decision_id":"d-1","decision":"stands","subject":"s","question_id":"q-1","decided_by":"fno agent audit stale-escalate"}}"#,
        ]
        .join("\n");
    let p = project(&questions, &[], &[], "", "", "", "", None);
    let closed = p.rows.iter().find(|r| r.kind == "question_closed").unwrap();
    assert_eq!(closed.session_id, None);
    assert_eq!(closed.actor.as_deref(), Some("stale-escalate"));
    assert_eq!(closed.node.as_deref(), Some("x-1111"));
    let decided = p
        .rows
        .iter()
        .find(|r| r.kind == "decision_recorded")
        .unwrap();
    assert_eq!(decided.session_id, None);
    assert_eq!(
        decided.actor.as_deref(),
        Some("fno agent audit stale-escalate")
    );
    assert_eq!(decided.node.as_deref(), Some("x-1111"));

    // Index decisions the journal missed join the feed once, retractions never.
    let index: Vec<Value> = [
            r#"{"decision_id":"d-1","decision":"stands","subject":"s","ts":"2026-09-03T09:00:00Z"}"#,
            r#"{"decision_id":"d-2","decision":"ship it","subject":"law","ts":"2026-09-04T09:00:00Z","decided_by":"jc"}"#,
        ]
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let have = std::collections::HashSet::from(["d-1".to_string()]);
    let extra = decision_rows_from(&index, &have);
    assert_eq!(extra.len(), 1);
    assert_eq!(extra[0].r#ref.as_deref(), Some("d-2"));
    assert_eq!(extra[0].title, "law: ship it");
    // AC4: an index-only decision carries its area and a cursor that
    // round-trips, so it pages and filters like every journal row.
    let index_only = extra.first().expect("one index-only decision");
    assert_eq!(index_only.area, "mail");
    let cursor = parse_cursor(&index_only.cursor).expect("the cursor parses");
    assert_eq!(cursor.get(4).map(String::as_str), Some("d-2"));

    let questions = [
            r#"{"ts":"2026-09-02T17:00:00Z","type":"operator_question","source":"t","data":{"question_id":"q-1","question":"ask"}}"#,
            r#"{"ts":"2026-09-02T19:00:00Z","type":"operator_question_closed","source":"d","data":{"question_id":"q-1","answer":"yes","closed_by":"20260904T151442Z-cl54345-58af0c"}}"#,
        ]
        .join("\n");
    let p = project(&questions, &[], &[], "", "", "", "", None);
    let closed = p.rows.iter().find(|r| r.kind == "question_closed").unwrap();
    assert_eq!(
        closed.session_id.as_deref(),
        Some("20260904T151442Z-cl54345-58af0c")
    );
    assert_eq!(closed.actor, None);

    // Keyset pages: 450 rows, 20 sharing each ts stamp, pages of 200
    // chained by --before concatenate to the whole set in order with no
    // row read twice or skipped.
    let mut rows = Vec::new();
    for i in 0..450usize {
        rows.push(FeedRow {
            ts: format!("2026-09-01T00:{:02}:00Z", i / 20),
            kind: format!("k{i:03}"),
            title: format!("row {i}"),
            ..FeedRow::default()
        });
    }
    rows.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
    for r in &mut rows {
        r.cursor = cursor_of(r);
    }
    let back = parse_cursor(&rows[0].cursor).unwrap();
    assert_eq!(back[1], rows[0].kind, "cursor round-trips the key strings");
    let mut before: Option<String> = None;
    let mut chain: Vec<Vec<FeedRow>> = Vec::new();
    loop {
        let got = filter_rows(
            rows.clone(),
            &Page {
                before: before.clone(),
                limit: Some(200),
                ..Page::default()
            },
            &Prefilter::default(),
            None,
            None,
        );
        assert!(!got.is_empty(), "page chain ended empty");
        chain.push(got);
        before = Some(chain.last().unwrap()[0].cursor.clone());
        if chain.last().unwrap().len() < 200 {
            break;
        }
    }
    assert_eq!(chain.len(), 3, "450 rows page into three");
    // The chain runs newest page first and every page is internally
    // ascending; the client prepends each older page, so the window is
    // the chain walked oldest page first.
    let all: Vec<FeedRow> = chain.iter().rev().flatten().cloned().collect();
    assert_eq!(all.len(), 450, "no row read twice or skipped");
    for (i, r) in all.iter().enumerate() {
        assert_eq!(r.kind, rows[i].kind, "row {i} out of order");
    }

    // --after keeps the rows strictly above the cursor, trimmed to the
    // OLDEST limit, so the page stays contiguous with its cursor.
    let got = filter_rows(
        rows.clone(),
        &Page {
            after: Some(rows[10].cursor.clone()),
            limit: Some(200),
            ..Page::default()
        },
        &Prefilter::default(),
        None,
        None,
    );
    assert_eq!(got.len(), 200);
    assert_eq!(
        got[0].kind, rows[11].kind,
        "after starts just past the cursor"
    );

    // Both cursors at once is refused; an unparseable cursor names its flag.
    let err = parse_args(&[
        "--before".into(),
        r#"["a","b","c","d","e","f"]"#.into(),
        "--after".into(),
        r#"["a","b","c","d","e","f"]"#.into(),
    ])
    .unwrap_err();
    assert!(err.contains("--before") && err.contains("--after"), "{err}");
    let err = parse_args(&["--before".into(), "not json".into()]).unwrap_err();
    assert!(err.starts_with("--before"), "{err}");
    let err = parse_args(&["--after".into(), "[1,2]".into()]).unwrap_err();
    assert!(err.starts_with("--after"), "{err}");

    // AC3-HP: the flat flags AND together; kinds match by prefix, and a
    // page bound still applies under a filter.
    let mk = |ts: &str, kind: &str, harness: Option<&str>| FeedRow {
        ts: ts.to_string(),
        kind: kind.to_string(),
        harness: harness.map(str::to_string),
        title: format!("{kind} title"),
        ..FeedRow::default()
    };
    let mut rows = vec![
        mk("2026-09-02T17:00:00Z", "question_asked", Some("claude")),
        mk("2026-09-02T18:00:00Z", "question_closed", Some("codex")),
        mk("2026-09-02T19:00:00Z", "node_started", Some("codex")),
        mk("2026-09-02T20:00:00Z", "session_spawned", None),
    ];
    rows.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
    for r in &mut rows {
        r.cursor = cursor_of(r);
    }
    let pre = Prefilter {
        harness: Some("codex".into()),
        kind: Some("question".into()),
        ..Default::default()
    };
    let got = filter_rows(rows.clone(), &Page::default(), &pre, None, None);
    assert_eq!(kinds(&got), ["question_closed"]);
    let got = filter_rows(
        rows.clone(),
        &Page {
            before: Some(rows[3].cursor.clone()),
            ..Default::default()
        },
        &pre,
        None,
        None,
    );
    assert_eq!(kinds(&got), ["question_closed"], "filter still pages");
    let got = filter_rows(
        rows.clone(),
        &Page {
            before: Some(rows[1].cursor.clone()),
            ..Default::default()
        },
        &pre,
        None,
        None,
    );
    assert!(got.is_empty(), "the bound cuts under the filter too");

    // AC3-EDGE: an empty value is ignored, an unknown area answers empty
    // (an empty answer, not an error), and a harness set is
    // case-insensitive.
    let got = filter_rows(
        rows.clone(),
        &Page::default(),
        &Prefilter {
            kind: Some(String::new()),
            ..Default::default()
        },
        None,
        None,
    );
    assert_eq!(got.len(), 4, "empty --kind filters nothing");
    let got = filter_rows(
        rows.clone(),
        &Page::default(),
        &Prefilter {
            area: Some("nosuch".into()),
            ..Default::default()
        },
        None,
        None,
    );
    assert_eq!(got.len(), 0, "unknown area matches no row");
    let got = filter_rows(
        rows.clone(),
        &Page::default(),
        &Prefilter {
            harness: Some("CODEX,pi".into()),
            ..Default::default()
        },
        None,
        None,
    );
    assert_eq!(kinds(&got), ["question_closed", "node_started"]);
    let until_got = filter_rows(
        rows.clone(),
        &Page::default(),
        &Prefilter::default(),
        None,
        Some(1_788_372_000), /* 2026-09-02T18:00:00Z */
    );
    assert_eq!(
        kinds(&until_got),
        ["question_asked", "question_closed"],
        "--until-epoch bounds the newer end"
    );
    // AC4-HP (projection half): the graph leg skips entries outside the
    // node set before deriving; the other legs filter after projection.
    let entries = vec![
        serde_json::json!({"id": "nd-aaaa", "title": "a", "created_at": "2026-09-02T08:00:00Z"}),
        serde_json::json!({"id": "nd-bbbb", "title": "b", "created_at": "2026-09-02T09:00:00Z"}),
    ];
    let spawns = r#"{"ts":"2026-09-02T10:00:00Z","type":"agent_spawned","source":"python","data":{"node":"nd-bbbb","name":"w","substrate":"pane"}}"#;
    let set = vec!["nd-aaaa".to_string()];
    let p = project(
        &questions_fixture(),
        &entries,
        &[],
        spawns,
        "",
        "",
        "",
        Some(&set),
    );
    assert!(
        !p.rows
            .iter()
            .any(|r| r.kind == "node_created" && r.node.as_deref() == Some("nd-bbbb")),
        "a filtered entry derives no rows"
    );
    let pre = Prefilter {
        node: Some("nd-aaaa".into()),
        ..Default::default()
    };
    let got = filter_rows(p.rows, &Page::default(), &pre, None, None);
    assert!(
        got.iter().all(|r| r.node.as_deref() != Some("nd-bbbb")),
        "legs without a store node filter after projection"
    );
    assert!(got.iter().any(|r| r.node.as_deref() == Some("nd-aaaa")));

    // AC5: area is a pure function of kind, and nothing the projection
    // emits lands in `other`.
    for k in [
        "question_asked",
        "question_closed",
        "decision_recorded",
        "node_created",
        "node_started",
        "node_ended",
        "node_shipped",
        "session_spawned",
        "session_spawn_refused",
        "session_reaped",
        "worker_stalled",
        "help_emitted",
        "team_granted",
        "team_vacated",
        "pane_closed",
        "server_stopped",
        "composer_shell_ran",
        "composer_shell_refused",
        "day_boundary",
        "daemon_restarted",
        "update_started",
        "update_finished",
        "main_ci_changed",
        "pr_merged",
        "mail_to_user",
        "wrong_path",
    ] {
        assert_ne!(area_of(k), "other", "{k} has no area");
    }
    assert_eq!(area_of("question_asked"), "mail");
    assert_eq!(area_of("node_shipped"), "ship");
    assert_eq!(area_of("pane_closed"), "mux");

    // A wrong-path row rides the same store leg as the corrections.
    let wp = serde_json::json!({"ts": "2026-11-09T12:00:00Z", "type": "wrong_path",
            "source": "agents",
            "data": {"session_id": "aaaa1111-2222-4333-8444-cccccccccccc", "done": "briefed the wrong node",
                "right": "briefed x-aaaa", "cause": "a grep took the first id",
                "rule": "take the id from the receipt",
                "rule_home": "(unfiled)"}})
        .to_string();
    let got = project("", &[], &[], "", "", "", &wp, None);
    let row = got
        .rows
        .iter()
        .find(|r| r.kind == "wrong_path")
        .expect("wrong_path row projected");
    assert_eq!(
        row.session_id.as_deref(),
        Some("aaaa1111-2222-4333-8444-cccccccccccc")
    );
    assert_eq!(row.r#ref, None, "a handle leaves the ref empty");
    assert_eq!(area_of("wrong_path"), "agents");
    assert!(row.title.starts_with("retracted: briefed the wrong node"));
    let projected = project(
        &questions_fixture(),
        &graph_fixture(),
        &[],
        "",
        "",
        "",
        "",
        None,
    );
    assert!(
        projected
            .rows
            .iter()
            .all(|r| area_of(&r.kind) == r.area && r.area != "other"),
        "every projected row carries its area"
    );

    // A prefilter that excludes a leg's kinds skips the read entirely.
    let pre = Prefilter {
        area: Some("mux,backlog".into()),
        ..Default::default()
    };
    assert!(
        leg_skipped(&pre, QUESTION_KINDS),
        "questions leg excluded by --area mux,backlog"
    );
    assert!(
        !leg_skipped(&pre, GRAPH_KINDS),
        "the graph leg emits backlog kinds, so it stays"
    );
    let pre = Prefilter {
        kind: Some("question".into()),
        ..Default::default()
    };
    assert!(leg_skipped(&pre, SPAWN_KINDS));
    assert!(!leg_skipped(&pre, QUESTION_KINDS));
    assert!(!leg_skipped(&Prefilter::default(), QUESTION_KINDS));

    // AC6-HP: a question row whose session spawned through a codex
    // agent_spawned reads harness codex, and --harness codex returns it.
    let spawns = r#"{"ts":"2026-09-02T16:00:00Z","type":"agent_spawned","source":"python","data":{"name":"w","provider":null,"harness":"codex","harness_session_id":"00847995-e0db-47c2-ab5b-24468ba1a4f5","substrate":"pane","spawned_by_session":"s-op"}}"#;
    let questions = r#"{"ts":"2026-09-02T17:00:00Z","type":"operator_question","source":"t","data":{"question_id":"q-h","question":"ask","session_id":"00847995-e0db-47c2-ab5b-24468ba1a4f5","node":"nd-aaaa"}}"#;
    let p = project(questions, &[], &[], spawns, "", "", "", None);
    let asked = p.rows.iter().find(|r| r.kind == "question_asked").unwrap();
    assert_eq!(asked.harness.as_deref(), Some("codex"));
    let pre = Prefilter {
        harness: Some("codex".into()),
        ..Default::default()
    };
    let got = filter_rows(p.rows, &Page::default(), &pre, None, None);
    assert!(
        got.iter().any(|r| r.kind == "question_asked"),
        "the question row returns under --harness codex"
    );

    // AC6-EDGE: a session in no spawn or graph row stays absent, and the
    // harness filter does not guess it in.
    let questions = r#"{"ts":"2026-09-02T17:00:00Z","type":"operator_question","source":"t","data":{"question_id":"q-h","question":"ask","session_id":"s-orphan","node":"nd-aaaa"}}"#;
    let p = project(questions, &[], &[], "", "", "", "", None);
    let asked = p.rows.iter().find(|r| r.kind == "question_asked").unwrap();
    assert_eq!(asked.harness, None);
    let got = filter_rows(
        p.rows,
        &Page::default(),
        &Prefilter {
            harness: Some("codex".into()),
            ..Default::default()
        },
        None,
        None,
    );
    assert!(got.is_empty(), "no harness, no return");

    // The lead route: a node-less row whose parent session is a held
    // role holder's spawn rolls up to that holder; the node route keeps
    // setting lead beside owner.
    let team = r#"{"ts":"2026-09-02T15:30:00Z","type":"agent_promoted","source":"python","data":{"grantor":"s-lead","level":2,"name":"successor","scope":"nd-aaaa"}}"#;
    let spawns = concat!(
        r#"{"ts":"2026-09-02T16:00:00Z","type":"agent_spawned","source":"python","data":{"name":"successor","harness":"claude","harness_session_id":"20260904T151442Z-cl54345-58af0c","substrate":"pane","spawned_by_session":"s-op"}}"#,
        "\n",
        r#"{"ts":"2026-09-02T17:30:00Z","type":"agent_spawned","source":"python","data":{"name":"w1","harness":"codex","harness_session_id":"00847995-e0db-47c2-ab5b-24468ba1a4f5","substrate":"pane","spawned_by_session":"20260904T151442Z-cl54345-58af0c"}}"#,
    );
    let p = project("", &[], &[], spawns, team, "", "", None);
    let child = p
        .rows
        .iter()
        .find(|r| r.session_id.as_deref() == Some("00847995-e0db-47c2-ab5b-24468ba1a4f5"))
        .unwrap();
    assert_eq!(child.lead.as_deref(), Some("successor"));
    assert_eq!(child.owner.as_deref(), Some("Lead of nd-aaaa (successor)"));
    let holder_row = p
        .rows
        .iter()
        .find(|r| r.session_id.as_deref() == Some("20260904T151442Z-cl54345-58af0c"))
        .unwrap();
    assert_eq!(
        holder_row.lead, None,
        "the holder's own birth rolls to nobody"
    );

    // AC7-HP: one row of each new main-store type projects its kind and
    // area, and a merged node reads pr_merged instead of node_ended.
    let main = concat!(
        r#"{"ts":"2026-09-30T10:00:00Z","type":"spawn_gate_refused","source":"agents","data":{"reason":"lead_share","name":"t-w-glm","substrate":"bg","gate":"python"}}"#,
        "\n",
        r#"{"ts":"2026-09-30T10:01:00Z","type":"worker_silent","source":"daemon","data":{"handle":"t-w","harness":"claude","age_s":802,"deadline_s":600,"node":null}}"#,
        "\n",
        r#"{"ts":"2026-09-30T10:02:00Z","type":"blocked","source":"target","data":{"reason":"need a lever","kind":"help"},"node":"nd-aaaa","harness":"claude"}"#,
        "\n",
        r#"{"ts":"2026-09-30T10:03:00Z","type":"fno_update_started","source":"python","data":{"new_rev":"55f04eda70a99c3f4e72a3cfe62e80d219c66d6f"}}"#,
        "\n",
        r#"{"ts":"2026-09-30T10:04:00Z","type":"fno_update_installed","source":"python","data":{"new_rev":"55f04eda70a99c3f4e72a3cfe62e80d219c66d6f"}}"#,
        "\n",
        r#"{"ts":"2026-09-30T10:05:00Z","type":"fno_update_failed","source":"python","data":{"rc":"1","stage":"install","reason":"install exited 1"}}"#,
        "\n",
        r#"{"ts":"2026-09-30T10:07:00Z","type":"mail_escalation","source":"target","cwd":"/work/repo","data":{"reason":"attended-miss","sender":"c698b69a","recipient":"operator","summary":"mux test was a flake\nsecond line","msg_id":"msg-1"}}"#,
        "\n",
        r#"{"ts":"2026-09-30T10:08:00Z","type":"mail_escalation","source":"target","data":{"reason":"question","sender":"c698b69a","recipient":"operator","summary":"which branch?"}}"#,
        "\n",
        r#"{"ts":"2026-09-30T10:09:00Z","type":"main_ci_changed","source":"agents","data":{"repo":"o/r","sha":"0123456789abcdef","state":"red","previous_state":"green","failing_checks":["cli-ci","guards"]}}"#,
    );
    let daemon = r#"{"ts":"2026-09-30T10:06:00Z","type":"daemon_started","source":"daemon","data":{"pid":15714,"version":"0.4.1","recovery_mode":"preserve"}}"#;
    let p = project("", &[], &[], "", "", daemon, main, None);
    let find = |k: &str| {
        p.rows
            .iter()
            .find(|r| r.kind == k)
            .unwrap_or_else(|| panic!("no {k} row"))
    };
    assert_eq!(
        find("session_spawn_refused").title,
        "spawn refused (lead_share): t-w-glm"
    );
    assert_eq!(
        find("session_spawn_refused").reason.as_deref(),
        Some("lead_share")
    );
    assert_eq!(find("worker_stalled").title, "t-w silent 802s");
    assert_eq!(find("worker_stalled").area, "agents");
    assert_eq!(find("help_emitted").node.as_deref(), Some("nd-aaaa"));
    assert_eq!(find("help_emitted").title, "help: need a lever");
    assert_eq!(
        find("update_started").title,
        "fno update started (55f04eda)"
    );
    assert_eq!(find("update_finished").area, "fleet");
    assert_eq!(
        p.rows
            .iter()
            .filter(|r| r.kind == "update_finished")
            .count(),
        2,
        "installed and failed both fold into update_finished"
    );
    assert_eq!(find("daemon_restarted").title, "daemon 0.4.1 pid 15714");
    let ci = find("main_ci_changed");
    assert_eq!(ci.title, "o/r main CI red at 01234567 (cli-ci, guards)");
    assert_eq!(ci.area, "ci");
    assert_eq!(ci.reason.as_deref(), Some("cli-ci, guards"));
    let mail = find("mail_to_user");
    assert_eq!(mail.title, "c698b69a to operator: mux test was a flake");
    assert_eq!(mail.area, "mail");
    assert_eq!(mail.cwd.as_deref(), Some("/work/repo"));
    assert_eq!(mail.reason.as_deref(), Some("attended-miss"));
    assert_eq!(mail.r#ref.as_deref(), Some("msg-1"));
    assert_eq!(
        p.rows
            .iter()
            .filter(|r| r.kind == "mail_to_user")
            .map(|r| r.reason.as_deref().unwrap_or_default())
            .collect::<Vec<_>>(),
        ["attended-miss", "question"],
        "every escalation reason projects: a mail question has no question_asked row"
    );

    let mut entry = graph_fixture().remove(0);
    entry
        .as_object_mut()
        .unwrap()
        .insert("merge_status".to_string(), serde_json::json!("merged"));
    let p = project("", &[entry], &[], "", "", "", "", None);
    assert!(
        kinds(&p.rows).contains(&"pr_merged"),
        "{:?}",
        kinds(&p.rows)
    );
    assert!(!kinds(&p.rows).contains(&"node_ended"));
    let merged = p.rows.iter().find(|r| r.kind == "pr_merged").unwrap();
    assert_eq!(merged.r#ref.as_deref(), Some("1395"));
    assert_eq!(merged.area, "ship");

    let a = parse_args(&[
        "--kind".to_string(),
        String::new(),
        "--harness".into(),
        "codex".into(),
        "--until-epoch".into(),
        "123".into(),
    ])
    .unwrap();
    assert_eq!(a.pre.kind, None, "an empty flag value is dropped");
    assert_eq!(a.pre.harness.as_deref(), Some("codex"));
    assert_eq!(a.until_epoch, Some(123));
}

fn removal_fixture() -> crate::removals::Removal {
    crate::removals::Removal {
        ts: "2026-09-06T10:00:00Z".into(),
        name: "t-d145".into(),
        short_id: Some("d145".into()),
        harness: Some("claude".into()),
        session_id: Some("00847995-e0db-47c2-ab5b-24468ba1a4f5".into()),
        node: Some("nd-aaaa".into()),
        removed_by: "gc-sweep".into(),
        command: None,
        reason: Some("every named node done: nd-aaaa".into()),
        cause: Some("agent_row_reaped".into()),
        cause_at: Some("2026-09-06T10:00:00Z".into()),
        team: None,
        resume: Some("claude --resume 00847995".into()),
        cwd: Some("/tmp/wt".into()),
        trigger: Some("unattended".into()),
        model: None,
        receipt: Some(std::path::PathBuf::from("/tmp/reap-t-d145.json")),
    }
}

#[test]
fn reap_rows() {
    let r = removal_fixture();
    let p = project("", &[], std::slice::from_ref(&r), "", "", "", "", None);
    let row = p
        .rows
        .iter()
        .find(|row| row.kind == "session_reaped")
        .expect("one reaped row");
    assert!(row.title.contains("t-d145"), "title was {}", row.title);
    // The remover moved to the actor field; the title says what happened.
    assert_eq!(row.title, "t-d145 removed", "title was {}", row.title);
    assert_eq!(row.name.as_deref(), Some("t-d145"));
    assert_eq!(row.actor.as_deref(), Some("gc-sweep"));
    assert_eq!(
        row.reason.as_deref(),
        Some("every named node done: nd-aaaa")
    );
    assert_eq!(
        row.detail.as_deref(),
        Some("resume: claude --resume 00847995 - cwd /tmp/wt - trigger unattended")
    );
    assert_eq!(row.node.as_deref(), Some("nd-aaaa"));
    assert_eq!(
        row.session_id.as_deref(),
        Some("00847995-e0db-47c2-ab5b-24468ba1a4f5")
    );
    let only_reaped = filter_rows(
        p.rows,
        &Page::default(),
        &Prefilter {
            kind: Some("session_reaped".into()),
            ..Default::default()
        },
        None,
        None,
    );
    assert_eq!(only_reaped.len(), 1);

    let mut r = removal_fixture();
    r.removed_by.clear();
    r.trigger = None;
    let p = project("", &[], std::slice::from_ref(&r), "", "", "", "", None);
    let row = p
        .rows
        .iter()
        .find(|row| row.kind == "session_reaped")
        .expect("one reaped row");
    assert_eq!(row.title, "t-d145 removed", "title was {}", row.title);
    assert_eq!(row.actor, None);
    assert!(
        row.detail
            .as_deref()
            .is_some_and(|d| d.ends_with("trigger unknown")),
        "detail was {:?}",
        row.detail
    );

    let mut r = removal_fixture();
    r.model = Some("glm-5.3-flash[1m]".into());
    let p = project("", &[], std::slice::from_ref(&r), "", "", "", "", None);
    let row = p
        .rows
        .iter()
        .find(|row| row.kind == "session_reaped")
        .expect("one reaped row");
    assert_eq!(row.model.as_deref(), Some("glm-5.3-flash[1m]"));
    // A receipt without the field stays silent rather than inventing one.
    let p = project(
        "",
        &[],
        std::slice::from_ref(&removal_fixture()),
        "",
        "",
        "",
        "",
        None,
    );
    let bare = p
        .rows
        .iter()
        .find(|row| row.kind == "session_reaped")
        .expect("one reaped row");
    assert_eq!(bare.model, None);

    let home = AgentsHome::at(std::path::PathBuf::from(
        "/nonexistent/fno-feed-test/agents",
    ));
    let (removals, notes) = crate::removals::read(&home, None);
    assert!(removals.is_empty());
    assert!(
        notes
            .iter()
            .any(|n| n.contains("reap-receipts store skipped")),
        "notes were {notes:?}"
    );
}

// A pre-stamp receipt carries no writer. The feed once invented the
// word `reap` for it; now the title says what happened and the actor
// stays empty rather than naming a door nobody named.

// The receipt outlives the registry row, so it is the only surviving
// record of the lane. A provenance view that drops it reports NOT
// RECORDED for a model the store is holding.

/// The preview prints a body, not JSON: the two output flags refuse.
#[test]
fn otlp_refuses_json() {
    let err = parse_args(&["--otlp".into(), "--json".into()]).unwrap_err();
    assert_eq!(err, "--otlp and --json cannot combine");
}
