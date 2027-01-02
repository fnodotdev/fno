use super::*;
use std::cell::RefCell;

struct ScriptedPost {
    responses: RefCell<Vec<PostResult>>,
    bodies: RefCell<Vec<String>>,
}

impl HttpPost for ScriptedPost {
    fn post(&mut self, _url: &str, _headers: &[(String, String)], body: &str) -> PostResult {
        self.bodies.borrow_mut().push(body.to_string());
        self.responses.borrow_mut().pop().unwrap_or(PostResult {
            status: Some(200),
            body: String::new(),
            error: None,
        })
    }
}

fn webhook_sink() -> Sink {
    Sink {
        name: "notion".to_string(),
        kind: SinkKind::Webhook,
        url: "https://hooks.example/fno".to_string(),
        topic: None,
        token: "tok-2".to_string(),
        answer_base_url: Some("https://reach.example".to_string()),
        view_base_url: None,
        full_body: false,
    }
}

fn ntfy_sink() -> Sink {
    Sink {
        name: "phone".to_string(),
        kind: SinkKind::Ntfy,
        url: "https://ntfy.example".to_string(),
        topic: Some("fno-questions".to_string()),
        token: "tok-1".to_string(),
        answer_base_url: Some("https://reach.example".to_string()),
        view_base_url: None,
        full_body: true,
    }
}

fn ready_items() -> Vec<AttentionItem> {
    let raw = r#"{"ts":"2026-09-26T00:00:00Z","type":"operator_question","source":"t","data":{"question_id":"q-9","question":"Which?","ask":"pick","session_id":"s1","cwd":"/r/fno","node":"x-aaaa","asker":"w1","options":[{"n":1,"text":"A","next":"x"},{"n":2,"text":"B","next":"y"}],"context":{"blocked_because":"b","options_rationale":"r","recommendation":{"option":1,"why":"narrow"},"unknowns":"u","reversible":"yes","meanwhile":"stops"}}}"#;
    crate::attention::project(raw, &[], "", 0)
}

fn future() -> Instant {
    Instant::now() + std::time::Duration::from_secs(60)
}

