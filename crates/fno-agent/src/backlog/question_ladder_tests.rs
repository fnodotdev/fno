use super::*;
use crate::territory::Team;

/// A world of live teams, each `(scope, level, session)`, over one epic node.
fn three_levels(teams: &[(&str, u8, &str)]) -> World {
    World {
        teams: teams
            .iter()
            .map(|(scope, level, sid)| Team {
                scope: scope.to_string(),
                level: *level,
                holder: format!("lead-{sid}"),
                holder_session: Some(sid.to_string()),
            })
            .collect(),
        entries: vec![
            json!({"id": "x-epic", "type": "epic", "project": "proj-a"}),
            json!({"id": "n-1", "parent": "x-epic", "project": "proj-a"}),
            json!({"id": "n-2", "project": "proj-b"}),
        ],
        projects: Ok([
            ("proj-a".to_string(), "/a".to_string()),
            ("proj-b".to_string(), "/b".to_string()),
        ]
        .into()),
        beats: Default::default(),
        load: Default::default(),
        now: 0,
    }
}

fn held_by(session: &str, scope: &str, class: &str) -> Value {
    json!({"question_id": "q-1", "node": "n-1", "session_id": "s-w", "class": class,
        "rung": {"level": "lead", "holder_session": session, "scope": scope, "beat_secs": 3300}})
}

fn with(mut row: Value, key: &str, value: Value) -> Value {
    row.as_object_mut().unwrap().insert(key.into(), value);
    row
}

#[allow(clippy::indexing_slicing)]
fn moved_to(step: Step) -> Option<String> {
    match step {
        Step::Move(Some(rung)) => rung["holder_session"].as_str().map(str::to_string),
        other => panic!("the row did not move to a lead: {other:?}"),
    }
}

/// The clock is the holder's beat: nothing moves while the beat that
/// follows arrival still runs, then one level at a time to the top lead.
/// There a class the user alone rules reaches the board, and any other row
/// stays and wakes the top lead again.
#[test]
fn an_unanswered_row_climbs_a_level_per_beat_and_only_the_users_class_reaches_the_board() {
    let w = three_levels(&[
        ("x-epic", 2, "s-2"),
        ("proj-a", 1, "s-1"),
        ("proj-a,proj-b", 0, "s-0"),
    ]);
    let row = held_by("s-2", "x-epic", "gate-override");
    let at = |beat, now| step(&row, 1_000, HolderBeat::Live(beat), &w, false, now);
    assert_eq!(
        at(Some(900), 1_700),
        Step::Wait,
        "the beat was before the row"
    );
    assert_eq!(at(Some(1_500), 1_700), Step::Wait, "the beat still runs");
    assert_eq!(moved_to(at(Some(1_500), 2_100)).as_deref(), Some("s-1"));
    assert_eq!(at(None, 4_899), Step::Wait);
    assert_eq!(moved_to(at(None, 4_900)).as_deref(), Some("s-1"));

    let top = held_by("s-0", "proj-a,proj-b", "gate-override");
    let rules = Rules::default();
    let late = |row: &Value, user_only| {
        step(
            row,
            1_000,
            HolderBeat::Live(Some(1_500)),
            &w,
            user_only,
            9_000,
        )
    };
    assert_eq!(late(&top, false), Step::Again);
    let taste = held_by("s-0", "proj-a,proj-b", "taste");
    assert!(needs_user(&taste, &rules));
    assert_eq!(late(&taste, true), Step::Move(None));

    let mark = crate::thread_permission::SUBJECT_MARK;
    let permission = json!({"node": "n-1", "subject": format!("worker-a{mark}req-1")});
    assert!(
        needs_user(&permission, &rules),
        "the call waits on the user"
    );
}

