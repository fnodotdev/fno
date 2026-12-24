use super::*;
use crate::codex_inject::STOPPED;

/// Mail tries a quiet codex thread live, and leaves a stopped one alone. One
/// mail makes at most one reopen and at most one turn. A thread that does not
/// get its limits back gets no second send.
#[test]
fn mail_opens_a_quiet_codex_thread_once_or_waits() {
    let lost = || DeliveryState::failed(NO_PROFILE);
    let run = |answers: Vec<DeliveryState>, reopened: Result<(), Closed>| {
        let (mut sends, mut reopens) = (0, 0);
        let mut reasons = vec!["earlier".to_string()];
        let mut answers = answers.into_iter();
        let state = send_or_reopen(
            &mut reasons,
            |reasons| {
                sends += 1;
                let answer = answers.next().expect("no further send");
                if let DeliveryState::Failed { reason } = &answer {
                    reasons.push(reason.clone());
                }
                answer
            },
            || {
                reopens += 1;
                reopened
            },
        );
        (state, reasons.join(";"), sends, reopens)
    };
    let (state, reasons, sends, reopens) = run(vec![lost(), DeliveryState::Injected], Ok(()));
    assert_eq!((state, sends, reopens), (DeliveryState::Injected, 2, 1));
    assert_eq!(reasons, "earlier");

    let refused = Err(Closed::Refused("its folder is gone".into()));
    let (state, reasons, sends, reopens) = run(vec![lost()], refused);
    assert_eq!((state, sends, reopens), (lost(), 1, 1));
    assert!(reasons.ends_with(NOT_REOPENED), "{reasons}");
    assert!(crate::codex_inject::thread_waits(&reasons));

    // A pane keeps its own refusal: a person answers there.
    let (state, reasons, sends, _) = run(vec![lost()], Err(Closed::NotHosted));
    assert_eq!((state, sends), (lost(), 1));
    assert!(!reasons.contains(NOT_REOPENED), "{reasons}");

    // Lost again at once: the mail waits, and nothing opens the thread twice.
    let (state, reasons, sends, reopens) = run(vec![lost(), lost()], Ok(()));
    assert_eq!((state, sends, reopens), (lost(), 2, 1));
    assert!(reasons.ends_with(NOT_REOPENED), "{reasons}");

    // A turn that may be running is never sent twice.
    let unacked = DeliveryState::failed("turn-start-unacked");
    let (state, _, sends, reopens) = run(vec![unacked.clone()], Ok(()));
    assert_eq!((state, sends, reopens), (unacked, 1, 0));

    let row = |status: &str, by: &str| {
        json!({
            "name": "t", "harness": "codex", "host_mode": "interactive", "cwd": "/repo",
            "status": status, "created_at": "2026-12-24T01:00:00Z",
            "harness_session_id": "0198f313-0000-7000-8000-000000000001",
            "stop": {"by": by, "at": "2026-12-24T02:00:00Z"},
        })
    };
    let stopped = |row: &Value| {
        serde_json::from_value::<crate::state::RegistryEntry>(row.clone())
            .expect("a row")
            .is_stopped_on_purpose()
    };
    let quiet = row("orphaned", "terminal-sweep");
    assert!(wakes_when_quiet(&quiet) && !stopped(&quiet));
    assert!(stopped(&row("exited", "stop-command")));
    // A sweep of an older fno wrote this over the stop.
    assert!(stopped(&row("orphaned", "stop-command")));
    // An older fno left the record on a worker that an ask opened again.
    assert!(!stopped(&row("live", "stop-command")));
    // The stop came while the mail was on its way.
    for (by, stays) in [("stop-command", true), ("terminal-sweep", false)] {
        let mut delivered = row("exited", by);
        stamp_row(&mut delivered, "hosted");
        assert_eq!(stopped(&delivered), stays, "{delivered}");
        let status = delivered.pointer("/status").and_then(Value::as_str);
        assert_eq!(status == Some("live"), !stays, "{delivered}");
    }
    let mut pane = quiet;
    pane.as_object_mut()
        .expect("a row")
        .insert("mux".into(), json!({"session": "main", "pane_id": 3}));
    assert!(!wakes_when_quiet(&pane));

    let said = |why: &str| {
        crate::mail_receipt::demotion("m", Some(why), 0.0, Some("t"), None, None, None, None)
    };
    for why in [STOPPED.to_string(), format!("{NO_PROFILE};{NOT_REOPENED}")] {
        let text = said(&why);
        assert!(text.contains("queued (durable)"), "{text}");
        assert!(text.contains("fno mail ask t"), "{text}");
        assert!(!text.contains("pane"), "{text}");
        let notice = crate::mail_receipt::warn_deferred("t", "plain", Some(&why), None);
        assert!(notice.contains("fno mail ask t"), "{notice}");
        assert!(!notice.contains("session resume"), "{notice}");
    }
}
