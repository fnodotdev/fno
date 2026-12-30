use super::*;
use crate::codex_fake_daemon::{Behavior, FakeDaemon};
use crate::codex_posture::{resolve_thread_posture, CodexPosture};
use crate::codex_thread::{CodexThread, CodexThreadActor};

/// The frame codex 0.177.4 sent, with the ids shortened.
fn command_params() -> Value {
    json!({
        "kind": "command", "threadId": "thread-t", "turnId": "turn-1", "itemId": "exec-1",
        "startedAtMs": 1, "environmentId": "local", "reason": "Allow this touch?",
        "command": "/bin/zsh -lc 'touch\n/tmp/x'",
        "availableDecisions": [
            "accept",
            {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["touch", "/tmp/x"]}},
            "cancel"
        ]
    })
}

fn approval(method: &str, params: Value) -> Approval {
    let frame = json!({"id": 0, "method": method, "params": params});
    Approval::from_frame(&frame, &Changes::new()).unwrap()
}

fn answer(choice: Choice, approval: Option<&str>) -> PersonAnswer {
    PersonAnswer {
        choice,
        approval: approval.map(str::to_string),
        caller: "user".into(),
    }
}

fn behavior() -> Behavior {
    Behavior {
        approvals: vec![command_params()],
        turn_duration: Duration::from_secs(60),
        thread_sandbox: Some(json!({"type": "readOnly"})),
        ..Behavior::quick()
    }
}

/// The responses the fake received, as `(id, result)`.
fn answers(daemon: &FakeDaemon) -> Vec<(Value, Value)> {
    daemon
        .received()
        .into_iter()
        .filter(|frame| frame.get("method").is_none())
        .map(|frame| (frame["id"].clone(), frame["result"].clone()))
        .collect()
}