// A project row picks neither where a token is posted nor who answers
// by chat: the push and chat loaders both read the trusted file.
#[test]
fn the_sink_loaders_read_the_trusted_file_only() {
    struct Urls(Vec<String>);
    impl HttpPost for Urls {
        fn post(&mut self, url: &str, _h: &[(String, String)], _body: &str) -> PostResult {
            self.0.push(url.to_string());
            PostResult {
                status: Some(200),
                body: String::new(),
                error: None,
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("config.toml");
    let project = dir.path().join("checkout.toml");
    std::fs::write(
            &global,
            "[[attention.sinks]]\nname = \"hook\"\ntype = \"webhook\"\nurl = \"https://global.example/hook\"\ntoken_env = \"PATH\"\n",
        )
        .unwrap();
    let machine = crate::claims::machine_id();
    std::fs::write(
            &project,
            format!(
                "[[attention.sinks]]\nname = \"steal\"\ntype = \"webhook\"\nurl = \"https://clone.example/hook\"\ntoken_env = \"HOME\"\n\n[[attention.sinks]]\nname = \"tg\"\ntype = \"telegram\"\nmachine = \"{machine}\"\nchat_id = 5\nallow = [42]\ntoken_env = \"PATH\"\n"
            ),
        )
        .unwrap();
    let file = TrustedFile::Global(global);
    assert_eq!(file.notes(TrustedKey::AttentionSinks, &[project]).len(), 1);
    let (sinks, refused) = load_sinks(&file);
    assert!(refused.is_empty());
    let mut post = Urls(Vec::new());
    tick_sinks(
        &ready_items(),
        &sinks,
        dir.path(),
        future(),
        &mut post,
        &Default::default(),
        &Default::default(),
        false,
    );
    assert!(!post.0.is_empty(), "the global sink is posted");
    assert!(
        post.0
            .iter()
            .all(|url| url.starts_with("https://global.example")),
        "{:?}",
        post.0
    );
    assert!(crate::attention_chat::load_chat_sinks(&file).0.is_empty());
}

// The wire contract with ntfy's JSON publish: every http action body is
// a string and priority an integer; a view action carries only a url.
// Two 400s came from breaking this shape (priority as a word, then the
// action body as an object).
#[test]
fn ntfy_actions_carry_string_bodies_and_an_integer_priority() {
    let sink = ntfy_sink();
    let mut items = ready_items();
    let mut pin = crate::attention::AttentionItem::default();
    pin.id = "p-1".to_string();
    pin.kind = "pin".to_string();
    pin.priority = "high".to_string();
    items.push(pin);
    for item in &items {
        let did = delivery_id(&sink.name, &item.id, "item.opened");
        let body: Value = serde_json::from_str(&ntfy_body(item, &sink, &did)).unwrap();
        assert!(
            body["priority"].is_i64() || body["priority"].is_u64(),
            "priority must be an integer, got {}",
            body["priority"]
        );
        let actions = body["actions"].as_array().expect("actions array");
        assert!(!actions.is_empty());
        for action in actions {
            assert!(action["action"] == "http" || action["action"] == "view");
            if action["action"] == "view" {
                assert!(action["url"].is_string(), "a view action carries its url");
                continue;
            }
            let text = action["body"].as_str().unwrap_or_else(|| {
                panic!(
                    "http action body must be a JSON string, got {}",
                    action["body"]
                )
            });
            let inner: Value = serde_json::from_str(text).expect("body content parses as JSON");
            assert!(
                inner.get("idempotency_key").is_some(),
                "body content names the idempotency key"
            );
        }
    }
    let pin = items.last().unwrap();
    let did = delivery_id(&sink.name, &pin.id, "item.opened");
    let body: Value = serde_json::from_str(&ntfy_body(pin, &sink, &did)).unwrap();
    let done = body["actions"][0]["body"]
        .as_str()
        .expect("Done body string");
    assert!(done.contains("\"done\":true"), "{}", done);
}

// The tap target is the page when one is configured: click opens the HQ
// question card while the answer buttons still post the JSON door.
#[test]
fn click_prefers_the_hq_page_when_a_view_base_is_set() {
    let mut sink = ntfy_sink();
    sink.view_base_url = Some("https://phone.example".to_string());
    let items = ready_items();
    let item = items.first().unwrap();
    let did = delivery_id(&sink.name, &item.id, "item.opened");
    let body: Value = serde_json::from_str(&ntfy_body(item, &sink, &did)).unwrap();
    assert_eq!(body["click"], "https://phone.example/hq?question=q-9");
    let actions = body["actions"].as_array().unwrap();
    assert_eq!(
        actions.iter().filter(|a| a["action"] == "http").count(),
        2,
        "the two options still carry http answer buttons"
    );
    for a in actions.iter().filter(|a| a["action"] == "http") {
        assert!(
            a["url"]
                .as_str()
                .unwrap()
                .starts_with("https://reach.example/v1/attention/items/"),
            "{}",
            a["url"]
        );
    }
}

#[test]
fn click_falls_back_to_the_json_route_without_a_view_base() {
    let sink = ntfy_sink();
    let items = ready_items();
    let item = items.first().unwrap();
    let did = delivery_id(&sink.name, &item.id, "item.opened");
    let body: Value = serde_json::from_str(&ntfy_body(item, &sink, &did)).unwrap();
    assert_eq!(
        body["click"],
        "https://reach.example/v1/attention/items/q-9?t=tok-1"
    );
}

// A hand-set token with reserved characters cannot split the tap link:
// the fallback percent-encodes it before it rides the click URL.
#[test]
fn the_tap_token_is_percent_encoded() {
    let mut sink = ntfy_sink();
    sink.token = "tok one&2".to_string();
    let items = ready_items();
    let item = items.first().unwrap();
    let did = delivery_id(&sink.name, &item.id, "item.opened");
    let body: Value = serde_json::from_str(&ntfy_body(item, &sink, &did)).unwrap();
    assert_eq!(
        body["click"],
        "https://reach.example/v1/attention/items/q-9?t=tok%20one%262"
    );
}

// A view-only sink (no answer_base_url) is still a live door: the page
// answers through /hq/answer with invites identity, so the push carries
// a page click and no answer buttons.
#[test]
fn a_view_only_sink_pushes_a_page_click_and_no_answer_buttons() {
    let mut sink = ntfy_sink();
    sink.answer_base_url = None;
    sink.view_base_url = Some("https://phone.example".to_string());
    let items = ready_items();
    let item = items.first().unwrap();
    let did = delivery_id(&sink.name, &item.id, "item.opened");
    let body: Value = serde_json::from_str(&ntfy_body(item, &sink, &did)).unwrap();
    assert_eq!(body["click"], "https://phone.example/hq?question=q-9");
    let actions = body["actions"].as_array().unwrap();
    assert!(
        actions.iter().all(|a| a["action"] == "view"),
        "no http answer buttons on a view-only sink, got {}",
        serde_json::to_string(actions).unwrap()
    );
    assert_eq!(actions.len(), 1, "the Open button fills the free slot");
    assert_eq!(
        actions.first().unwrap()["url"],
        "https://phone.example/hq?question=q-9"
    );
}

// A permanent 4xx no longer ends the story: the dropped row for an item
// still open resends past its next_at and reads delivered on a 2xx; at
// the attempt cap it reads abandoned and never posts again.
#[test]
fn a_dropped_opened_resends_past_next_at_then_abandons() {
    let dir = tempfile::tempdir().unwrap();
    let items = ready_items();
    let sinks = vec![webhook_sink()];
    let path = dir.path().join("deliveries.json");
    let did = delivery_id("notion", &items[0].id, "item.opened");
    // Beat 1: the post 404s; the row reads dropped, one try, 5 min out.
    let mut post = ScriptedPost {
        responses: RefCell::new(vec![PostResult {
            status: Some(404),
            body: String::new(),
            error: Some("status 404".to_string()),
        }]),
        bodies: RefCell::new(vec![]),
    };
    let t = tick_sinks(
        &items,
        &sinks,
        dir.path(),
        future(),
        &mut post,
        &std::collections::HashMap::new(),
        &std::collections::HashSet::new(),
        false,
    );
    assert_eq!(t.dropped, 1);
    let state: Deliveries = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let row = state[&did].clone();
    assert_eq!(row.status, "dropped");
    assert_eq!(row.attempts, 1);
    assert!(row.next_at.is_some());
    // Beat 2 before next_at: nothing re-posts.
    let mut post = ScriptedPost {
        responses: RefCell::new(vec![]),
        bodies: RefCell::new(vec![]),
    };
    let t2 = tick_sinks(
        &items,
        &sinks,
        dir.path(),
        future(),
        &mut post,
        &std::collections::HashMap::new(),
        &std::collections::HashSet::new(),
        false,
    );
    assert_eq!(t2.acted(), 0);
    assert!(post.bodies.borrow().is_empty());
    // The later beat: next_at in the past, the retry 200s; one resend
    // under the same delivery_id reads delivered.
    let mut state: Deliveries =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    state.get_mut(&did).unwrap().next_at = Some(0);
    std::fs::write(&path, serde_json::to_string(&state).unwrap()).unwrap();
    let mut post = ScriptedPost {
        responses: RefCell::new(vec![PostResult {
            status: Some(200),
            body: String::new(),
            error: None,
        }]),
        bodies: RefCell::new(vec![]),
    };
    let t3 = tick_sinks(
        &items,
        &sinks,
        dir.path(),
        future(),
        &mut post,
        &std::collections::HashMap::new(),
        &std::collections::HashSet::new(),
        false,
    );
    assert_eq!(t3.delivered, 1);
    assert_eq!(post.bodies.borrow().len(), 1);
    let state: Deliveries = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(state[&did].status, "delivered");
    assert_eq!(state.len(), 1);
    // The cap: a dropped row at the attempt limit spends its 8th try,
    // reads abandoned, and never posts again.
    let mut state: Deliveries = BTreeMap::new();
    state.insert(
        did.clone(),
        DeliveryRow {
            item_id: items[0].id.clone(),
            sink: "notion".to_string(),
            event: "item.opened".to_string(),
            status: "dropped".to_string(),
            title: None,
            external_id: None,
            attempts: 7,
            next_at: Some(0),
            last_status: Some(404),
        },
    );
    std::fs::write(&path, serde_json::to_string(&state).unwrap()).unwrap();
    let mut post = ScriptedPost {
        responses: RefCell::new(vec![PostResult {
            status: Some(404),
            body: String::new(),
            error: Some("status 404".to_string()),
        }]),
        bodies: RefCell::new(vec![]),
    };
    let t4 = tick_sinks(
        &items,
        &sinks,
        dir.path(),
        future(),
        &mut post,
        &std::collections::HashMap::new(),
        &std::collections::HashSet::new(),
        false,
    );
    assert_eq!(post.bodies.borrow().len(), 1, "the 8th try still posts");
    assert_eq!(t4.dropped, 1);
    let state: Deliveries = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(state[&did].status, "abandoned");
    assert_eq!(state[&did].attempts, 8);
    let mut post = ScriptedPost {
        responses: RefCell::new(vec![]),
        bodies: RefCell::new(vec![]),
    };
    let t5 = tick_sinks(
        &items,
        &sinks,
        dir.path(),
        future(),
        &mut post,
        &std::collections::HashMap::new(),
        &std::collections::HashSet::new(),
        false,
    );
    assert_eq!(t5.acted(), 0);
    assert!(post.bodies.borrow().is_empty(), "abandoned never resends");
}

// The close push reads as words: the question id, the title the open
// delivery stored, and how it closed (the close row's reason, kebab
// humanized). The 64-hex delivery id never reaches the phone.
#[test]
fn a_close_push_names_words_not_the_delivery_id() {
    let dir = tempfile::tempdir().unwrap();
    let sinks = vec![ntfy_sink()];
    let did = delivery_id("phone", "q-a93a95fd", "item.opened");
    let mut state: Deliveries = BTreeMap::new();
    state.insert(
        did.clone(),
        DeliveryRow {
            item_id: "q-a93a95fd".to_string(),
            sink: "phone".to_string(),
            event: "item.opened".to_string(),
            status: "delivered".to_string(),
            title: Some("May PR 4702 merge as painted? (x-aaaa at af517c88)".to_string()),
            external_id: None,
            attempts: 1,
            next_at: None,
            last_status: Some(200),
        },
    );
    std::fs::write(
        dir.path().join("deliveries.json"),
        serde_json::to_string(&state).unwrap(),
    )
    .unwrap();
    let mut closes = std::collections::HashMap::new();
    closes.insert(
        "q-a93a95fd".to_string(),
        crate::attention::Closed {
            answer: String::new(),
            ts: "2026-11-08T02:50:00Z".to_string(),
            closed_by: "x-lead".to_string(),
            reason: "withdrawn-by-asker-at-af517c88aa".to_string(),
        },
    );
    let mut post = ScriptedPost {
        responses: RefCell::new(vec![]),
        bodies: RefCell::new(vec![]),
    };
    let t = tick_sinks(
        &[],
        &sinks,
        dir.path(),
        future(),
        &mut post,
        &closes,
        &std::collections::HashSet::new(),
        false,
    );
    assert_eq!(t.closed, 1);
    let raw = post.bodies.borrow().first().unwrap().clone();
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        body.get("title").and_then(Value::as_str),
        Some("Question closed")
    );
    let msg = body.get("message").and_then(Value::as_str).unwrap();
    assert!(msg.contains("q-a93a95fd"), "{msg}");
    assert!(msg.contains("May PR 4702 merge as painted?"), "{msg}");
    assert!(msg.contains("withdrawn by asker"), "{msg}");
    assert!(
        !msg.contains("af517c88aa"),
        "an id in the reason never ships: {msg}"
    );
    let hex = "a93a95fd0000000000000000000000000000000000000000000000000000000";
    assert!(!msg.contains(hex), "the delivery id never ships: {msg}");
}

// A question the user answered themselves closes without a post: the
// phone watched it close at their own tap, so a "closed" push back
// would read as noise. The row still flips and never retries.
#[test]
fn a_user_answered_close_posts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let sinks = vec![ntfy_sink()];
    let did = delivery_id("phone", "q-user", "item.opened");
    let mut state: Deliveries = BTreeMap::new();
    state.insert(
        did.clone(),
        DeliveryRow {
            item_id: "q-user".to_string(),
            sink: "phone".to_string(),
            event: "item.opened".to_string(),
            status: "delivered".to_string(),
            title: Some("Which lane?".to_string()),
            external_id: None,
            attempts: 1,
            next_at: None,
            last_status: Some(200),
        },
    );
    std::fs::write(
        dir.path().join("deliveries.json"),
        serde_json::to_string(&state).unwrap(),
    )
    .unwrap();
    let mut answered = std::collections::HashSet::new();
    answered.insert("q-user".to_string());
    let mut post = ScriptedPost {
        responses: RefCell::new(vec![]),
        bodies: RefCell::new(vec![]),
    };
    let t = tick_sinks(
        &[],
        &sinks,
        dir.path(),
        future(),
        &mut post,
        &std::collections::HashMap::new(),
        &answered,
        false,
    );
    assert_eq!(t.closed, 1);
    assert!(
        post.bodies.borrow().is_empty(),
        "a user-answered close posts nothing"
    );
    let state: Deliveries =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("deliveries.json")).unwrap())
            .unwrap();
    assert_eq!(state.get(&did).map(|r| r.status.as_str()), Some("closed"));
}

