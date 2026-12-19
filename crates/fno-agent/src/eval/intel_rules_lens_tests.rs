use super::*;

fn span(
    days_ago: i64,
    rule: &str,
    id: &str,
    session: &str,
    excerpt: Option<&str>,
) -> (i64, String) {
    let mut data = serde_json::json!({"span_kind": "block", "rule": rule, "excerpt": excerpt,
            "trace": {"span_id": id, "actor_session": session}});
    // Fires s-1 and s-3 carry fnod's advisory score; s-2 was unscored.
    match id {
        "s-1" => data["fnod_is_ask"] = serde_json::json!(0.9),
        "s-3" => data["fnod_is_ask"] = serde_json::json!(0.1),
        _ => {}
    }
    (
        30 * DAY_MS - days_ago * DAY_MS,
        serde_json::json!({"type": "decision_span", "data": data}).to_string(),
    )
}

#[test]
fn rule_lens_counts_fires_reads_judge_rows_and_scores_pending_ones() {
    let rows = vec![
        span(1, "chat_ask_unfiled", "s-1", "aaaa0001", Some("Which one?")),
        span(2, "chat_ask_unfiled", "s-2", "aaaa0001", None),
        span(20, "chat_ask_unfiled", "s-3", "bbbb0002", None),
        span(1, "decided_ask_fyi", "s-4", "bbbb0002", None),
        // A span with no rule is a route or ask span, not a fire.
        (
            0,
            r#"{"type":"decision_span","data":{"span_kind":"route"}}"#.to_string(),
        ),
    ];
    let labels = parse_labels(
            "{\"span_id\":\"s-1\",\"verdict\":\"true\"}\n\n{\"span_id\":\"s-3\",\"verdict\":\"false\"}\n",
        )
        .unwrap();
    let report = fold(&rows, &labels, 30 * DAY_MS, Some(2));
    assert_eq!(report.len(), 2);
    let chat = &report[0];
    assert_eq!(chat.rule, "chat_ask_unfiled");
    assert_eq!((chat.fires, chat.sessions, chat.last_7d), (3, 2, 2));
    assert_eq!((chat.labeled, chat.false_fires), (2, 1));
    assert_eq!((chat.fnod_yes, chat.fnod_no), (1, 1));
    // The unlabeled fire leads the sample so the next pass labels it.
    let ids: Vec<&str> = chat.sample.iter().map(|f| f.span_id.as_str()).collect();
    assert_eq!(ids, vec!["s-2", "s-1"]);
    assert_eq!(chat.sample[1].evidence.as_deref(), Some("Which one?"));
    assert_eq!(fold(&rows, &labels, 30 * DAY_MS, None)[0].sample.len(), 3);
    assert!(parse_labels("{\"span_id\":\"s-1\",\"verdict\":\"maybe\"}").is_err());
    judge_leg();
    scorer_leg();
}

/// The judge rows of a window, as the file holds them.
fn parse(rows: &[Value]) -> Vec<crate::event_rules::JudgeRow> {
    rows.iter()
        .filter_map(|row| serde_json::from_value(row.clone()).ok())
        .collect()
}

/// The judge leg of the owner test: the section reads coverage per
/// machine and day, verdict counts per judge with the labeled share a
/// labels file calls wrong, and the ask pair beside the keyword lint.
/// With no row it names the window.
fn judge_leg() {
    assert_eq!(
        judge_lines(&fold_judge(&[], &[], &HashMap::new()), 7, None),
        vec!["judge rows: no judge rows in 7 days"]
    );
    let request = |machine: &str, day: &str, fnod: &str, key: &str, id: &str| {
        json!({"ts": format!("{day}T10:00:00Z"), "phase": "request", "span_id": id,
                "session": "s", "matched_event": key, "machine": machine, "fnod": fnod,
                "excerpt": "done"})
    };
    let verdict = |judge: &str, value: &str, id: &str, key: &str, ms: i64| {
        json!({"ts": "2026-11-24T10:00:00Z", "phase": "verdict",
                "span_id": format!("s-v-{id}-{judge}"),
                "judge_of": id, "judge": judge, "verdict": value, "matched_event": key,
                "fnod_ms": ms})
    };
    let judge = vec![
        request("studio-a", "2026-11-24", "down", "stop:a:1", "s-r1"),
        request("laptop-b", "2026-11-23", "down", "stop:b:9", "s-r4"),
        request("laptop-b", "2026-11-24", "up", "stop:b:1", "s-r2"),
        request("laptop-b", "2026-11-24", "up", "stop:b:2", "s-r3"),
        request("laptop-b", "2026-11-24", "up", "stop:b:3", "s-r5"),
        request("laptop-b", "2026-11-24", "up", "stop:b:4", "s-r6"),
        verdict("is_ask", "yes", "s-r2", "stop:b:1", 900),
        verdict("D3241", "obeys", "s-r2", "stop:b:1", 600),
        verdict("is_ask", "no", "s-r3", "stop:b:2", 300),
        verdict("is_ask", "yes", "s-r5", "stop:b:3", 600),
    ];
    let block = |key: &str| {
        (
            0,
            json!({"type": "decision_span", "data": {"span_kind": "block",
                    "rule": "chat_ask_unfiled", "matched_event": key,
                    "trace": {"span_id": "s-k1", "actor_session": "aaaa0001"}}})
            .to_string(),
        )
    };
    // A person marks the D3241 verdict right and one is_ask no wrong.
    let labels = HashMap::from([
        ("s-v-s-r2-D3241".to_string(), true),
        ("s-v-s-r3-is_ask".to_string(), false),
    ]);
    let j = fold_judge(
        &[block("stop:b:1"), block("stop:b:2")],
        &parse(&judge),
        &labels,
    );
    assert_eq!((j.requests, j.scored, j.skipped, j.pending), (6, 3, 2, 1));
    assert_eq!((j.both, j.keyword_only, j.judge_only), (1, 1, 1));
    assert_eq!(j.ms, vec![900.0, 300.0, 600.0]);
    let marked: Vec<String> = j
        .sample
        .iter()
        .map(|a| format!("{}/{}", a.judge, a.verdict))
        .collect();
    assert_eq!(marked, ["is_ask/yes", "is_ask/yes"]);
    assert!(j.sample.iter().all(|a| a.evidence == "done"));
    let lines = judge_lines(&j, 7, Some(4));
    let text = lines.join("\n");
    for wanted in [
        "judge rows (days 7): requests 6, scored 3, skipped 2, pending 1",
        "studio-a 2026-11-24: 1 requests, 0 scored, 1 skipped, 0 pending",
        "laptop-b 2026-11-23: 1 requests, 0 scored, 1 skipped, 0 pending",
        "laptop-b 2026-11-24: 4 requests, 3 scored, 0 skipped, 1 pending",
        "skipped while fnod was: down 2",
        "judge:is_ask: no 1  yes 2\n    labeled 1, wrong 1",
        "judge:D3241: obeys 1\n    labeled 1, wrong 0",
        "fnod_ms p50 600 p90 900",
        "ask pair by stop key: both 1, keyword-only 1, judge-only 1",
        "untagged laws: 4 (tag them in the file fnod.judge.tags_file names)",
    ] {
        assert!(text.contains(wanted), "missing {wanted:?} in:\n{text}");
    }
    assert!(judge_lines(&j, 7, Some(0))
        .join("\n")
        .contains("untagged laws: 0"));
}