async fn wait_pending(home: &AgentsHome, ready: impl Fn(&Approval) -> bool) -> Approval {
    for _ in 0..500 {
        let found = pending(home)
            .into_iter()
            .flat_map(|record| record.pending)
            .find(|approval| ready(approval));
        if let Some(found) = found {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no pending approval was recorded");
}

async fn actor(
    home: &AgentsHome,
    hold: Duration,
    decide: impl Fn(&ThreadAsk, &Path) -> Answer + Send + Sync + 'static,
) -> CodexThreadActor {
    home.ensure_root().unwrap();
    let posture = resolve_thread_posture(None, Some("read-only:on-request"), None).unwrap();
    let driver = CodexThread::start(home.root(), None, &posture, None)
        .await
        .unwrap();
    let mut lane = driver.approval_lane(home, "w1");
    assert!(lane.user_rule, "on-request is the user's rule to be asked");
    lane.decide = Arc::new(decide);
    lane.hold = hold;
    driver.into_actor_with(Arc::new(|_| {}), Arc::new(|_| {}), Some(lane))
}

const HOUR: Duration = Duration::from_secs(3600);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grant_lands_only_on_the_approval_its_token_names() {
    let _guard = crate::path_test_guard();
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path().join("agents"));
    // Two approvals held at once, with the same command.
    let mut second = command_params();
    second["itemId"] = json!("exec-2");
    let daemon = FakeDaemon::start(Behavior {
        approvals: vec![command_params(), second],
        ..behavior()
    });
    let actor = actor(&home, HOUR, |ask, _| {
        // The newline shows as an escape, so line two never reads as line one.
        assert!(
            ask.shown.starts_with(r#""/bin/zsh -lc 'touch\n/tmp/x'""#),
            "{}",
            ask.shown
        );
        for part in ["thread-t", "turn-1", "exec-", "cancel", "--approval "] {
            assert!(ask.evidence.contains(part), "{part}: {}", ask.evidence);
        }
        Answer::HoldForUser {
            question_id: Some(format!("q-{}", ask.request_id)),
        }
    })
    .await;
    let start = daemon.first_params("thread/start").unwrap();
    assert_eq!(start["approvalPolicy"], "on-request");
    assert_eq!(start["sandbox"], "read-only");

    // The first approval carries the id of the turn/start it arrives ahead of.
    // The turn still starts, so the request was not read as the response.
    let reply = actor.submit("go".into()).await.unwrap();
    let asked = |item: &'static str| {
        wait_pending(&home, move |a| a.item_id == item && a.question_id.is_some())
    };
    let first = asked("exec-1").await;
    let second = asked("exec-2").await;
    assert_eq!(actor.current_turn_id().as_deref(), Some("turn-1"));
    assert_eq!(first.available_decisions.len(), 3);
    assert_ne!(first.token, second.token);

    let refused = |choice: Choice, token: Option<String>| {
        let actor = actor.clone();
        async move {
            actor
                .answer(answer(choice, token.as_deref()))
                .await
                .unwrap_err()
                .to_string()
        }
    };
    let bare = refused(Choice::AllowOnce, None).await;
    assert!(
        bare.contains("add --approval") && bare.contains(&second.token),
        "{bare}"
    );
    let unknown = refused(Choice::AllowOnce, Some("0000".into())).await;
    assert!(unknown.contains("0000 is not pending"), "{unknown}");
    let always = refused(Choice::AllowAlways, Some(second.token.clone())).await;
    assert!(
        always.contains("did not offer acceptForSession"),
        "{always}"
    );
    assert!(answers(&daemon).is_empty(), "a refusal sends nothing");

    let grant = answer(Choice::AllowOnce, Some(&second.token));
    let receipt = actor.answer(grant.clone()).await.unwrap();
    assert!(receipt.resolved);
    assert_eq!(Some(receipt.scope), second.scope);
    assert_eq!(
        answers(&daemon),
        [(second.request_id, json!({"decision": "accept"}))]
    );
    // Spent: the same command run again does not fall through to the first.
    let stale = actor.answer(grant).await.unwrap_err().to_string();
    assert!(
        stale.contains("is not pending") && stale.contains(&first.token),
        "{stale}"
    );
    assert_eq!(answers(&daemon).len(), 1);

    let grant = answer(Choice::AllowOnce, Some(&first.token));
    actor.answer(grant).await.unwrap();
    assert_eq!(reply.await.unwrap().unwrap().status, "completed");
    assert!(pending(&home).is_empty());
    assert_eq!(
        actor
            .answer(answer(Choice::AllowOnce, None))
            .await
            .unwrap_err(),
        ApprovalError::NothingPending
    );
}

/// The ladder's own refusal, and a held approval whose window ran out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denial_steers_its_reason_in_before_it_declines() {
    let _guard = crate::path_test_guard();
    let held = Answer::HoldForUser { question_id: None };
    for (hold, decided, reason) in [
        (
            HOUR,
            Answer::ModelNote("fno held this".into()),
            "fno held this",
        ),
        (Duration::ZERO, held, "nobody answered in time"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(dir.path().join("agents"));
        let daemon = FakeDaemon::start(behavior());
        let actor = actor(&home, hold, move |_, _| decided.clone()).await;
        let reply = actor.submit("go".into()).await.unwrap();
        assert_eq!(reply.await.unwrap().unwrap().status, "completed");
        let frames = daemon.received();
        let steer = frames
            .iter()
            .position(|f| f["method"] == "turn/steer" && f.to_string().contains(reason))
            .expect("the note is steered into the turn");
        let decline = frames
            .iter()
            .position(|f| f["result"] == json!({"decision": "decline"}))
            .expect("the approval is declined");
        assert!(steer < decline);
        assert!(pending(&home).is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_connection_keeps_the_approval_and_its_question_for_the_next_actor() {
    let _guard = crate::path_test_guard();
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path().join("agents"));
    // The server raises the approval, then the connection closes.
    let daemon = FakeDaemon::start(Behavior {
        unacked_turn_start: true,
        ..behavior()
    });
    let dropped = actor(&home, HOUR, |_, _| Answer::HoldForUser {
        question_id: None,
    })
    .await;
    drop(dropped.submit("go".into()).await);
    for _ in 0..500 {
        if dropped.is_gone() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(dropped.is_gone());
    let mut record = pending(&home)
        .pop()
        .expect("the record outlives the connection");
    record.pending[0].question_id = Some("q-old".into());
    crate::state::write_json_atomic(&record_path(&home, "thread-t"), &record).unwrap();
    let asked = record.pending.remove(0);

    // The replay lands ahead of the resume answer and shares its id.
    let driver = CodexThread::resume(
        dir.path(),
        "thread-t",
        None,
        &CodexPosture::bounded(),
        None,
        None,
    )
    .await
    .unwrap();
    let mut lane = driver.approval_lane(&home, "w1");
    assert!(!lane.user_rule, "the default posture never asks");
    lane.decide =
        Arc::new(|_: &ThreadAsk, _: &Path| -> Answer { panic!("the question is already filed") });
    let actor = driver.into_actor_with(Arc::new(|_| {}), Arc::new(|_| {}), Some(lane));
    let held = wait_pending(&home, |a| a.request_id == 1).await;
    assert_eq!(held.question_id.as_deref(), Some("q-old"));
    assert_eq!(held.since_ms, asked.since_ms);
    // The command printed before the drop still names this approval.
    let grant = answer(Choice::AllowOnce, Some(&asked.token));
    assert!(actor.answer(grant).await.unwrap().resolved);
    assert_eq!(
        answers(&daemon),
        [(json!(1), json!({"decision": "accept"}))]
    );
}

/// A file change shows the files its item announced, and takes no grant when
/// none were. An answer a viewer gave first leaves nothing to grant.
#[tokio::test]
async fn a_file_change_needs_its_files_and_a_viewer_answer_wins() {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path().join("agents"));
    home.ensure_root().unwrap();
    let mut desk = Desk::new(
        Some(ApprovalLane {
            worker: "w1".into(),
            cwd: "/w".into(),
            user_rule: true,
            home: home.clone(),
            hold: HOUR,
            decide: Arc::new(|_: &ThreadAsk, _: &Path| -> Answer {
                Answer::HoldForUser { question_id: None }
            }),
        }),
        "t",
    );
    let ask = |id: u64, item: &str| {
        json!({"id": id, "method": "item/fileChange/requestApproval", "params": {
            "threadId": "t", "turnId": "u", "itemId": item, "startedAtMs": 1, "grantRoot": "/etc"
        }})
    };
    desk.receive(ask(0, "blind"));
    let blind = desk.find(&json!(0)).unwrap();
    assert_eq!(blind.answers(), "deny");
    assert_eq!(
        desk.response(&json!(0), Choice::AllowOnce).unwrap_err(),
        ApprovalError::ScopeHidden
    );

    desk.note_started(&json!({"method": "item/started", "params": {
        "threadId": "t", "turnId": "u", "startedAtMs": 1, "item": {
            "type": "fileChange", "id": "seen", "status": "inProgress",
            "changes": [{"path": "a.rs", "kind": {"type": "update"}, "diff": "-x\n+y"}]
        }
    }}));
    desk.receive(ask(1, "seen"));
    let seen = desk.find(&json!(1)).unwrap().clone();
    let scope = seen.scope.as_deref().unwrap();
    for part in [
        r#"writes under "/etc""#,
        r#""a.rs""#,
        "update",
        r#""-x\n+y""#,
    ] {
        assert!(scope.contains(part), "{part}: {scope}");
    }
    let grant = answer(Choice::AllowOnce, Some(&seen.token));
    assert_eq!(desk.pick(&grant).unwrap().item_id, "seen");
    assert!(desk.response(&json!(1), Choice::AllowOnce).is_ok());

    // The mark stays blocked while a filed question waits, and only then.
    // A filing that failed is where a person is needed most.
    assert!(
        !desk.user_waits(),
        "a call still being judged does not count"
    );
    desk.hold(&json!(1), None);
    assert!(desk.user_waits());

    desk.resolved(&json!(1));
    assert!(!desk.user_waits());
    assert!(matches!(
        desk.pick(&grant),
        Err(ApprovalError::TokenNotPending { .. })
    ));
    assert_eq!(
        pending(&home)[0].pending.len(),
        1,
        "only the blind one waits"
    );

    // A request fno cannot read still shows, has a deadline and takes a denial.
    desk.receive(json!({
        "id": 2, "method": "item/tool/requestUserInput", "params": {"turnId": "u"}
    }));
    let unread = desk.find(&json!(2)).unwrap();
    assert_eq!(unread.answers(), "deny");
    assert_eq!(unread.item_id, "item/tool/requestUserInput");
    assert!(desk.next_deadline().is_some());
    let denial = desk.response(&json!(2), Choice::Deny).unwrap();
    assert!(denial.contains(r#""error""#), "{denial}");
    assert_eq!(desk.waiting_turn().as_deref(), Some("u"));
}

#[test]
fn a_request_shows_its_whole_scope_and_grants_no_more() {
    let home = AgentsHome::at("/h/agents");
    let shown = |params: Value| approval("item/commandExecution/requestApproval", params);
    // A hidden second line, a bidi override, and fields that widen the act.
    let mut wide = command_params();
    wide["command"] = json!("ls # tidy\nrm -rf ~/x\u{202e}");
    wide["cwd"] = json!("/w");
    wide["additionalPermissions"] = json!({"network": {"enabled": true}});
    wide["networkApprovalContext"] = json!({"host": "evil.test", "protocol": "https"});
    let wide = shown(wide);
    let scope = wide.scope.clone().unwrap();
    for part in [
        r"tidy\nrm -rf ~/x\u202e",
        r#"in "/w""#,
        "additionalPermissions",
        "evil.test",
    ] {
        assert!(scope.contains(part), "{part}: {scope}");
    }
    let mut long = command_params();
    long["command"] = json!(format!("echo {}; rm x", "a".repeat(400)));
    let long = shown(long);
    let line = long.headline(&home);
    assert!(
        line.contains("[CUT: 200 of ") && line.contains("/h/agents/codex-approvals/thread-t.json"),
        "{line}"
    );
    assert!(long.scope.as_ref().unwrap().contains("rm x"));
    assert_ne!(long.token, wide.token, "the token covers the scope");
    let mut stdin = command_params();
    stdin["kind"] = json!("writeStdin");
    assert_eq!(
        shown(stdin).reply(Choice::AllowOnce).unwrap_err(),
        ApprovalError::ScopeHidden
    );

    let asked = approval(
        "item/permissions/requestApproval",
        json!({
            "threadId": "t", "turnId": "u", "itemId": "i", "cwd": "/w", "reason": null,
            "permissions": {"network": {"enabled": true}, "fileSystem": null}
        }),
    );
    assert_eq!(
        asked.reply(Choice::AllowOnce).unwrap(),
        json!({"permissions": {"network": {"enabled": true}}, "scope": "turn"})
    );
    assert_eq!(
        asked.reply(Choice::Deny).unwrap(),
        json!({"permissions": {}, "scope": "turn"})
    );
    assert!(asked.reply(Choice::AllowAlways).is_err());
    let scope = asked.scope.as_deref().unwrap();
    assert!(
        scope.contains(r#"{"network":{"enabled":true}}"#) && scope.contains(r#"in "/w""#),
        "{scope}"
    );

    let mut offered = command_params();
    offered["availableDecisions"] = json!(["accept", "acceptForSession", "decline"]);
    let offered = approval("item/commandExecution/requestApproval", offered);
    assert_eq!(
        offered.reply(Choice::AllowAlways).unwrap(),
        json!({"decision": "acceptForSession"})
    );
}
