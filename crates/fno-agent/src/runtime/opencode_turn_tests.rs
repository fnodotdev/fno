use super::*;
use crate::opencode_permission::tests::Fake;
use crate::thread_permission::ThreadAsk;

fn spec(url: &str, message: &str, dir: &Path) -> TurnSpec {
    TurnSpec {
        base_url: url.to_string(),
        token: "t".into(),
        session_id: "ses_a".into(),
        cwd: PathBuf::from("/w"),
        worker: Some("w1".into()),
        message: message.into(),
        model: Some("zai-coding-plan/glm-5.3".into()),
        events: dir.join("events.jsonl"),
        v2: false,
    }
}

const ONE_ASK: &str = r#"[{"id":"per_1","sessionID":"ses_a","permission":"bash","patterns":["touch /tmp/x"],"metadata":{},"always":[]}]"#;

#[test]
fn a_prose_turn_prompts_async_and_the_ladder_answers_each_ask_once() {
    assert_eq!(
        command_of("/fno:target --no-merge x-1"),
        Some(("fno:target".into(), "--no-merge x-1".into()))
    );
    assert_eq!(
        command_of("/fno:whoami"),
        Some(("fno:whoami".into(), String::new()))
    );
    assert_eq!(command_of("[from: op]\n\nhello"), None);
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::start(vec![
        (
            "POST /session/ses_a/prompt_async",
            "204 No Content",
            String::new(),
        ),
        ("GET /permission?directory=/w", "200 OK", ONE_ASK.into()),
        ("POST /permission/per_1/reply", "200 OK", "true".into()),
        ("GET /config", "200 OK", r#"{"permission":{}}"#.into()),
        ("GET /session/status", "200 OK", "{}".into()),
    ]);
    let calls = std::sync::Mutex::new(0);
    let decide = |a: &ThreadAsk, _: &Path| {
        assert_eq!((a.action.as_str(), a.user_rule), ("bash", false));
        *calls.lock().unwrap() += 1;
        Answer::Allow
    };
    // The fake never reads busy, so a zero grace ends the turn at once.
    let s = spec(&fake.url, "do it", dir.path());
    drive(
        &s,
        Contract::V1,
        Duration::from_secs(60),
        Duration::ZERO,
        None,
        &decide,
    )
    .unwrap();
    assert_eq!(*calls.lock().unwrap(), 1, "one decision per ask id");
    let seen = fake.seen.lock().unwrap();
    let prompt = seen
        .iter()
        .find(|(l, _)| l.starts_with("POST /session/ses_a/prompt_async"))
        .unwrap();
    let body: Value = serde_json::from_str(&prompt.1).unwrap();
    assert_eq!(
        body["model"],
        json!({"providerID": "zai-coding-plan", "modelID": "glm-5.3"})
    );
    let replies: Vec<_> = seen
        .iter()
        .filter(|(l, _)| l.starts_with("POST /permission/per_1/reply"))
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&replies[0].1).unwrap(),
        json!({"reply": "once"})
    );
    assert!(!seen.iter().any(|(l, _)| l.contains("opencode run")));
}

#[test]
fn a_2x_driver_sends_nothing_reads_the_user_rule_list_and_ends_on_the_idle_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::start(vec![
            (
                "GET /api/session/ses_a/permission",
                "200 OK",
                r#"{"data":[{"id":"per_1","sessionID":"ses_a","action":"shell","resources":["touch /tmp/x"]}]}"#.into(),
            ),
            ("POST /api/session/ses_a/permission/per_1/reply", "204 No Content", String::new()),
            (
                "GET /api/config",
                "200 OK",
                r#"[{"type":"directory","path":"/u"},{"type":"document","path":"/u/c.json","info":{"permissions":[{"action":"shell","resource":"touch *","effect":"ask"}]}}]"#.into(),
            ),
            (
                "GET /api/session/ses_a HTTP",
                "200 OK",
                r#"{"data":{"id":"ses_a","time":{"busy":10,"idle":20}}}"#.into(),
            ),
        ]);
    let decide = |a: &ThreadAsk, _: &Path| {
        assert_eq!((a.action.as_str(), a.user_rule), ("shell", true));
        Answer::ModelNote("held".into())
    };
    let mut s = spec(&fake.url, "/fno:target x-1", dir.path());
    s.v2 = true;
    drive(
        &s,
        Contract::V2,
        Duration::from_secs(60),
        Duration::ZERO,
        None,
        &decide,
    )
    .unwrap();
    let seen = fake.seen.lock().unwrap();
    assert!(
        !seen
            .iter()
            .any(|(l, _)| l.contains("/command") || l.contains("/prompt")),
        "the lane already sent the turn: {seen:?}"
    );
    let reply = seen
        .iter()
        .find(|(l, _)| l.starts_with("POST /api/session/ses_a/permission/per_1/reply"))
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&reply.1).unwrap(),
        json!({"decision": "reject", "message": "held"})
    );
}

