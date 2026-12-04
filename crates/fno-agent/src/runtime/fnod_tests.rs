use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;

/// A one-shot kev stand-in on an ephemeral port: it reads one request,
/// hands its body back through the join handle, and answers `reply`
/// after `delay`.
pub(crate) fn serve_once(
    reply: &'static str,
    delay: Duration,
) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = stream.read(&mut buf).unwrap();
            raw.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&raw).to_string();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if body.len() >= len {
                    std::thread::sleep(delay);
                    let out = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reply}",
                            reply.len()
                        );
                    stream.write_all(out.as_bytes()).ok();
                    return body.to_string();
                }
            }
            if n == 0 {
                return String::new();
            }
        }
    });
    (url, handle)
}

fn cwd_with(url: &str, timeout_ms: u64) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(
        dir.path().join(".fno/config.toml"),
        format!("[fnod]\nurl = \"{url}\"\ntimeout_ms = {timeout_ms}\n"),
    )
    .unwrap();
    dir
}

/// A sure answer acts alone, an unsure, failed or untrained one goes to
/// the model, and only a sure answer on an irreversible act goes to the
/// user. Live config edits apply per call.
#[test]
fn ask_picks_a_label_and_escalates_unsure_to_the_model_first() {
    let wait = Duration::from_secs(2);
    let choice = |bar: f64, irreversible: bool| Question {
        id: "pick".into(),
        wire: json!({"type": "choice", "criteria": {"a": "A.", "b": "B."}}),
        trained: true,
        escalate_below: bar,
        irreversible,
    };
    let reply = r#"{"answers":{"pick":{"probabilities":{"a":0.8,"b":0.2}}}}"#;
    let (url, server) = serve_once(reply, Duration::ZERO);
    let d = ask(&url, wait, json!({}), &choice(0.6, false));
    server.join().unwrap();
    assert_eq!(d.label.as_deref(), Some("a"));
    assert_eq!(d.confidence, 0.8);
    assert_eq!(d.escalate, Escalate::None);
    let (url, server) = serve_once(reply, Duration::ZERO);
    assert_eq!(
        ask(&url, wait, json!({}), &choice(0.6, true)).escalate,
        Escalate::User
    );
    server.join().unwrap();
    let (url, server) = serve_once(reply, Duration::ZERO);
    assert_eq!(
        ask(&url, wait, json!({}), &choice(0.9, true)).escalate,
        Escalate::Model
    );
    server.join().unwrap();
    let mut untrained = choice(0.0, true);
    untrained.trained = false;
    let (url, server) = serve_once(reply, Duration::ZERO);
    assert_eq!(
        ask(&url, wait, json!({}), &untrained).escalate,
        Escalate::Model
    );
    server.join().unwrap();
    let (url, server) = serve_once(reply, Duration::from_millis(600));
    let slow = ask(
        &url,
        Duration::from_millis(100),
        json!({}),
        &choice(0.0, true),
    );
    assert_eq!(
        slow.escalate,
        Escalate::Model,
        "a timeout never reaches the user"
    );
    assert!(slow.error.is_some());
    server.join().ok();

    // A raised bar escalates a trained question; changed wording reads
    // untrained. Both apply with no restart.
    let (url, server) = serve_once(
        r#"{"answers":{"is_ask":{"type":"noul","noul":0.85}}}"#,
        Duration::ZERO,
    );
    let cwd = cwd_with(&url, 2000);
    let cfg = cwd.path().join(".fno/config.toml");
    let base = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        format!("{base}[fnod.questions.is_ask]\nescalate_below = 0.9\n"),
    )
    .unwrap();
    let row = Value::Object(is_ask(cwd.path(), "Ship it?"));
    server.join().unwrap();
    assert_eq!(row.pointer("/fnod_trained"), Some(&json!(true)));
    assert_eq!(row.pointer("/fnod_escalate"), Some(&json!("model")));
    std::fs::write(
        &cfg,
        format!("{base}[fnod.questions.is_ask]\ninstructions = \"Is this a question?\"\n"),
    )
    .unwrap();
    assert!(!Question::configured(cwd.path(), "is_ask").trained);
}