/// A holder that is gone misses its beat at once: its scope's successor
/// takes the row, then the next live lead, over a gap in the levels. With no
/// live lead the user hears it, but only after the whole clock.
#[test]
fn a_gone_holder_hands_the_row_to_its_successor_then_the_next_live_lead() {
    let row = held_by("s-gone", "x-epic", "gate-override");
    let late = |w: &World, now| step(&row, 1_000, HolderBeat::Gone, w, false, now);
    let succeeded = three_levels(&[("x-epic", 2, "s-new"), ("proj-a,proj-b", 0, "s-0")]);
    assert_eq!(moved_to(late(&succeeded, 1_600)).as_deref(), Some("s-new"));
    let gap = three_levels(&[("proj-a,proj-b", 0, "s-0")]);
    assert_eq!(moved_to(late(&gap, 1_600)).as_deref(), Some("s-0"));
    let nobody = three_levels(&[]);
    assert_eq!(late(&nobody, 1_600), Step::Wait);
    assert_eq!(late(&nobody, 4_900), Step::Move(None));
    // The same row as a worker blocker waits for the next lead instead.
    let blocker = with(row.clone(), "subject", json!("blocker:outside_hold-1"));
    let late = |w: &World| step(&blocker, 1_000, HolderBeat::Gone, w, false, 4_900);
    assert_eq!(late(&nobody), Step::Wait);
    assert_eq!(moved_to(late(&gap)).as_deref(), Some("s-0"));
    the_daemon_moves_a_gone_holders_row_once_and_wakes_the_next_lead();
    an_unread_registry_places_nothing();
}

/// A lead's own ask: a class only the user rules skips every lead, and a
/// class a lead rules goes to the lead above.
#[test]
#[allow(clippy::indexing_slicing)]
fn a_leads_own_ask_goes_to_the_user_only_for_the_users_class() {
    let w = three_levels(&[("x-epic", 2, "s-2"), ("proj-a,proj-b", 0, "s-0")]);
    let rules = Rules::default();
    let ask = |class| place_leads_ask(Some("n-1"), "s-2", class, &rules, &w, 3_300);
    assert_eq!(ask(Some("taste")), None);
    assert_eq!(ask(None), None);
    let up = ask(Some("gate-override")).expect("a lead above takes it");
    assert_eq!(up["holder_session"], json!("s-0"));
}

/// A lead's row is off the board, and shows once the daemon that climbs it
/// has missed two intervals.
#[test]
fn a_row_no_sweep_moved_for_two_intervals_shows_on_the_board() {
    let data = held_by("s-2", "x-epic", "gate-override");
    let asked = "1970-01-01T00:00:00Z";
    assert!(!on_board(&data, asked, 3_300 + BEAT_GRACE_SECS));
    assert!(on_board(&data, asked, 2 * 3_300 + BEAT_GRACE_SECS));
    // A worker blocker shows at no age, with a rung or without one. The same
    // row with choices is a question, so it shows.
    let blocker = with(data, "subject", json!("blocker:park-1"));
    assert!(!on_board(&blocker, asked, i64::MAX));
    assert!(!needs_user(&blocker, &Rules::default()));
    let blocker = with(blocker, "rung", Value::Null);
    assert!(!on_board(&blocker, asked, i64::MAX));
    let choices = json!([{"n": 1, "text": "Lift it"}]);
    assert!(on_board(&with(blocker, "options", choices), asked, 0));
}

#[test]
fn a_climb_adds_one_via_hop_and_lands_on_the_next_rung_or_the_board() {
    let row = json!({"ts": "t0", "data": {"question_id": "q-1",
            "rung": {"level": "lead", "holder_session": "s-l", "holder_name": "tomas"}}});
    let up = climbed(
        &row,
        Some(json!({"level": "higher", "holder_session": "s-h"})),
        "read PR 12",
        "t1",
    );
    assert_eq!(up["ts"], json!("t1"));
    assert_eq!(up["data"]["rung"]["holder_session"], json!("s-h"));
    assert_eq!(up["data"]["via"][0]["holder_name"], json!("tomas"));
    assert_eq!(up["data"]["via"][0]["evidence"], json!("read PR 12"));
    let top = climbed(&up, None, "no owner named", "t2");
    assert_eq!(top["data"]["rung"], json!({"level": "user"}));
    assert_eq!(top["data"]["via"].as_array().map(Vec::len), Some(2));
    assert!(on_board(&top["data"], "t2", 0));
}