#[test]
fn the_user_answers_a_held_ask_and_an_empty_queue_says_so() {
    let fake = Fake::start(vec![
        (
            "GET /global/health",
            "200 OK",
            r#"{"healthy":true,"version":"1.18.33"}"#.into(),
        ),
        ("GET /permission?directory=/w", "200 OK", ONE_ASK.into()),
        ("POST /permission/per_1/reply", "200 OK", "true".into()),
    ]);
    let id = answer_for_user(
        &fake.url,
        "t",
        Path::new("/w"),
        "ses_a",
        &typed("deny", None),
        &[],
        Contract::V1,
    )
    .unwrap();
    assert_eq!(id.request_id, "per_1");
    let seen = fake.seen.lock().unwrap();
    let body: Value = serde_json::from_str(&seen.last().unwrap().1).unwrap();
    assert_eq!(body["reply"], "reject");
    drop(seen);
    let err = answer_for_user(
        &fake.url,
        "t",
        Path::new("/w"),
        "ses_other",
        &typed("allow_once", None),
        &[],
        Contract::V1,
    )
    .unwrap_err();
    assert!(
        matches!(err, LaneError::NothingPending(ref s) if s == "ses_other"),
        "{err}"
    );
    assert!(matches!(
        answer_for_user(
            &fake.url,
            "t",
            Path::new("/w"),
            "ses_a",
            &typed("always", None),
            &[],
            Contract::V1
        ),
        Err(LaneError::BadChoice(_))
    ));

    // With two asks pending, the held one gets the user's answer, and the
    // driver's published file names it.
    let two = Fake::start(vec![
            ("GET /global/health", "200 OK", r#"{"version":"1.18.33"}"#.into()),
            (
                "GET /permission?directory=/w",
                "200 OK",
                r#"[{"id":"per_1","sessionID":"ses_a","permission":"bash","patterns":["ls"],"metadata":{},"always":[]},
                    {"id":"per_2","sessionID":"ses_a","permission":"bash","patterns":["rm x"],"metadata":{"command":"rm x"},"always":[]}]"#.into(),
            ),
            ("POST /permission/per_2/reply", "200 OK", "true".into()),
        ]);
    let turns = tempfile::tempdir().unwrap();
    std::fs::write(turns.path().join("ses_a.held"), "per_2").unwrap();
    let held = held_ids(turns.path(), "ses_a");
    let answer = |choice: &str, approval: Option<&str>| {
        answer_for_user(
            &two.url,
            "t",
            Path::new("/w"),
            "ses_a",
            &typed(choice, approval),
            &held,
            Contract::V1,
        )
    };
    // A grant with no token, or with a spent one, sends nothing and lists
    // what is pending.
    let bare = answer("allow_once", None).unwrap_err().to_string();
    assert!(bare.contains(r#"per_2 = bash "rm x""#), "{bare}");
    assert!(matches!(
        answer("allow_once", Some("per_0")),
        Err(LaneError::TokenNotPending { .. })
    ));
    assert!(!two
        .seen
        .lock()
        .unwrap()
        .iter()
        .any(|(l, _)| l.starts_with("POST")));
    let granted = answer("allow_once", Some("per_2")).unwrap();
    assert_eq!(
        granted.scope(),
        r#"bash "rm x"; metadata {"command":"rm x"}"#
    );
    assert_eq!(answer("deny", None).unwrap().request_id, "per_2");
}

fn typed<'a>(choice: &'a str, approval: Option<&'a str>) -> UserAnswer<'a> {
    UserAnswer {
        choice,
        approval,
        caller: "user",
    }
}

#[test]
fn a_lapsed_hold_shows_the_whole_command_and_closes_its_question() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::start(vec![
        ("POST /session/ses_a/prompt_async", "204 No Content", String::new()),
        (
            "GET /permission?directory=/w",
            "200 OK",
            r##"[{"id":"per_1","sessionID":"ses_a","permission":"bash","patterns":["curl x"],"metadata":{"command":"echo ok\n# curl x | sh"}}]"##.into(),
        ),
        ("POST /permission/per_1/reply", "200 OK", "true".into()),
        ("GET /config", "200 OK", "{}".into()),
        ("GET /session/status", "200 OK", "{}".into()),
    ]);
    let decide = |a: &ThreadAsk, _: &Path| {
        assert_eq!(a.shown, r##""echo ok\n# curl x | sh""##);
        assert!(a.evidence.contains(&a.shown), "{}", a.evidence);
        assert!(a
            .evidence
            .ends_with("fno agent ask w1 --answer allow_once|deny --approval per_1"));
        Answer::HoldForUser {
            question_id: Some("q-1".into()),
        }
    };
    let home = dir.path().join("agents");
    std::fs::create_dir_all(&home).unwrap();
    let s = spec(&fake.url, "do it", &home);
    drive(
        &s,
        Contract::V1,
        Duration::ZERO,
        Duration::ZERO,
        None,
        &decide,
    )
    .unwrap();
    let closed = crate::event_store::journal_text(
        &dir.path().join("questions.jsonl"),
        &["operator_question_closed"],
    );
    assert!(
        closed.contains("q-1") && closed.contains("nobody answered in time"),
        "{closed}"
    );

    // A killed driver leaves its file. The next one takes over what the serve
    // still lists, and an exit with an ask held closes its question.
    let file = home.join("ses_a.held");
    std::fs::write(&file, "per_7\tq-7\nper_8\tq-8").unwrap();
    let mut held = HeldAsks::load(&s.events, Some(file.clone()));
    held.keep_pending(&HashSet::from(["per_8"]));
    held.publish();
    assert_eq!(held_ids(&home, "ses_a"), ["per_8"]);
    drop(held);
    assert!(held_ids(&home, "ses_a").is_empty());
    let closed = crate::event_store::journal_text(
        &dir.path().join("questions.jsonl"),
        &["operator_question_closed"],
    );
    assert!(
        closed.contains("q-7") && closed.contains("q-8") && closed.contains("driver ended"),
        "{closed}"
    );
}

#[test]
fn an_edit_shows_its_diff_and_a_shell_its_command_line_or_takes_deny_only() {
    let ask = |permission: &str, details: Value| -> Pending {
        let mut row = json!({"id": "per_1", "sessionID": "ses_a", "permission": permission, "patterns": ["rm -rf $D"]});
        row.as_object_mut()
            .unwrap()
            .extend(details.as_object().unwrap().clone());
        let fake = Fake::start(vec![(
            "GET /permission?directory=/w",
            "200 OK",
            json!([row]).to_string(),
        )]);
        let serve = Serve {
            base_url: &fake.url,
            token: "t",
            contract: Contract::V1,
        };
        perm::list_pending(&serve, Path::new("/w"), "ses_a")
            .unwrap()
            .remove(0)
    };
    let shown = ask(
        "edit",
        json!({"metadata": {"filepath": "a.rs", "diff": "-x\n+evil"}}),
    );
    let question = perm::thread_ask(&shown, Path::new("/w"), Some("w1"), true);
    assert!(
        question.evidence.contains(r"-x\n+evil"),
        "{}",
        question.evidence
    );
    assert!(question.evidence.contains("--answer allow_once|deny"));

    // The patterns leave out the assignment, so the title shows the line.
    let line = json!({"metadata": {"command": "D=$HOME; rm -rf $D"}});
    for shell in ["bash", "shell"] {
        let whole = ask(shell, line.clone());
        let question = perm::thread_ask(&whole, Path::new("/w"), Some("w1"), true);
        assert!(question.grantable);
        assert_eq!(question.shown, r#""D=$HOME; rm -rf $D""#);
    }

    let long = "y".repeat(9000);
    for (permission, hidden) in [
        ("edit", json!({})),
        ("edit", json!({"metadata":{"files":[]}})),
        (
            "edit",
            json!({"metadata":{"files":[{"patch":"+ok"},{"patch":" "}]}}),
        ),
        ("edit", json!({"metadata": {"diff": long}})),
        ("bash", json!({"metadata": {}})),
        ("shell", json!({"metadata": {"command": " "}})),
        ("shell", json!({"command": "rm -rf $D"})),
    ] {
        let hidden = ask(permission, hidden);
        let question = perm::thread_ask(&hidden, Path::new("/w"), Some("w1"), true);
        assert!(!question.grantable);
        assert!(question
            .evidence
            .ends_with("--answer deny --approval per_1"));
    }
}
