use super::*;
use crate::fnod::tests::serve_once;

type Hold = Result<String, HoldError>;

#[derive(serde::Deserialize)]
struct Row {
    data: Value,
}

fn ask(user_rule: bool) -> ThreadAsk {
    ThreadAsk {
        harness: "opencode".into(),
        session_id: "ses_a".into(),
        request_id: "per_a".into(),
        action: "bash".into(),
        resources: vec!["touch /tmp/x".into()],
        cwd: PathBuf::from("/w"),
        worker: Some("w1".into()),
        user_rule,
        shown: "\"touch /tmp/x\"".into(),
        evidence: "ask per_a".into(),
        grantable: true,
        listed: false,
    }
}

fn trained(irreversible: bool) -> Question {
    let mut q = question(irreversible);
    q.trained = true;
    q.escalate_below = 0.6;
    q
}

/// The `data` object of each journaled answer row.
fn rows(events: &Path) -> Vec<Value> {
    crate::event_store::journal_text(events, &["thread_permission_answered"])
        .lines()
        .filter_map(|l| serde_json::from_str::<Row>(l).ok())
        .map(|r| r.data)
        .collect()
}

const ROUTINE: &str =
    r#"{"answers":{"thread_permission":{"probabilities":{"routine":0.9,"unsure":0.1}}}}"#;

#[test]
fn a_sure_routine_answer_allows_and_journals_its_label() {
    let dir = tempfile::tempdir().unwrap();
    let events = dir.path().join("events.jsonl");
    let (url, server) = serve_once(ROUTINE, Duration::ZERO);
    let no_hold = |_: &ThreadAsk| -> Hold { panic!("no hold") };
    let answer = decide_with(
        &ask(false),
        &trained(false),
        &url,
        Duration::from_secs(2),
        &no_hold,
        &events,
    );
    server.join().unwrap();
    assert_eq!(answer, Answer::Allow);
    let rows = rows(&events);
    assert_eq!(rows.len(), 1);
    let data = &rows[0];
    assert_eq!(data["fnod_label"], "routine");
    assert_eq!(data["answer"], "allow");
    assert_eq!(data["request_id"], "per_a");
}

#[test]
fn fnod_off_or_slow_or_untrained_never_allows() {
    let dir = tempfile::tempdir().unwrap();
    let events = dir.path().join("events.jsonl");
    let no_hold = |_: &ThreadAsk| -> Hold { panic!("no hold") };
    let off = decide_with(
        &ask(false),
        &trained(true),
        "",
        Duration::from_millis(100),
        &no_hold,
        &events,
    );
    assert!(
        matches!(off, Answer::ModelNote(ref m) if m.contains("Do not retry")),
        "{off:?}"
    );

    let (url, server) = serve_once(ROUTINE, Duration::from_millis(600));
    let slow = decide_with(
        &ask(false),
        &trained(false),
        &url,
        Duration::from_millis(100),
        &no_hold,
        &events,
    );
    server.join().ok();
    assert!(matches!(slow, Answer::ModelNote(_)), "{slow:?}");

    // The shipped question is untrained: a sure routine answer still goes
    // to the model.
    let (url, server) = serve_once(ROUTINE, Duration::ZERO);
    let fresh = decide_with(
        &ask(false),
        &question(false),
        &url,
        Duration::from_secs(2),
        &no_hold,
        &events,
    );
    server.join().unwrap();
    assert!(matches!(fresh, Answer::ModelNote(_)), "{fresh:?}");
}

#[test]
fn a_user_rule_holds_for_the_user_and_a_failed_filing_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let events = dir.path().join("events.jsonl");
    let filed = |_: &ThreadAsk| -> Hold { Ok("q-1".into()) };
    let (url, server) = serve_once(ROUTINE, Duration::ZERO);
    // Untrained, as the shipped question is: the user's rule needs no label.
    let held = decide_with(
        &ask(true),
        &question(true),
        &url,
        Duration::from_secs(2),
        &filed,
        &events,
    );
    server.join().unwrap();
    assert_eq!(
        held,
        Answer::HoldForUser {
            question_id: Some("q-1".into())
        }
    );

    let broken = |_: &ThreadAsk| -> Hold { Err(HoldError { code: 3 }) };
    let (url, server) = serve_once(ROUTINE, Duration::ZERO);
    let refused = decide_with(
        &ask(true),
        &trained(true),
        &url,
        Duration::from_secs(2),
        &broken,
        &events,
    );
    server.join().unwrap();
    assert!(matches!(refused, Answer::ModelNote(_)), "{refused:?}");
    let data = rows(&events).pop().unwrap();
    assert_eq!(data["hold_error"], "outstanding ask exited 3");

    // A transport that lists its asks keeps the hold without a question.
    let listed = ThreadAsk {
        listed: true,
        ..ask(true)
    };
    let held = decide_with(
        &listed,
        &question(true),
        "",
        Duration::ZERO,
        &broken,
        &events,
    );
    assert_eq!(held, Answer::HoldForUser { question_id: None });

    // With no node, an OpenCode ask (unlisted) files nothing; a listed one does.
    assert!(!hold_filing(&ask(true), None).permission_hold);
    assert!(hold_filing(&listed, None).permission_hold);
}