#[test]
fn the_notification_leg_matches_the_board_visibility_level() {
    assert!(rung_is_user(None), "no rung reads user-rung");
    assert!(rung_is_user(Some(&json!({"level": "user"}))));
    assert!(!rung_is_user(Some(&json!({"level": "lead"}))));
    assert!(!rung_is_user(Some(&json!({"level": "higher"}))));
    assert!(
        rung_is_user(Some(&json!({}))),
        "a rung with no level reads user-rung, matching on_board"
    );
}

/// The daemon's own loop over the stores: one pass moves the row and wakes
/// its new holder, and the next pass inside that lead's beat moves nothing.
fn the_daemon_moves_a_gone_holders_row_once_and_wakes_the_next_lead() {
    let root = crate::paths::DeclaredRoot::declare("question-climb");
    let home = crate::paths::AgentsHome::from_env();
    home.ensure_root().unwrap();
    let mut lead = crate::state::RegistryEntry::default();
    lead.name = "lead-s-1".into();
    lead.harness_session_id = Some("s-1".into());
    lead.status = crate::AgentStatus::Live;
    lead.role_scope = Some("proj-a".into());
    lead.role_level = Some(1);
    let mut registry = crate::state::Registry::default();
    registry.entries.push(lead);
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let index = crate::provider_cap::questions_path(&home);
    let now = chrono::Utc::now();
    let asked = now - chrono::Duration::hours(3);
    let mut data = held_by("s-gone", "x-epic", "gate-override");
    if let Some(fields) = data.as_object_mut() {
        fields.insert("question".into(), json!("May it merge?"));
        fields.insert("blocks".into(), json!([]));
    }
    let row = json!({"ts": asked.to_rfc3339(), "type": "operator_question",
        "source": "target", "data": data});
    crate::provider_cap::append_questions_row(&index, &row).unwrap();
    // The text a machine files, through the real intake: it keeps the lead's
    // rung with no deadline. A row filed while no lead was live has none.
    let file = |id: &str, node: Option<&str>, rung: Option<Value>| {
        let blocker = Blocker {
            node,
            key: id,
            what: "The worker on n-1 waits.",
            because: "The same wait has held since 22:04.",
            unblock: "Tell it what to do next",
            tried: "Both stops were compared.",
            why: "w",
            user_hold: None,
        };
        let root = root.path();
        let request = crate::question_intake::IntakeRequest {
            permission_hold: false,
            question: blocker_file(&blocker),
            template: false,
            ask: Some(blocker.unblock.into()),
            options: Vec::new(),
            blocks: Vec::new(),
            node: node.map(str::to_string),
            subject: Some(format!("{BLOCKER_SUBJECT}{id}")),
            audience: Some("internal".into()),
            why: Some("w".into()),
            job: Vec::new(),
            session_id: Some("s-w".into()),
            harness: None,
            cwd: Some(root.to_string_lossy().into_owned()),
            asker: Some("worker-1".into()),
            laws: Vec::new(),
            rung,
            storage_root: root.to_path_buf(),
            index_path: Some(index.clone()),
            journal_path: None,
            display_name: None,
            render_cap: None,
            op: None,
            event: None,
            images: Vec::new(),
            screens_dir: None,
        };
        let answer = crate::question_intake::run_intake(&request, &home);
        assert_eq!(answer.exit_code, 0, "{:?}", answer.lines);
        answer
    };
    let led = json!({"level": "lead", "holder_session": "s-1", "beat_secs": 3300});
    assert_eq!(file("led", Some("n-1"), Some(led.clone())).rung, Some(led));
    // A help from a session with no node is held by a lead all the same.
    let waiting = file("waiting", Some("n-1"), None).qid.unwrap();
    let nodeless = file("nodeless", None, None).qid.unwrap();
    assert_eq!(blockers_with_no_lead(&index), 2);
    let mut wakes: Vec<(String, String)> = Vec::new();
    for _ in 0..2 {
        climb_unanswered_with(
            &home,
            now.timestamp(),
            &|| {
                let mut w = three_levels(&[("proj-a", 1, "s-1")]);
                w.beats.insert("proj-a".into(), Some(w.now));
                Some(w)
            },
            &mut |session, note| wakes.push((session.to_string(), note.to_string())),
        );
    }
    let woken: Vec<&str> = wakes.iter().map(|(session, _)| session.as_str()).collect();
    assert_eq!(woken, ["s-1"], "{wakes:?}");
    assert!(wakes.iter().all(|(_, note)| note.contains("May it merge?")));
    let (asked, _) = crate::question_intake::question_rows(&index);
    let moved = asked
        .get("q-1")
        .and_then(|row| row.pointer("/data"))
        .unwrap();
    assert_eq!(holder(moved), Some("s-1"), "{moved}");
    for qid in [&waiting, &nodeless] {
        let row = asked.get(qid).unwrap();
        let placed = row.pointer("/data").unwrap();
        assert_eq!(holder(placed), Some("s-1"), "{placed}");
        assert!(!envelope_on_board(row), "{row}");
    }
    assert_eq!(blockers_with_no_lead(&index), 0);
}

