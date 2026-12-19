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
    Approval::from_frame(json!({"id": 0, "method": method, "params": params})).unwrap()
}

fn behavior() -> Behavior {
    Behavior {
        approval: Some(command_params()),
        turn_duration: Duration::from_secs(60),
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
    driver.into_actor_with(Arc::new(|_| {}), Arc::new(|_| {}), Some(lane))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_colliding_approval_is_held_recorded_and_answered_under_the_server_id() {
    let _guard = crate::path_test_guard();
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path().join("agents"));
    let daemon = FakeDaemon::start(behavior());
    let actor = actor(&home, |ask, _| {
        assert_eq!(ask.resources, ["/bin/zsh -lc 'touch /tmp/x'"]);
        let evidence = ask.evidence.clone().unwrap();
        for part in ["thread-t", "turn-1", "exec-1", "touch", "cancel"] {
            assert!(evidence.contains(part), "{part}: {evidence}");
        }
        Answer::HoldForUser {
            question_id: Some("q-1".into()),
        }
    })
    .await;
    let start = daemon.first_params("thread/start").unwrap();
    assert_eq!(start["approvalPolicy"], "on-request");
    assert_eq!(start["sandbox"], "read-only");

    // The approval carries the id of the turn/start it arrives ahead of. The
    // turn still starts, so the request was not read as the response.
    let reply = actor.submit("go".into()).await.unwrap();
    let held = wait_pending(&home, |a| a.question_id.is_some()).await;
    assert_eq!(actor.current_turn_id().as_deref(), Some("turn-1"));
    assert_eq!(held.item_id, "exec-1");
    assert_eq!(held.available_decisions.len(), 3);

    let refused = actor.answer(Choice::AllowAlways).await.unwrap_err();
    assert_eq!(
        refused.to_string(),
        "codex did not offer acceptForSession for this request, so allow_always is refused \
         (offered: accept, acceptWithExecpolicyAmendment, cancel)"
    );
    assert!(answers(&daemon).is_empty(), "a refusal sends nothing");

    let receipt = actor.answer(Choice::AllowOnce).await.unwrap();
    assert!(receipt.resolved);
    assert_eq!(reply.await.unwrap().unwrap().status, "completed");
    assert_eq!(
        answers(&daemon),
        [(held.request_id, json!({"decision": "accept"}))]
    );
    assert!(pending(&home).is_empty());
    assert_eq!(
        actor.answer(Choice::AllowOnce).await.unwrap_err(),
        ApprovalError::NothingPending
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denial_steers_its_reason_in_before_it_declines() {
    let _guard = crate::path_test_guard();
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path().join("agents"));
    let daemon = FakeDaemon::start(behavior());
    let actor = actor(&home, |_, _| Answer::ModelNote("fno held this".into())).await;
    let reply = actor.submit("go".into()).await.unwrap();
    assert_eq!(reply.await.unwrap().unwrap().status, "completed");
    let frames = daemon.received();
    let steer = frames
        .iter()
        .position(|f| f["method"] == "turn/steer" && f.to_string().contains("fno held this"))
        .expect("the note is steered into the turn");
    let decline = frames
        .iter()
        .position(|f| f["result"] == json!({"decision": "decline"}))
        .expect("the approval is declined");
    assert!(steer < decline);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replayed_approval_keeps_the_question_it_already_has() {
    let _guard = crate::path_test_guard();
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path().join("agents"));
    let mut asked = approval("item/commandExecution/requestApproval", command_params());
    asked.question_id = Some("q-old".into());
    crate::state::write_json_atomic(
        &record_dir(&home).join("thread-t.json"),
        &Record {
            worker: "w1".into(),
            thread_id: "thread-t".into(),
            pending: vec![asked.clone()],
        },
    )
    .unwrap();
    let daemon = FakeDaemon::start(behavior());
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
    assert!(actor.answer(Choice::AllowOnce).await.unwrap().resolved);
    assert_eq!(
        answers(&daemon),
        [(json!(1), json!({"decision": "accept"}))]
    );
}

#[test]
fn a_permissions_answer_grants_what_was_asked_for_one_turn_or_nothing() {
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

    let mut offered = command_params();
    offered["availableDecisions"] = json!(["accept", "acceptForSession", "decline"]);
    let offered = approval("item/commandExecution/requestApproval", offered);
    assert_eq!(
        offered.reply(Choice::AllowAlways).unwrap(),
        json!({"decision": "acceptForSession"})
    );
}