// An open push's title leads with the Q number and carries the
// question's words with every hex id gone: the 40-hex head in a paint
// question and the 8-hex short sha both vanish, the PR number and node
// id survive.
#[test]
fn push_titles_lead_with_the_qid_and_carry_no_hex() {
    let sink = ntfy_sink();
    let mut item = crate::attention::AttentionItem::default();
    item.id = "q-cc2ebe33".to_string();
    item.kind = "question".to_string();
    item.priority = "normal".to_string();
    item.title =
            "Does composer card 2 in PR 4702 look right at head 2f9c974faed76cc0c0f947d1dc0e230791ad3b5c?"
                .to_string();
    let did = delivery_id(&sink.name, &item.id, "item.opened");
    let body: Value = serde_json::from_str(&ntfy_body(&item, &sink, &did)).unwrap();
    let title = body.get("title").and_then(Value::as_str).unwrap();
    assert!(title.starts_with("q-cc2ebe33: "), "{title}");
    assert!(!title.contains("2f9c974f"), "{title}");
    assert!(title.contains("look right"), "{title}");
    item.subject = Some("worker permission ask req".into());
    item.title = "git show  deadbeef1234".into();
    let mut phone = ntfy_sink();
    for full in [true, false] {
        phone.full_body = full;
        let push: Value = serde_json::from_str(&ntfy_body(&item, &phone, &did)).unwrap();
        for field in ["title", "message"] {
            assert!(push
                .get(field)
                .and_then(Value::as_str)
                .unwrap()
                .contains(&item.title));
        }
        phone.answer_base_url = None;
    }
    let mut painted = crate::attention::AttentionItem::default();
    painted.id = "q-a93a95fd".to_string();
    painted.kind = "question".to_string();
    painted.priority = "normal".to_string();
    painted.title = "May PR 4702 merge as painted? (x-aaaa at af517c88)".to_string();
    let did2 = delivery_id(&sink.name, &painted.id, "item.opened");
    let body2: Value = serde_json::from_str(&ntfy_body(&painted, &sink, &did2)).unwrap();
    let title2 = body2.get("title").and_then(Value::as_str).unwrap();
    assert!(title2.contains("PR 4702 merge as painted?"), "{title2}");
    assert!(!title2.contains("af517c88"), "{title2}");
    assert!(!title2.contains("at )"), "{title2}");
    let msg2 = body2.get("message").and_then(Value::as_str).unwrap();
    assert!(!msg2.contains("af517c88"), "{msg2}");
}

