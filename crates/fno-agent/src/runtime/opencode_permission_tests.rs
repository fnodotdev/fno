use super::*;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

/// A fake serve: each request line is matched by prefix to a canned
/// `(status, body)`; every request line and body is recorded.
pub(crate) struct Fake {
    pub url: String,
    pub seen: Arc<Mutex<Vec<(String, String)>>>,
}

impl Fake {
    pub(crate) fn start(routes: Vec<(&'static str, &'static str, String)>) -> Fake {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(Duration::from_millis(150)));
                let mut req = String::new();
                let mut buf = [0u8; 8192];
                while let Ok(n) = stream.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    req.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
                let line = req.lines().next().unwrap_or("").to_string();
                let body = req
                    .split_once("\r\n\r\n")
                    .map(|(_, b)| b.to_string())
                    .unwrap_or_default();
                log.lock().unwrap().push((line.clone(), body));
                let (status, out) = routes
                    .iter()
                    .find(|(prefix, _, _)| line.starts_with(prefix))
                    .map(|(_, s, b)| (*s, b.clone()))
                    .unwrap_or(("404 Not Found", "{}".to_string()));
                let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                        out.len()
                    );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        Fake { url, seen }
    }
}

fn pending(sid: &str) -> Pending {
    Pending {
        request_id: "per_1".into(),
        session_id: sid.into(),
        action: "shell".into(),
        resources: vec!["touch /tmp/x".into()],
        details: Map::new(),
    }
}

#[test]
fn each_contract_lists_the_session_ask_and_replies_in_its_shape() {
    {
        let fake = Fake::start(vec![
            (
                "GET /api/session/ses_a/permission",
                "200 OK",
                r#"{"data":[{"id":"per_1","sessionID":"ses_a","action":"edit","resources":["a.rs","b.rs"],"metadata":{"files":[{"patch":"+first"},{"patch":"+second"}]}}]}"#.into(),
            ),
            ("POST /api/session/ses_a/permission/per_1/reply", "200 OK", "true".into()),
        ]);
        let serve = Serve {
            base_url: &fake.url,
            token: "t",
            contract: Contract::V2,
        };
        let dir = tempfile::tempdir().unwrap();
        let listed = list_pending(&serve, Path::new("/w"), "ses_a").unwrap();
        let question = thread_ask(&listed[0], Path::new("/w"), Some("w1"), true);
        assert!(question.grantable);
        assert!(question.evidence.contains("+first") && question.evidence.contains("+second"));
        answer(
            &serve,
            Path::new("/w"),
            &listed[0],
            &Answer::Allow,
            &dir.path().join("e.jsonl"),
        )
        .unwrap();
        let seen = fake.seen.lock().unwrap();
        let (line, body) = seen.last().unwrap();
        assert!(
            line.starts_with("POST /api/session/ses_a/permission/per_1/reply"),
            "{line}"
        );
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({"decision": "once"})
        );
    }
    let fake = Fake::start(vec![
            (
                "GET /permission?directory=/w%20x",
                "200 OK",
                r#"[{"id":"per_1","sessionID":"ses_a","permission":"shell","patterns":["touch /tmp/x"],"metadata":{},"always":[]},
                    {"id":"per_2","sessionID":"ses_other","permission":"bash","patterns":["ls"],"metadata":{},"always":[]}]"#.into(),
            ),
            ("POST /permission/per_1/reply?directory=/w%20x", "200 OK", "true".into()),
        ]);
    let serve = Serve {
        base_url: &fake.url,
        token: "t",
        contract: Contract::V1,
    };
    let cwd = Path::new("/w x");
    let dir = tempfile::tempdir().unwrap();
    let listed = list_pending(&serve, cwd, "ses_a").unwrap();
    let mut want = pending("ses_a");
    want.details
        .extend([("metadata".into(), json!({})), ("always".into(), json!([]))]);
    assert_eq!(listed, vec![want]);
    let note = Answer::ModelNote("fno held it".into());
    answer(&serve, cwd, &listed[0], &note, &dir.path().join("e.jsonl")).unwrap();
    let seen = fake.seen.lock().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&seen.last().unwrap().1).unwrap(),
        json!({"reply": "reject", "message": "fno held it"})
    );
}

#[test]
fn a_failed_reply_journals_and_never_retries_with_always() {
    let fake = Fake::start(vec![]);
    let serve = Serve {
        base_url: &fake.url,
        token: "t",
        contract: Contract::V2,
    };
    let dir = tempfile::tempdir().unwrap();
    let events = dir.path().join("e.jsonl");
    let err = answer(
        &serve,
        Path::new("/w"),
        &pending("ses_a"),
        &Answer::Allow,
        &events,
    )
    .unwrap_err();
    assert!(
        matches!(err, LaneError::Status { status: 404, .. }),
        "{err}"
    );
    let seen = fake.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "one reply, no retry: {seen:?}");
    assert!(!seen[0].1.contains("always"));
    let journal = crate::event_store::journal_text(&events, &["thread_permission_reply_failed"]);
    assert!(
        journal.contains("thread_permission_reply_failed") && journal.contains("404"),
        "{journal}"
    );
    // A hold sends nothing at all.
    drop(seen);
    let held = Answer::HoldForUser {
        question_id: Some("q".into()),
    };
    answer(&serve, Path::new("/w"), &pending("ses_a"), &held, &events).unwrap();
    assert_eq!(fake.seen.lock().unwrap().len(), 1);
}

#[test]
fn a_user_ask_rule_is_read_from_the_merged_map_last_match_wins() {
    let rules = json!({"bash": {"*": "allow", "touch *": "ask"}, "edit": "ask"});
    let r = |s: &str| vec![s.to_string()];
    assert!(user_rule_asks(&rules, "bash", &r("touch /tmp/x")));
    assert!(!user_rule_asks(&rules, "bash", &r("ls")));
    assert!(user_rule_asks(&rules, "edit", &r("a.rs")));
    // A later `*` rule matches every permission, so it wins over both.
    let trailing = json!({"bash": {"touch *": "ask"}, "edit": "ask", "*": "allow"});
    assert!(!user_rule_asks(&trailing, "bash", &r("touch /tmp/x")));
    assert!(!user_rule_asks(&trailing, "edit", &r("a.rs")));
    assert!(!user_rule_asks(
        &json!({}),
        "external_directory",
        &r("/tmp/*")
    ));
    assert!(!user_rule_asks(&Value::Null, "bash", &r("ls")));
    // The 2.x rule list reads the same way.
    let list = json!([
        {"action": "shell", "resource": "*", "effect": "allow"},
        {"action": "shell", "resource": "touch *", "effect": "ask"},
    ]);
    assert!(user_rule_asks(&list, "shell", &r("touch /tmp/x")));
    assert!(!user_rule_asks(&list, "shell", &r("ls")));
}