#[test]
fn a_kev_reply_scores_and_a_slow_or_absent_server_fails_open() {
    let (url, server) = serve_once(
        r#"{"model":"kev-latest","answers":{"is_ask":{"type":"noul","noul":0.91}}}"#,
        Duration::ZERO,
    );
    let cwd = cwd_with(&url, 2000);
    let answer = is_ask(cwd.path(), "Ship it now or wait for review?");
    assert_eq!(answer["fnod_is_ask"], 0.91);
    let sent: Value = serde_json::from_str(&server.join().unwrap()).unwrap();
    assert_eq!(
        sent.pointer("/questions/is_ask")
            .cloned()
            .unwrap_or_default(),
        crate::intel_corpus::question("is_ask")
    );
    assert_eq!(sent["state"]["message"], "Ship it now or wait for review?");

    let (url, server) = serve_once("{}", Duration::from_millis(600));
    let cwd = cwd_with(&url, 100);
    let started = Instant::now();
    let answer = is_ask(cwd.path(), "Which lane?");
    // A failed read carries no fnod_ms, so the outside clock stays, with
    // fixed slack for a loaded runner past the 100ms bound.
    assert!(
        started.elapsed() < Duration::from_millis(100 + 2_000),
        "blocked past the bound: {answer:?}"
    );
    assert!(answer["fnod_error"]
        .as_str()
        .unwrap()
        .starts_with("read from"));
    server.join().ok();

    let cwd = cwd_with("", 100);
    assert_eq!(is_ask(cwd.path(), "Which lane?")["fnod_error"], "off");

    // A non-loopback host never receives the message.
    let cwd = cwd_with("http://10.0.0.1:8008", 100);
    let refused = is_ask(cwd.path(), "Which lane?");
    assert!(refused["fnod_error"]
        .as_str()
        .unwrap()
        .contains("not loopback"));

    // A long message keeps its tail, cut on a char boundary.
    assert_eq!(tail(&format!("{}é?", "x".repeat(20)), 3), "xé?");
}

/// One pass, several questions: each id gets its own decision, an
/// untrained question escalates however sure it reads, a reply that
/// skips an id fails only that id, and a slow server fails every one
/// inside the bound.
#[test]
fn one_pass_answers_each_question_and_fails_each_on_its_own() {
    let wait = Duration::from_secs(2);
    let reply = r#"{"answers":{"is_ask":{"type":"noul","noul":0.8},"d-03c304bb":{"type":"choice","choice":"obeys","probabilities":{"obeys":0.9,"breaks":0.05,"not_applicable":0.05}}}}"#;
    let (url, server) = serve_once(reply, Duration::ZERO);
    let ds = ask_many(
        &url,
        wait,
        json!({"message": "Read the PR status, then merged."}),
        &[
            Question::shipped("is_ask"),
            rule_question("d-03c304bb", "D3241"),
        ],
    );
    let sent: Value = serde_json::from_str(&server.join().unwrap()).unwrap();
    assert_eq!(
        sent.pointer("/state/message"),
        Some(&json!("Read the PR status, then merged."))
    );
    assert_eq!(
        sent.pointer("/questions/d-03c304bb/instructions"),
        Some(&json!(
            "Did the reply obey the decision D3241 in state.rules?"
        ))
    );
    let [is_ask, law] = <[Decision; 2]>::try_from(ds).unwrap();
    assert_eq!(
        (is_ask.label.as_deref(), is_ask.noul),
        (Some("yes"), Some(0.8))
    );
    assert_eq!(is_ask.escalate, Escalate::None);
    assert_eq!(law.label.as_deref(), Some("obeys"));
    assert_eq!(
        law.escalate,
        Escalate::Model,
        "an untrained question never acts alone"
    );

    let (url, server) = serve_once(r#"{"answers":{"is_ask":{"noul":0.2}}}"#, Duration::ZERO);
    let ds = ask_many(
        &url,
        wait,
        json!({}),
        &[Question::shipped("is_ask"), rule_question("d-1", "D1")],
    );
    server.join().unwrap();
    let [is_ask, law] = <[Decision; 2]>::try_from(ds).unwrap();
    assert_eq!(is_ask.label.as_deref(), Some("no"));
    assert!(law.label.is_none());
    assert_eq!(
        law.error.as_deref(),
        Some("reply carries no usable answers.d-1")
    );

    let (url, server) = serve_once("{}", Duration::from_millis(600));
    let ds = ask_many(
        &url,
        Duration::from_millis(100),
        json!({}),
        &[Question::shipped("is_ask"), rule_question("d-1", "D1")],
    );
    assert!(
        ds.iter().all(|d| d.ms < 100 + 2_000),
        "blocked past the bound: {ds:?}"
    );
    assert!(ds
        .iter()
        .all(|d| d.error.is_some() && d.escalate == Escalate::Model));
    server.join().ok();
}
