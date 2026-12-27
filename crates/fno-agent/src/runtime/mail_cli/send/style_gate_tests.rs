use super::*;
use crate::claims::EnvVarGuard;

/// A spent control window refuses naming the cap, the body word count,
/// and the way out. Withdrawing the charged message frees the window
/// for its retry.
#[test]
fn a_withdrawn_control_send_frees_its_words_and_the_refusal_names_the_way_out() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let _bus = EnvVarGuard::set("FNO_BUS_DIR", scratch.path().to_str().unwrap());
    let inbound = |id: &str| {
        let row = json!({
            "from": "b", "to": "a", "kind": "send", "id": id,
            "ts": chrono::Utc::now().to_rfc3339()
        });
        std::fs::write(scratch.path().join("messages.jsonl"), row.to_string()).unwrap();
    };
    inbound("first");
    let body = format!("control: {}", style_clean_body(45));
    assert!(matches!(
        reserve_send_budget("a", "b", &body, "msg-A"),
        Ok(Some(_))
    ));
    let Err((refusal, 1)) = reserve_send_budget("a", "b", &body, "msg-R") else {
        panic!("a second 46-word control send must overrun the 60-word window");
    };
    assert!(refusal.contains("running 46 + 46 over cap 60"), "{refusal}");
    assert!(
        refusal.contains("14 words left including the control: prefix"),
        "{refusal}"
    );
    assert!(!refusal.contains("drop the control: prefix"));
    let tail = format!("control: {}", style_clean_body(13));
    let Ok(reservation) = reserve_send_budget("a", "b", &tail, "msg-B") else {
        panic!("the advertised allowance must fit");
    };
    let Err((full, 1)) = reserve_send_budget("a", "b", &tail, "msg-C") else {
        panic!("the window is full");
    };
    assert!(full.contains("wait for a reply"), "{full}");
    release_budget(&reservation);
    assert_eq!(release_budget_by_id("msg-A"), 1);
    assert_eq!(release_budget_by_id("msg-A"), 0);
    assert!(matches!(
        reserve_send_budget("a", "b", &body, "msg-R"),
        Ok(Some(_))
    ));
    inbound("second");
    assert!(matches!(
        reserve_send_budget("a", "b", &body, "after-reply"),
        Ok(Some(_))
    ));
    write_durable_thread_stamps_control_pending_only_for_control_bodies();
}

/// A control body durably appended must stamp the recipient's
/// `control-pending/<form>.flag`: the PreToolUse tool-boundary drain's only
/// way to learn there is something to land mid-turn. An ordinary body must
/// not stamp it, so prompt-boundary delivery keeps owning that lane.
///
/// Called only while the caller above still holds `test_env_lock()`: that
/// guard already serializes this helper's env-var writes, and `Mutex` is
/// not reentrant, so a second `.lock()` here deadlocks the same thread.
fn write_durable_thread_stamps_control_pending_only_for_control_bodies() {
    let scratch = tempfile::tempdir().unwrap();
    let _bus = EnvVarGuard::set("FNO_BUS_DIR", scratch.path().to_str().unwrap());
    // The durable append also writes the chats index, resolved off
    // FNO_AGENT_HOME: left ambient, that index lands outside `scratch`
    // under the real home instead of failing closed.
    let agents_home = scratch.path().join("agents-home");
    std::fs::create_dir_all(&agents_home).unwrap();
    let _home = EnvVarGuard::set(crate::paths::HOME_ENV, agents_home.to_str().unwrap());
    let flag = scratch
        .path()
        .join("control-pending")
        .join("recipient-abc.flag");

    write_durable_thread(
        "recipient-abc",
        "sender-a",
        "send",
        "control: stop and wait",
        "msg-control",
        None,
        None,
        None,
        None,
        None,
        "owner",
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(
        flag.exists(),
        "a control body must stamp the recipient's control-pending flag"
    );

    std::fs::remove_file(&flag).unwrap();
    write_durable_thread(
        "recipient-abc",
        "sender-a",
        "send",
        "an ordinary status update",
        "msg-ordinary",
        None,
        None,
        None,
        None,
        None,
        "owner",
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(
        !flag.exists(),
        "an ordinary body must not stamp the control-pending flag"
    );
}

fn style_clean_body(n_words: usize) -> String {
    let words: Vec<String> = (0..n_words).map(|i| format!("w{i}")).collect();
    words
        .chunks(5)
        .map(|chunk| format!("{}.", chunk.join(" ")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The quiet-recovery help shape, composed to the exact size the real
/// refusals shipped at: an 83-word control body. The arm's escalation
/// lands uncapped and its envelope names `daemon` provenance, while the
/// same body from an ordinary session still overruns the 60-word window.
#[test]
fn an_arm_s_send_door_lands_its_escalation_names_daemon_and_a_session_s_body_still_refuses() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let _bus = EnvVarGuard::set("FNO_BUS_DIR", scratch.path().to_str().unwrap());
    let compose = |reason: &str| {
        format!(
            "control: <help class=\"stuck\" reason=\"unfinished-worker\">{node}: {name} in {cwd}: {reason}. Review the unfinished work and take ownership of this node.</help>",
            node = "x-da5a",
            name = "t-guide-section-desktop",
            cwd = "/Users/bb16/.fno/worktrees/fno/x-da5a",
        )
    };
    let count = |body: &str| crate::backlog::style_check::word_count(body);
    let words = |n: usize| {
        (0..n)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut n = 83usize.saturating_sub(count(&compose("")));
    let mut body = compose(&words(n));
    while count(&body) < 83 {
        n += 1;
        body = compose(&words(n));
    }
    while count(&body) > 83 && n > 0 {
        n -= 1;
        body = compose(&words(n));
    }
    assert_eq!(
        count(&body),
        83,
        "the escalation pins the size the defect shipped at"
    );
    assert!(
        daemon_arm_escalation_uncapped("fno/quiet-recovery", Some("scheduler")),
        "a daemon origin arms the escalation past the cap"
    );
    assert!(
        !daemon_arm_escalation_uncapped("fno/quiet-recovery", Some("peer")),
        "a session origin stays capped: the name alone grants nothing"
    );
    assert!(
        !daemon_arm_escalation_uncapped("philip", Some("scheduler")),
        "a session sender gains nothing from the daemon origin"
    );
    let Err((arm_refusal, 1)) =
        reserve_send_budget("fno/quiet-recovery", "philip", &body, "msg-arm")
    else {
        panic!("the reserve door itself never exempts an arm-shaped sender");
    };
    assert!(arm_refusal.contains("over cap 60"), "{arm_refusal}");
    let Err((refusal, 1)) = reserve_send_budget("a", "philip", &body, "msg-session") else {
        panic!("a session's 83-word control body must still overrun the window");
    };
    assert!(refusal.contains("running 0 + 83 over cap 60"), "{refusal}");
    let (harness, session) =
        super::engine::stamped_sender_provenance(None, "fno/quiet-recovery", Some("scheduler"));
    assert_eq!(harness.as_deref(), Some("daemon"));
    assert_eq!(
        session, None,
        "an arm carries no session: a Some would shorten the sender name"
    );
    let row =
        json!({"harness": "claude", "harness_session_id": "11111111-2222-3333-4444-555555555555"});
    let (harness, session) = super::engine::stamped_sender_provenance(
        Some(&row),
        "fno/quiet-recovery",
        Some("scheduler"),
    );
    assert_eq!(harness.as_deref(), Some("claude"));
    assert_eq!(
        session.as_deref(),
        Some("11111111-2222-3333-4444-555555555555")
    );
}
