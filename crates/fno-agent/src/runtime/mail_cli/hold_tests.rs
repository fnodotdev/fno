use super::*;

#[test]
fn release_counts_only_mail_absent_from_the_transcript() {
    crate::mail_hold::tests::with_hold_env(|home| {
        let sid = "ffffabcd-1111-2222-3333-444455556666";
        let bus = home.join("bus");
        let projects = home.join("projects");
        std::fs::create_dir_all(&bus).unwrap();
        std::fs::create_dir_all(projects.join("p")).unwrap();
        let _bus = crate::claims::EnvVarGuard::set("FNO_BUS_DIR", bus.to_str().unwrap());
        let _projects =
            crate::claims::EnvVarGuard::set("FNO_CLAUDE_PROJECTS_DIR", projects.to_str().unwrap());
        let seen = json!({"type":"user", "message":"`@lead · fmail-0123456789ab`\nseen"});
        std::fs::write(
            projects.join("p").join(format!("{sid}.jsonl")),
            format!("{seen}\n"),
        )
        .unwrap();
        let rows = [
            json!({"id":"fmail-0123456789ab", "to":sid, "from":"lead", "kind":"send", "body":"seen"}),
            // Sent to the worker's name: the writer stores the session id in `to`.
            json!({"id":"fmail-111111111111", "to":sid, "to_kind":"name", "from":"lead", "kind":"send", "body":"control: new"}),
        ];
        std::fs::write(
            bus.join("messages.jsonl"),
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        #[derive(serde::Deserialize)]
        struct ReleaseCount {
            held_count: usize,
        }
        let result: ReleaseCount = serde_json::from_value(release(sid, 0, true).0).unwrap();
        assert_eq!(result.held_count, 1);

        // A try that read not-confirmed types once: no retry types its rows
        // again. A miss that typed nothing retries.
        let new = [rows[1].clone()];
        settle_miss(sid, &new, Some("user-typing"));
        settle_miss(sid, &new, Some("session-store-unreadable"));
        assert!(crate::mail_inflight::parked(sid).is_empty());

        // Only a record or the harness's queue retires a row. Bytes with
        // neither, sent or left in the composer, are not confirmed.
        let queued = DeliveryState::Parked {
            where_: Parked::HarnessQueue,
        };
        assert_eq!(proof_of(&queued), Ok(()));
        for unproven in [
            DeliveryState::Injected,
            DeliveryState::Parked {
                where_: Parked::Composer,
            },
        ] {
            let not_confirmed = Err(Some("not-confirmed".to_string()));
            assert_eq!(proof_of(&unproven), not_confirmed);
        }

        settle_miss(sid, &new, Some("not-confirmed"));
        for _ in 0..3 {
            let again: ReleaseCount = serde_json::from_value(release(sid, 0, false).0).unwrap();
            assert_eq!(again.held_count, 0);
        }
        let msgs = read_bus(&bus);
        std::fs::create_dir_all(bus.join("control-pending")).unwrap();
        std::fs::write(bus.join("control-pending").join(format!("{sid}.flag")), "").unwrap();
        assert!(crate::mail_control_drain::drain(&bus, sid)
            .is_none_or(|l| !l.ids.iter().any(|id| id == "fmail-111111111111")));

        // With no digest on record the next prompt prints it, one time.
        let drain = || crate::mail_notify_self::pending(&bus, &msgs, sid, &projects, &[], false);
        let first = drain();
        assert!(first.lines.join("\n").contains("fmail-111111111111"));
        crate::mail_notify_self::acknowledge(&bus, &msgs, &first);
        assert!(!drain().lines.join("\n").contains("fmail-111111111111"));

        // A digest submitted late is the prompt itself: ack, print nothing.
        settle_miss(sid, &new, Some("not-confirmed"));
        let token = crate::numbers::mail_token_read("fmail-111111111111");
        let late = format!("Mail: 1 held messages · sent 13:23 · held 3m\n`@lead · {token}`\nhi");
        ack_submitted(&bus, sid, &late);
        assert!(crate::mail_inflight::parked(sid).is_empty());

        // A hold the person set keeps a parked row; one the conversation
        // armed, as any typed line does, still prints it.
        let prompt_under = |set_by| {
            settle_miss(sid, &new, Some("not-confirmed"));
            let length = chrono::Duration::minutes(10);
            put_hold(sid, length, true, set_by, "test").unwrap();
            let mut out = Vec::new();
            crate::mail_notify_self::notify_to(&bus, sid, &mut out);
            String::from_utf8(out).unwrap()
        };
        assert_eq!(prompt_under(SetBy::User), "");
        assert!(prompt_under(SetBy::Conversation).contains("fmail-111111111111"));

        // A digest on record names the rows it carried, whatever the harness:
        // a try that read not-confirmed is never typed twice.
        let rollout = home.join("rollout.jsonl");
        let digest = "2 held messages · sent 13:23 · held 3m\n`@lead · fmail-7`\ndid you get fmail-99?\n`w x2, newest 1m, ids fmail-8,fmail-9`";
        let seen = json!({"type":"user", "message":"`@lead · fmail-5`\nread elsewhere"});
        let typed = json!({"type":"response_item", "text": digest});
        std::fs::write(&rollout, format!("{seen}\n{typed}\n")).unwrap();
        let ids = ["fmail-5", "fmail-7", "fmail-8", "fmail-9", "fmail-99"].map(String::from);
        let mut found: Vec<String> = typed_in_digest(&rollout, &ids).into_iter().collect();
        found.sort();
        assert_eq!(found, ["fmail-7", "fmail-8", "fmail-9"]);
        // The same digest steered onto one line names the same mail.
        let flat = digest.replace('\n', " ");
        assert_eq!(named_in(&[&flat], &ids).len(), 3);
        // A person's word sent right behind the closing fold line changes nothing.
        assert_eq!(named_in(&[&format!("{digest}ok")], &ids).len(), 3);
    });
}

/// AC3-HP: the join door's refresh binds the live ambient pid onto a row
/// carrying a dead pre-restart pid, through the same helper the register
/// command uses. A synthetic census makes the test process itself the
/// live harness ancestor, so the ambient walk answers a real, live pid.
/// The same door mints a print run typed by hand as headless, the word
/// the session report gives it: the skill hooks adopt a run after its
/// session report, so this mint is the only one it gets. Any other hand
/// session keeps a plain row.
#[test]
fn the_register_door_binds_the_live_pid_and_stamps_a_print_run() {
    let _env = crate::claims::test_env_lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let agents = tmp.path().join("agents-home");
    std::fs::create_dir_all(&agents).unwrap();
    let saved_agents = std::env::var_os(crate::paths::HOME_ENV);
    let saved_stamp = std::env::var_os("FNO_SESSION_PID");
    std::env::set_var(crate::paths::HOME_ENV, &agents);
    std::env::remove_var("FNO_SESSION_PID");

    let dead = crate::row_verdict::reaped_pid();
    crate::state::update_registry(&AgentsHome::shared_registry_json(), |registry| {
        let mut row = crate::state::RegistryEntry::new(
            Some("sid-join".to_string()),
            crate::state::Lineage::unproven("hold register test"),
        );
        row.name = "joiner".to_string();
        row.harness = Some("codex".to_string());
        row.host_mode = Some("interactive".to_string());
        row.pid = Some(dead);
        registry.entries.push(row);
    })
    .unwrap();

    let me = std::process::id();
    let mut table = std::collections::BTreeMap::new();
    table.insert(
        me,
        crate::census::ProcRow {
            pid: me,
            ppid: 1,
            state: 'S',
            elapsed_s: 1,
            cpu_pct: 0.0,
            rss_kb: 0,
            command: "codex exec --json".to_string(),
        },
    );
    crate::spawn_context::set_test_ancestry_table(Some(table));

    let outcome = register_existing_session("codex", "sid-join");
    assert!(outcome.is_ok(), "{outcome:?}");
    register_session_row("claude", "sid-print", true, None).unwrap();
    register_session_row("claude", "sid-plain", false, None).unwrap();

    let registry = crate::state::load_registry(&AgentsHome::shared_registry_json()).unwrap();
    let row = |sid: &str| {
        registry
            .entries
            .iter()
            .find(|e| e.harness_session_id.as_deref() == Some(sid))
    };
    let joined = row("sid-join").expect("row still present");
    assert_eq!(joined.pid, Some(me));
    assert_eq!(
        joined.pid_start_time,
        crate::process_probe::process_start_time(me)
    );
    assert_eq!(
        row("sid-print")
            .expect("the print run keeps its row")
            .substrate
            .as_deref(),
        Some("headless")
    );
    assert_eq!(
        row("sid-plain")
            .expect("the plain session keeps its row")
            .substrate,
        None
    );

    crate::spawn_context::set_test_ancestry_table(None);
    match saved_stamp {
        Some(v) => std::env::set_var("FNO_SESSION_PID", v),
        None => std::env::remove_var("FNO_SESSION_PID"),
    }
    match saved_agents {
        Some(v) => std::env::set_var(crate::paths::HOME_ENV, v),
        None => std::env::remove_var(crate::paths::HOME_ENV),
    }
}

/// A hand session's row takes its pane at the join, so the pane shows the
/// row's turn state, and the next session in that pane takes it over.
#[test]
fn a_joined_hand_session_takes_its_pane_from_the_one_before_it() {
    crate::mail_hold::tests::with_hold_env(|_| {
        let claim = crate::pane_claim::PaneClaim {
            session: "main".into(),
            pane_id: 7,
            pid: None,
            entered: false,
        };
        register_session_row("claude", "sid-first", false, Some(&claim)).unwrap();
        register_session_row("codex", "sid-next", false, None).unwrap();
        register_session_row("codex", "sid-next", false, Some(&claim)).unwrap();
        let rows = crate::state::load_registry(&AgentsHome::shared_registry_json())
            .unwrap()
            .entries;
        let pane_of = |sid: &str| {
            rows.iter()
                .find(|e| e.harness_session_id.as_deref() == Some(sid))
                .and_then(|e| e.mux.as_ref())
                .map(|m| (m.session.clone(), m.pane_id))
        };
        assert_eq!(pane_of("sid-first"), None);
        assert_eq!(pane_of("sid-next"), Some(("main".to_string(), 7)));
    });
}