/// No read of the leads is no proof that there are none, so a machine's
/// blocker is refused and never lands on the user's board.
fn an_unread_registry_places_nothing() {
    let root = crate::paths::DeclaredRoot::declare("question-unread");
    let home = crate::paths::AgentsHome::from_env();
    home.ensure_root().unwrap();
    std::fs::write(home.registry_json(), "{ not json").unwrap();
    let placed = place_class(root.path(), Some("n-1"), Some("s-w"), Some("gate-override"));
    assert!(placed.is_err(), "{placed:?}");
}

/// A merge question goes to a lead: the node's, else the top one, else it
/// waits. Only a lead's own user-only reason sends it to the user.
#[test]
fn a_merge_question_climbs_the_lead_chain_and_never_reaches_the_user() {
    let cwd = Path::new("/a");
    let holder = |route: &MergeRoute| match route {
        MergeRoute::Lead(rung) => rung
            .get("holder_session")
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    };
    // No beat anywhere and no lead on the node: the top lead holds it.
    let w = three_levels(&[("proj-b", 2, "s-b"), ("", 0, "s-top")]);
    let route = merge_route_in(
        &w,
        cwd,
        Some("n-1"),
        Some("s-w"),
        "irreversible",
        &Reach::default(),
        true,
    );
    assert_eq!(holder(&route).as_deref(), Some("s-top"));
    // A chain with nobody live waits.
    let empty = three_levels(&[]);
    let route = merge_route_in(
        &empty,
        cwd,
        Some("n-1"),
        Some("s-w"),
        "",
        &Reach::default(),
        true,
    );
    assert!(matches!(route, MergeRoute::Lead(_)));
    assert_eq!(holder(&route), None);
    // The top lead runs its own merge, and asks the user only for a refusal.
    let top = three_levels(&[("", 0, "s-top")]);
    assert_eq!(
        merge_route_in(
            &top,
            cwd,
            Some("n-1"),
            Some("s-top"),
            "irreversible",
            &Reach::default(),
            true
        ),
        MergeRoute::Own
    );
    assert_eq!(
        merge_route_in(
            &top,
            cwd,
            Some("n-1"),
            Some("s-top"),
            "outside-reach",
            &Reach::default(),
            true
        ),
        MergeRoute::User
    );
    merge_route_reads_the_auto_merge_switch_and_the_chain();
    // A held merge row is never due for the user's board.
    let data = with(
        held_by("s-top", "", "gate-override"),
        "question",
        json!("Merge PR 5 at 05ea5bc?"),
    );
    // Only the stamp changes the rules: the same text unstamped keeps them.
    assert!(on_board(&data, "2026-01-01T00:00:00Z", i64::MAX / 2));
    let data = with(data, crate::merge_ask::STAMP, json!(true));
    assert!(!needs_user(&data, &Rules::default()));
    assert!(!on_board(&data, "2026-01-01T00:00:00Z", i64::MAX / 2));
}