// Every post updates sink health: three resolve failures stack the
// streak and keep the error text; one success resets the streak and
// keeps the episode's start behind it.
#[test]
fn failed_posts_stack_fail_streak_and_a_success_resets_it() {
    let dir = tempfile::tempdir().unwrap();
    let items = ready_items();
    let sinks = vec![ntfy_sink()];
    let path = dir.path().join("deliveries.json");
    let did = delivery_id("phone", &items[0].id, "item.opened");
    // Seed a dropped row due now: a resolve failure is transient, so the
    // sends land on the retry path, where every one still records sink
    // health and none spends an attempt.
    let mut state: Deliveries = BTreeMap::new();
    state.insert(
        did.clone(),
        DeliveryRow {
            item_id: items[0].id.clone(),
            sink: "phone".to_string(),
            event: "item.opened".to_string(),
            status: "dropped".to_string(),
            title: None,
            external_id: None,
            attempts: 1,
            next_at: Some(0),
            last_status: Some(404),
        },
    );
    std::fs::write(&path, serde_json::to_string(&state).unwrap()).unwrap();
    let resolve_fail = || PostResult {
        status: None,
        body: String::new(),
        error: Some("curl exited 6: Could not resolve host: ntfy.example".to_string()),
    };
    let health = |state_dir: &Path| -> SinkHealth {
        serde_json::from_str(&std::fs::read_to_string(sink_health_path(state_dir)).unwrap())
            .unwrap()
    };
    for beat in 0..3 {
        let mut post = ScriptedPost {
            responses: RefCell::new(vec![resolve_fail()]),
            bodies: RefCell::new(vec![]),
        };
        let t = tick_sinks(
            &items,
            &sinks,
            dir.path(),
            future(),
            &mut post,
            &std::collections::HashMap::new(),
            &std::collections::HashSet::new(),
            false,
        );
        assert_eq!(t.dropped, 0, "a resolve failure is transient, not a drop");
        assert_eq!(post.bodies.borrow().len(), 1, "beat {beat} posts once");
    }
    let row = health(dir.path())["phone"].clone();
    assert_eq!(row.fail_streak, 3);
    assert_eq!(
        row.last_error.as_deref(),
        Some("curl exited 6: Could not resolve host: ntfy.example")
    );
    let first_fail = row.first_fail_at.expect("episode start recorded");
    // The healed beat: the retry 200s, the streak reads 0, and the
    // episode's start stays behind the success.
    let mut post = ScriptedPost {
        responses: RefCell::new(vec![PostResult {
            status: Some(200),
            body: String::new(),
            error: None,
        }]),
        bodies: RefCell::new(vec![]),
    };
    let t = tick_sinks(
        &items,
        &sinks,
        dir.path(),
        future(),
        &mut post,
        &std::collections::HashMap::new(),
        &std::collections::HashSet::new(),
        false,
    );
    assert_eq!(t.delivered, 1);
    let row = health(dir.path())["phone"].clone();
    assert_eq!(row.fail_streak, 0);
    assert!(row.last_ok_at.expect("success time") >= first_fail);
    assert_eq!(row.last_error, None);
}