/// The scorer leg of the owner test: it asks fnod once per request, in
/// one pass, and every verdict row names its request. A scored request
/// is left alone on the next run, and a request fnod failed whole stays
/// pending.
fn scorer_leg() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    let config = |url: &str| {
        std::fs::write(
            dir.path().join(".fno/config.toml"),
            format!("[fnod]\nurl = \"{url}\"\n"),
        )
        .unwrap();
    };
    let reply = r#"{"answers":{"is_ask":{"type":"noul","noul":0.3},"d-test0001":{"type":"choice","choice":"obeys","probabilities":{"obeys":0.8,"breaks":0.1,"not_applicable":0.1}}}}"#;
    let (url, server) = crate::fnod::tests::serve_once(reply, std::time::Duration::ZERO);
    config(&url);
    let journal = dir.path().join("events.jsonl");
    let request = |id: &str, key: &str| {
        json!({"ts": "2026-11-24T10:00:00Z", "phase": "request", "span_id": id,
                "session": "s", "matched_event": key, "machine": "laptop-b", "fnod": "up",
                "rules": ["d-test0001"], "judge_dropped": 0, "judge_state": 0,
                "excerpt": "Read the status, then merged."})
    };
    crate::event_rules::append_judge_rows(&journal, &[request("s-req00001", "stop:s:b1")]);
    let laws = vec![Law {
        decision_id: "d-test0001".to_string(),
        decision: "Read state before you state it.".to_string(),
    }];
    let window = judge_window(&journal, None);
    assert_eq!(
        score(dir.path(), &journal, &window, &laws, &HashMap::new()),
        1
    );
    let sent: Value = serde_json::from_str(&server.join().unwrap()).unwrap();
    assert_eq!(
        sent.pointer("/state/message"),
        Some(&json!("Read the status, then merged."))
    );
    assert_eq!(
        sent.pointer("/state/rules/0/text"),
        Some(&json!("Read state before you state it."))
    );
    let rows = crate::event_rules::judge_rows(&journal);
    let verdicts: Vec<&crate::event_rules::JudgeRow> =
        rows.iter().filter(|r| r.phase == "verdict").collect();
    let [is_ask, law] = <[&crate::event_rules::JudgeRow; 2]>::try_from(verdicts).unwrap();
    for v in [is_ask, law] {
        assert_eq!(v.judge_of.as_deref(), Some("s-req00001"));
        assert_eq!(v.matched_event, "stop:s:b1");
        assert_eq!(v.machine, "laptop-b");
    }
    assert_eq!(
        (is_ask.judge.as_deref(), is_ask.verdict.as_deref()),
        (Some("is_ask"), Some("no"))
    );
    assert_eq!(
        (law.judge.as_deref(), law.verdict.as_deref()),
        (Some("d-test0001"), Some("obeys"))
    );
    assert_eq!(law.escalate.as_deref(), Some("model"));
    assert_eq!(
        score(
            dir.path(),
            &journal,
            &judge_window(&journal, None),
            &laws,
            &HashMap::new()
        ),
        0
    );

    // fnod is down: no verdict lands, so the request waits for a later run.
    crate::event_rules::append_judge_rows(&journal, &[request("s-req00002", "stop:s:b2")]);
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    config(&format!("http://{}", closed.local_addr().unwrap()));
    drop(closed);
    let window = judge_window(&journal, None);
    let none = HashMap::new();
    assert_eq!(score(dir.path(), &journal, &window, &laws, &none), 0);
    let j = fold_judge(&[], &window, &HashMap::new());
    assert_eq!((j.scored, j.pending), (1, 1));

    let (url, server) = crate::fnod::tests::serve_once(reply, std::time::Duration::ZERO);
    config(&url);
    assert_eq!(score(dir.path(), &journal, &window, &laws, &none), 1);
    server.join().unwrap();
    let j = fold_judge(&[], &judge_window(&journal, None), &HashMap::new());
    assert_eq!((j.scored, j.pending), (2, 0));
}