/// The user keeps the merge question with auto-merge off or unreadable, and on
/// a machine with no lead. Only a lead chain with auto-merge on takes it.
fn merge_route_reads_the_auto_merge_switch_and_the_chain() {
    let root = crate::paths::DeclaredRoot::declare("question-merge-switch");
    let home = crate::paths::AgentsHome::from_env();
    home.ensure_root().unwrap();
    let dir = root.path();
    std::fs::create_dir_all(dir.join(".fno")).unwrap();
    let route = |config: &str| {
        std::fs::write(dir.join(".fno/config.toml"), config).unwrap();
        merge_route(&home, dir, Some("n-1"), Some("s-w"), "", 5)
    };
    let on = "[auto_merge]\nenabled = true\n";
    assert_eq!(route(on), MergeRoute::User, "no lead on this machine");
    let mut lead = crate::state::RegistryEntry::default();
    lead.name = "lead-s-1".into();
    lead.harness_session_id = Some("s-1".into());
    lead.status = crate::AgentStatus::Live;
    lead.role_scope = Some("proj-a".into());
    lead.role_level = Some(1);
    let mut registry = crate::state::Registry::default();
    registry.entries.push(lead);
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    assert_ne!(route(on), MergeRoute::User);
    assert_eq!(route("[auto_merge]\nenabled = false\n"), MergeRoute::User);
    assert_eq!(route("[auto_merge\n"), MergeRoute::User, "unreadable");
    for word in ["direct", "triage"] {
        let off = format!("{on}[questions]\nroute = \"{word}\"\n");
        assert_eq!(route(&off), MergeRoute::User, "ladder off: {word}");
    }
    // A hold the user set is theirs to lift; a team's is not.
    let graph = dir.join("graph.json");
    let held = |id: &str, set_by: &str| {
        json!({"id": id, "title": "t", "status": "in_progress", "dispatch_hold": {
            "reason": "r", "release_when": "w", "set_by": set_by, "review_on": "2099-01-01"}})
    };
    crate::graph_store::seed_rows(&graph, &[held("t-0001", "user"), held("t-0002", "team")])
        .unwrap();
    assert!(users_hold(dir, Some("t-0001"), 5, &graph));
    assert!(!users_hold(dir, Some("t-0002"), 5, &graph));

    // Another machine's row counts only with no holder: its lead is not ours
    // to judge.
    let index = crate::provider_cap::questions_path(&home);
    for (qid, holder) in [("q-held", json!("s-far")), ("q-unheld", Value::Null)] {
        let row = json!({"ts": "2026-12-30T00:00:00Z", "type": "operator_question",
            "source": "target", "data": {"question_id": qid, "question": "Merge PR 5?",
                "origin_machine": "another-machine", "team_merge": true,
                "rung": {"level": "lead", "holder_session": holder}}});
        crate::provider_cap::append_questions_row(&index, &row).unwrap();
    }
    assert_eq!(
        merge_asks_with_no_lead(&index),
        vec![crate::numbers::display("q-unheld")]
    );
}

fn far(scope: &str, level: u8, session: &str) -> crate::remote_leads::RemoteLead {
    crate::remote_leads::RemoteLead {
        team: Team {
            scope: scope.to_string(),
            level,
            holder: format!("lead-{session}"),
            holder_session: Some(session.to_string()),
        },
        machine: "another-machine".to_string(),
    }
}

