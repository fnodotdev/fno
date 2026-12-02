use super::*;

struct ScriptedPost {
    responses: Vec<HttpResult>,
    bodies: std::cell::RefCell<Vec<(String, String)>>,
}

impl ScriptedPost {
    fn ok() -> Self {
        ScriptedPost {
            responses: vec![HttpResult {
                ok: true,
                status: Some(200),
                retry_after: None,
            }],
            bodies: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl HttpPost for ScriptedPost {
    fn post(
        &mut self,
        url: &str,
        content_type: &str,
        body: &str,
        _timeout_secs: u64,
    ) -> HttpResult {
        self.bodies
            .borrow_mut()
            .push((format!("{url}|{content_type}"), body.to_string()));
        self.responses.pop().unwrap_or(HttpResult {
            ok: false,
            status: None,
            retry_after: None,
        })
    }
}

fn sink(name: &str, kind: &str, events: &[&str]) -> SinkConfig {
    SinkConfig {
        name: name.to_string(),
        kind: kind.to_string(),
        events: events.iter().map(|s| s.to_string()).collect(),
        match_keys: BTreeMap::new(),
        url: Some("https://example.invalid/hook".to_string()),
        url_env: None,
        template: None,
        field: "content".to_string(),
        raw_body: false,
        cloudevents: false,
        enabled: true,
        scope: None,
    }
}

#[test]
fn cloudevents_id_is_deterministic_and_ascii_escaped() {
    let event = json!({"ts": "2026-01-01T00:00:00Z", "type": "task_done",
                           "run": "r1", "source": "target", "data": {"note": "caf\u{e9}"}});
    let wrap = cloudevents_wrap(&event);
    let id = wrap.get("id").and_then(Value::as_str).unwrap();
    let digest = &id[id.rfind(':').unwrap() + 1..];
    assert_eq!(digest.len(), 8);
    // ensure_ascii: the canonical form hashes é, not UTF-8 bytes.
    let wrap2 = cloudevents_wrap(&event);
    assert_eq!(wrap, wrap2);
    let canonical = python_json_compact_ascii(&event);
    assert!(canonical.contains("\\u00e9"), "{canonical}");
}

#[test]
fn template_reads_top_level_and_nested_data_paths() {
    let event = json!({"type": "task_done", "run": "r1", "data": {"outcome": "ok"}});
    assert_eq!(
        render_template(Some("{type}/{run}"), &event),
        "task_done/r1"
    );
    assert_eq!(render_template(Some("{data.outcome}"), &event), "ok");
    assert_eq!(render_template(Some("[{nope}]"), &event), "[]");
    assert_eq!(render_template(Some("[{data.nope.deep}]"), &event), "[]");
    assert_eq!(render_template(Some("[{0}]"), &event), "[]");
    assert_eq!(render_template(Some("{unbalanced"), &event), "{unbalanced");
}

#[test]
fn text_webhook_defangs_slack_tokens_but_not_discord() {
    let event = json!({"type": "task_done", "data": {"reason": "<!channel x"}});
    let mut slack = sink("s", "text-webhook", &["task_done"]);
    slack.field = "text".to_string();
    slack.template = Some("<!channel {type}".to_string());
    let mut post = ScriptedPost::ok();
    let tuning = FanoutTuning::default();
    let (status, _) = dispatch_text_webhook(&slack, &event, &tuning, &mut post);
    assert_eq!(status, DELIVERED);
    assert!(
        post.bodies.borrow()[0].1.contains("&lt;!channel"),
        "{:?}",
        post.bodies.borrow()
    );
    let mut discord = sink("d", "text-webhook", &["task_done"]);
    discord.field = "content".to_string();
    discord.template = Some("<!channel {type}".to_string());
    let mut post = ScriptedPost::ok();
    let (status, _) = dispatch_text_webhook(&discord, &event, &tuning, &mut post);
    assert_eq!(status, DELIVERED);
    let body = &post.bodies.borrow()[0].1;
    assert!(body.contains("<!channel"), "{body}");
    assert!(body.contains("allowed_mentions"), "{body}");
}

#[test]
fn raw_body_posts_text_plain_verbatim() {
    let event = json!({"type": "task_done", "data": {}});
    let mut s = sink("n", "text-webhook", &["task_done"]);
    s.raw_body = true;
    s.template = Some("raw {type}".to_string());
    let mut post = ScriptedPost::ok();
    let tuning = FanoutTuning::default();
    let (status, _) = dispatch_text_webhook(&s, &event, &tuning, &mut post);
    assert_eq!(status, DELIVERED);
    let (meta, body) = &post.bodies.borrow()[0];
    assert!(meta.ends_with("text/plain"), "{meta}");
    assert_eq!(body, "raw task_done");
}

#[test]
fn non_transient_4xx_drops_and_transient_short_circuits() {
    let tuning = FanoutTuning {
        http_timeout_secs: 0.01,
        retries: 0,
        short_circuit_backoff_secs: 0.0,
    };
    let mut permanent = ScriptedPost {
        responses: vec![HttpResult {
            ok: false,
            status: Some(422),
            retry_after: None,
        }],
        bodies: Default::default(),
    };
    let (status, detail) = deliver(&mut permanent, "u", "b", "application/json", &tuning);
    assert_eq!(status, DROPPED);
    assert_eq!(detail, "http 422");
    let mut transient = ScriptedPost {
        responses: vec![HttpResult {
            ok: false,
            status: None,
            retry_after: None,
        }],
        bodies: Default::default(),
    };
    let (status, detail) = deliver(&mut transient, "u", "b", "application/json", &tuning);
    assert_eq!(status, SHORT_CIRCUIT);
    assert_eq!(detail, "exhausted retries (connect-class)");
}

#[test]
fn progress_line_joins_kind_outcome_reason() {
    let event = json!({"type": "task_done", "outcome": "ok",
                           "data": {"reason": "ci red"}});
    assert_eq!(progress_line(&event), "task_done - ok - ci red");
}

#[test]
fn tick_lock_drop_wakes_the_renewer() {
    // The external review round's P1: a renewer parked in an
    // uninterruptible sleep made every Drop join wait out the 30s renew
    // interval, taxing every fast tick. The condvar wakes the thread at
    // once, so the drop must return well under one interval.
    let dir = std::env::temp_dir().join(format!("fno-ticklock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let started = std::time::Instant::now();
    {
        let lock = TickLock::acquire(&dir).expect("lock acquires in a fresh temp dir");
        drop(lock);
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "TickLock::drop waited out the renew interval: {elapsed:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ── lead-mail sink tests ───────────────────────────────────

/// Recording fake for the lead-mail seam, the `HttpPost` shape: the
/// closure handed to dispatch_event only forwards into it.
struct LeadFake {
    answer: LeadSendOutcome,
    calls: std::cell::RefCell<Vec<(String, String)>>,
}

impl LeadFake {
    fn ok(holder: &str) -> Self {
        LeadFake {
            answer: LeadSendOutcome::Mailed(vec![holder.to_string()]),
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }

    fn absent() -> Self {
        LeadFake {
            answer: LeadSendOutcome::Absent(format!("lead mail: no live team answers {:?}", "fno")),
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }

    fn append_failed() -> Self {
        LeadFake {
            answer: LeadSendOutcome::Failed("lead mail: bus append failed: disk full".to_string()),
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }

    fn send(&self, scope: &str, text: &str) -> LeadSendOutcome {
        self.calls
            .borrow_mut()
            .push((scope.to_string(), text.to_string()));
        match &self.answer {
            LeadSendOutcome::Mailed(h) => LeadSendOutcome::Mailed(h.clone()),
            LeadSendOutcome::Absent(e) => LeadSendOutcome::Absent(e.clone()),
            LeadSendOutcome::Failed(e) => LeadSendOutcome::Failed(e.clone()),
        }
    }
}

#[test]
fn lead_mail_row_requires_a_scope() {
    let err = parse_sink(&json!({"name": "lm", "type": "lead-mail"}))
        .expect_err("a lead-mail row without a scope must refuse");
    assert!(err.contains("requires a non-blank scope"), "{err}");
    let ok = parse_sink(&json!(
        {"name": "lm", "type": "lead-mail", "scope": "fnh,fno", "events": ["task_done"]}
    ))
    .expect("a scoped lead-mail row must load");
    assert_eq!(ok.scope.as_deref(), Some("fnh,fno"));
    assert_eq!(ok.events.len(), 1);
}

#[test]
fn lead_mail_absent_scope_is_noop_and_append_failure_drops() {
    let mut s = sink("lm", "lead-mail", &["task_done"]);
    s.scope = Some("fno".to_string());
    let event = json!({"type": "task_done", "run": "r1", "data": {}});
    let f1 = LeadFake::absent();
    let (status, _) = dispatch_event(
        &s,
        &event,
        &FanoutTuning::default(),
        Path::new("."),
        &mut ScriptedPost::ok(),
        &mut |a: &str, b: &str| f1.send(a, b),
    );
    assert_eq!(status, DELIVERED, "absent lead reads as a no-op advance");
    assert_eq!(f1.calls.borrow().len(), 1);
    let f2 = LeadFake::append_failed();
    let (status2, _) = dispatch_event(
        &s,
        &event,
        &FanoutTuning::default(),
        Path::new("."),
        &mut ScriptedPost::ok(),
        &mut |a: &str, b: &str| f2.send(a, b),
    );
    assert_eq!(
        status2, DROPPED,
        "an append failure drops with an errors row"
    );
    assert!(matches!(f2.answer, LeadSendOutcome::Failed(_)));
}

#[test]
fn lead_mail_sink_skips_unlisted_kinds_without_calling_the_send() {
    let mut s = sink("lm", "lead-mail", &["run_summary"]);
    s.scope = Some("fno".to_string());
    let event = json!({"type": "task_done", "run": "r1", "data": {}});
    // The events filter is the sweep's, one writer: run_locked drops the
    // row before any dispatch, so the send never sees an unlisted kind.
    assert!(!matches(&s, &event), "the kind filter must drop the row");
}

#[test]
fn lead_mail_sink_delivers_one_line_to_the_scope_holder() {
    let f = LeadFake::ok("lead-a");
    let mut s = sink("lm", "lead-mail", &["task_done"]);
    s.scope = Some("fno".to_string());
    let event = json!({"ts": "2026-01-01T00:00:00Z", "type": "task_done",
                               "run": "r1", "node": "n1", "outcome": "SUCCESS", "data": {}});
    let (status, _) = dispatch_event(
        &s,
        &event,
        &FanoutTuning::default(),
        Path::new("."),
        &mut ScriptedPost::ok(),
        &mut |a: &str, b: &str| f.send(a, b),
    );
    assert_eq!(status, DELIVERED);
    assert_eq!(
        f.calls.borrow().as_slice(),
        [(
            "fno".to_string(),
            "[fno:task_done] run=r1 node=n1: SUCCESS".to_string()
        )]
    );
}