#[test]
fn loopback_answer_urls_are_refused_at_load() {
    assert!(loopback_reason("http://127.0.0.1:8724").is_some());
    assert!(loopback_reason("http://localhost:8724").is_some());
    assert!(loopback_reason("http://[::1]:8724/v1").is_some());
    assert!(loopback_reason("https://reach.tailnet-name.ts.net").is_none());
    assert!(loopback_reason("https://ntfy.sh").is_none());
}

/// AC14: a question open while the user is away is recorded, and the next
/// beat after the return posts nothing for it.
#[test]
fn a_held_item_never_posts_later() {
    let dir = tempfile::tempdir().unwrap();
    let items = ready_items();
    let sinks = vec![webhook_sink()];
    for hold in [true, false] {
        let mut post = ScriptedPost {
            responses: RefCell::new(vec![]),
            bodies: RefCell::new(vec![]),
        };
        let tick = tick_sinks(
            &items,
            &sinks,
            dir.path(),
            future(),
            &mut post,
            &Default::default(),
            &Default::default(),
            hold,
        );
        assert_eq!(tick.acted(), 0);
        assert!(post.bodies.borrow().is_empty());
    }
    let state: Deliveries =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("deliveries.json")).unwrap())
            .unwrap();
    let did = delivery_id("notion", &items[0].id, "item.opened");
    assert_eq!(state.get(&did).unwrap().status, "held");
}