/// The lead who started the asker is asked first, on any machine; then the
/// node's lead on any machine; then the ladder as before.
#[test]
#[allow(clippy::indexing_slicing)]
fn the_first_rung_is_the_parent_lead_then_the_node_lead_on_any_machine() {
    let cwd = Path::new("/a");
    let w = three_levels(&[("x-epic", 2, "s-local"), ("proj-b", 2, "s-b")]);
    let empty = three_levels(&[]);
    let wide = three_levels(&[("proj-b", 1, "s-b"), ("proj-a,proj-b", 0, "s-local")]);
    let reach = |parent: Option<&str>, remote| Reach {
        parent: parent.map(str::to_string),
        remote,
    };
    let placed = |w: &World, r: &Reach| {
        let rung = place_in(w, cwd, Some("n-1"), Some("s-w"), None, r)?;
        Some((
            rung["holder_session"].as_str()?.to_string(),
            rung["machine"].as_str().map(str::to_string),
        ))
    };
    let here = |s: &str| Some((s.to_string(), None));
    let there = |s: &str| Some((s.to_string(), Some("another-machine".to_string())));
    let cases = [
        (
            "a local parent before the node lead",
            &w,
            reach(Some("s-b"), vec![]),
            here("s-b"),
        ),
        (
            "a remote parent",
            &w,
            reach(Some("s-far"), vec![far("proj-z", 2, "s-far")]),
            there("s-far"),
        ),
        (
            "a parent with no role anywhere",
            &w,
            reach(Some("s-gone"), vec![]),
            here("s-local"),
        ),
        (
            "no parent, a deeper remote node lead",
            &wide,
            reach(None, vec![far("x-epic", 2, "s-far")]),
            there("s-far"),
        ),
        (
            "no parent, no remote node lead",
            &w,
            reach(None, vec![far("proj-b", 2, "s-far")]),
            here("s-local"),
        ),
        (
            "no local lead, a remote parent",
            &empty,
            reach(Some("s-far"), vec![far("proj-z", 2, "s-far")]),
            there("s-far"),
        ),
    ];
    for (name, world, r, want) in cases {
        assert_eq!(placed(world, &r), want, "{name}");
    }
    // A merge question takes the remote parent with no lead chain here, and
    // stays the user's when nothing is reachable.
    let r = reach(Some("s-far"), vec![far("proj-z", 2, "s-far")]);
    let route = merge_route_in(&empty, cwd, Some("n-1"), Some("s-w"), "", &r, false);
    assert!(matches!(route, MergeRoute::Lead(rung) if rung_elsewhere(&rung)));
    let route = merge_route_in(
        &empty,
        cwd,
        Some("n-1"),
        Some("s-w"),
        "",
        &Reach::default(),
        false,
    );
    assert_eq!(route, MergeRoute::User);
}

/// A machine gives its merge questions back to the user only a whole day
/// after the last sign of its last lead.
#[test]
fn a_lead_chain_is_gone_only_after_a_day_of_silence() {
    let _root = crate::paths::DeclaredRoot::declare("question-lead-gone");
    let home = crate::paths::AgentsHome::from_env();
    home.ensure_root().unwrap();
    let now = chrono::Utc::now().timestamp();
    for (hours, gone) in [(23, false), (25, true)] {
        let mut lead = crate::state::RegistryEntry::default();
        lead.name = "lead-s-1".into();
        lead.harness_session_id = Some("s-1".into());
        lead.status = crate::AgentStatus::Exited;
        lead.role_scope = Some("proj-a".into());
        lead.created_at = crate::provider_cap::epoch_to_rfc3339(now - hours * 3600);
        let mut registry = crate::state::Registry::default();
        registry.entries.push(lead);
        crate::registry_store::seed_raw(
            &home.registry_json(),
            serde_json::to_vec(&registry).unwrap(),
        );
        assert_eq!(lead_gone_for_a_day(&home, now), gone, "{hours} h");
    }

    // A row on another machine's lead stays through a bus that does not
    // read, for a day after its last move.
    for (machine, hours, stays) in [
        ("another-machine", 1, true),
        ("another-machine", 25, false),
        (crate::claims::machine_id().as_str(), 1, false),
    ] {
        let data = serde_json::json!({
            "ts": crate::provider_cap::epoch_to_rfc3339(now - hours * 3600),
            "rung": {"level": "lead", "holder_session": "s-far", "machine": machine},
        });
        assert_eq!(held_far(&home, &data, now), stays, "{machine} {hours} h");
    }
}

/// A ruling the asking machine has not closed within a check-in reaches its
/// lead once.
#[test]
fn an_unanswered_ruling_is_told_once() {
    let _root = crate::paths::DeclaredRoot::declare("question-ruling-reminder");
    let home = crate::paths::AgentsHome::from_env();
    home.ensure_root().unwrap();
    let relay = crate::question_bus::Relay::Withdraw {
        reason: "ruled by lead: yes".into(),
        expired: false,
        by_session: Some("s-lead".into()),
        duplicate_of: None,
        ruling: Some("digest".into()),
    };
    assert!(crate::attention_arm::append_relay_row(&home, "q-9@hostb", &relay).unwrap());
    let now = chrono::Utc::now().timestamp();
    let mut told: Vec<String> = Vec::new();
    for at in [now, now + 86_400, now + 90_000] {
        climb_unanswered_with(&home, at, &|| None, &mut |sid, _| {
            told.push(sid.to_string())
        });
    }
    assert_eq!(told, vec!["s-lead".to_string()]);
}
