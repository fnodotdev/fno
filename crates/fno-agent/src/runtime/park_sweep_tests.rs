use super::*;
use crate::owner_ladder::BEAT_GRACE_SECS;
use serde_json::json;

const PARKED: i64 = 1_000_000_000;
const MINUTE: i64 = 60_000;
const BEAT: i64 = 3_300;

fn facts() -> Facts {
    Facts {
        successor: None,
        lead_mailed: false,
        over: None,
        host: HostFacts {
            turn: Some((false, PARKED + 1)),
            ..Default::default()
        },
        wakes: Vec::new(),
        raised: false,
        told: false,
        holder: HolderBeat::Live(None),
        interval: BEAT,
        asked_by_itself: false,
        user: UserAsk::Never,
    }
}

fn a_park_wakes_on_its_answer_and_climbs_after_two_silent_beats() {
    let question = Park {
        on: "D1".into(),
        node: "x-1".into(),
        ts_ms: PARKED,
        ..Default::default()
    };
    let lead = Park {
        on: "lead".into(),
        lead_session: Some("s-lead".into()),
        ..question.clone()
    };
    let freeze = Park {
        on: "freeze".into(),
        ..lead.clone()
    };
    let nodeless = Park {
        node: String::new(),
        ..lead.clone()
    };
    let over = Over {
        text: "answered".into(),
        at_ms: Some(PARKED + 10 * MINUTE),
    };
    let wake = || Step::Wake("answered".into());
    let answered = || Facts {
        over: Some(over.clone()),
        ..facts()
    };
    let at = |minutes: i64| PARKED + minutes * MINUTE;
    let beats = |n: i64| PARKED + (n * BEAT + BEAT_GRACE_SECS) * 1000;
    let cases = [
        (
            "an open question holds for days",
            &question,
            facts(),
            at(60 * 72),
            Step::Hold,
        ),
        ("the answer wakes it", &question, answered(), at(11), wake()),
        (
            "its own ask was mailed the answer first",
            &question,
            Facts {
                asked_by_itself: true,
                ..answered()
            },
            at(11),
            Step::Hold,
        ),
        (
            "a lost wake is sent again",
            &question,
            Facts {
                wakes: vec![at(11)],
                ..answered()
            },
            at(16),
            wake(),
        ),
        (
            "three lost wakes are raised",
            &question,
            Facts {
                wakes: vec![at(11), at(16), at(21)],
                ..answered()
            },
            at(26),
            Step::Unanswered,
        ),
        (
            "one silent beat holds",
            &lead,
            facts(),
            beats(1),
            Step::Hold,
        ),
        (
            "two silent beats of a live lead tell it and raise no row",
            &lead,
            facts(),
            beats(2),
            Step::Tell,
        ),
        (
            "a live lead is told once",
            &lead,
            Facts {
                told: true,
                ..facts()
            },
            beats(9),
            Step::Hold,
        ),
        (
            "a told lead that is gone hands the park on",
            &lead,
            Facts {
                told: true,
                holder: HolderBeat::Gone,
                ..facts()
            },
            beats(9),
            Step::Raise,
        ),
        (
            "a freeze is the user's to lift, so a live lead does not hold it back",
            &freeze,
            facts(),
            beats(2),
            Step::Raise,
        ),
        (
            "a freeze with no lead on record waits both beats too",
            &freeze,
            Facts {
                holder: HolderBeat::Gone,
                ..facts()
            },
            beats(1),
            Step::Hold,
        ),
        (
            "a park with no node has no lead to raise to",
            &nodeless,
            facts(),
            beats(9),
            Step::Hold,
        ),
        (
            "a gone lead has missed them already",
            &lead,
            Facts {
                holder: HolderBeat::Gone,
                ..facts()
            },
            beats(0),
            Step::Raise,
        ),
        (
            "a question the user has open is the wait, and no lead can end it",
            &lead,
            Facts {
                user: UserAsk::Open,
                ..facts()
            },
            beats(9),
            Step::Hold,
        ),
        (
            "a lead gets two beats to act on the user's answer",
            &lead,
            Facts {
                user: UserAsk::Closed(beats(9)),
                ..facts()
            },
            beats(10),
            Step::Hold,
        ),
        (
            "an answer the lead let two beats pass on reaches it",
            &lead,
            Facts {
                user: UserAsk::Closed(beats(9)),
                ..facts()
            },
            beats(12),
            Step::Tell,
        ),
        (
            "one park raises once",
            &lead,
            Facts {
                raised: true,
                ..facts()
            },
            beats(9),
            Step::Hold,
        ),
    ];
    for (why, park, facts, now, want) in cases {
        assert_eq!(step(park, &facts, now), want, "{why}");
    }
}

#[test]
#[allow(clippy::indexing_slicing)]
fn replay_the_answer_to_another_sessions_question_wakes_the_parked_worker() {
    use std::io::Write;
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let claims_root = td.path().join("claims-root");
    std::fs::create_dir_all(&claims_root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &claims_root);
    let home = AgentsHome::at(td.path().join("agents"));
    home.ensure_root().unwrap();
    let mut registry = crate::state::Registry::default();
    for sid in ["s-worker", "s-finished"] {
        let mut entry = crate::state::RegistryEntry::default();
        entry.name = format!("t-{sid}");
        entry.harness = Some("claude".into());
        entry.harness_session_id = Some(sid.into());
        registry.entries.push(entry);
    }
    // The worker parked, then resumed under a new id, and its claim moved too.
    assert!(registry
        .entries
        .iter_mut()
        .any(|row| row.apply_succession("s-worker", "s-resumed")));
    let claim = crate::claims::AcquireOpts {
        ttl_ms: Some(2 * 60 * MINUTE),
        identity: Some(("s-resumed".into(), "claude".into())),
        ..Default::default()
    };
    let claim = crate::claims::acquire("node:x-1", "target-session:s-resumed", claim);
    assert!(matches!(claim, crate::claims::AcquireOutcome::Acquired(_)));
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let now = chrono::Utc::now();
    let at = |hours: i64| (now - chrono::Duration::hours(hours)).to_rfc3339();
    let stage = |path: &Path, row: serde_json::Value| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{row}").unwrap();
    };
    let global = crate::daemon::global_events_path(&home);
    // The parks' project keeps its graph beside this test, and x-2 is done.
    std::fs::create_dir_all(td.path().join(".fno")).unwrap();
    std::fs::write(
        td.path().join(".fno/config.toml"),
        format!("state_dir = \"{}\"\n", td.path().join("state").display()),
    )
    .unwrap();
    let graph = crate::graph_get::graph_path_for(td.path());
    std::fs::create_dir_all(graph.parent().unwrap()).unwrap();
    crate::graph_store::seed_rows(
        &graph,
        &[
            json!({"id": "x-2", "slug": "shipped", "title": "shipped", "type": "feature",
            "priority": "p2", "status": "done"}),
        ],
    )
    .unwrap();
    // Parked for more than a day, the window the watch readers stop at.
    for (run, sid, node) in [("run-1", "s-worker", "x-1"), ("run-2", "s-finished", "x-2")] {
        stage(
            &global,
            json!({"ts": at(30), "type": GATE_EVENT, "source": "hook", "data": {
                "session_id": run, "harness_session_id": sid, "gate": "person_park",
                "held": ["D3990"], "node": node, "pr": 428, "branch": "feature/x",
                "cwd": td.path(), "lead_session": null}}),
        );
    }
    let questions = crate::provider_cap::questions_path(&home);
    stage(
        &questions,
        json!({"ts": at(31), "type": "operator_question", "source": "target", "data": {
            "question_id": "D3990", "session_id": "s-lead", "question": "Approve?",
            "node": "x-1", "blocks": []}}),
    );
    let mut mails: Vec<(String, String)> = Vec::new();
    let mut runner = |argv: &[String], _: &str| {
        mails.push((argv[7].clone(), argv[8].clone()));
        (0, "msg-1 accepted-new-turn".to_string(), String::new())
    };
    let now_ms = now.timestamp_millis() + 1_000;
    run_pass_with(&home, now_ms, &mut runner).unwrap();
    let parks = current_parks(&home, now_ms).unwrap();
    assert_eq!(parks.len(), 2);
    assert!(
        parks.iter().any(|park| park.is("s-worker")),
        "a park answers to the id its session had before it resumed"
    );
    stage(
        &questions,
        json!({"ts": at(1), "type": CLOSED_EVENT, "source": "target", "data": {
            "question_id": "D3990", "answer": "Approve, merge and deploy.",
            "closed_by": "s-lead"}}),
    );
    run_pass_with(&home, now_ms, &mut runner).unwrap();
    run_pass_with(&home, now_ms, &mut runner).unwrap();
    assert!(crate::gate::loopcheck::node_is_done(td.path(), "x-2"));
    // The session on the done node gets nothing.
    assert_eq!(mails.len(), 1, "one wake for one answer: {mails:?}");
    assert_eq!(mails[0].0, "s-resumed", "the wake follows the resume");
    assert!(mails[0].1.contains("Approve, merge and deploy."));
    // The session's next stop ends the park.
    stage(
        &global,
        json!({"ts": at(0), "type": "loop_check", "source": "hook", "data": {
            "session_id": "run-1", "intent": "none"}}),
    );
    assert!(current_parks(&home, now_ms).unwrap().is_empty());
    a_turn_ends_a_park_a_wake_takes_its_seat_and_a_lost_row_reaches_the_lead();
    a_park_wakes_on_its_answer_and_climbs_after_two_silent_beats();
}

/// Runs under the caller's env lock.
#[allow(clippy::indexing_slicing)]
fn a_turn_ends_a_park_a_wake_takes_its_seat_and_a_lost_row_reaches_the_lead() {
    use std::io::Write;
    let root = crate::paths::DeclaredRoot::declare_held("park-seats");
    let home = AgentsHome::from_env();
    home.ensure_root().unwrap();
    let mut registry = crate::state::Registry::default();
    for sid in [
        "s-worked", "s-codex", "s-woken", "s-frozen", "s-open", "s-copy", "s-asked", "s-told",
        "s-iced", "s-look", "s-held", "s-ruled", "s-team",
    ] {
        let mut entry = crate::state::RegistryEntry::default();
        entry.name = format!("t-{sid}");
        entry.harness = Some("claude".into());
        entry.harness_session_id = Some(sid.into());
        registry.entries.push(entry);
    }
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    // The freeze holds repo o/b. A checkout's own origin never enters it.
    std::fs::write(
        home.root().join("merge-freeze.json"),
        json!({"version": 2, "subject": "rc", "set_by": "t", "repo": "o/b",
            "pin": {"sha": "abc123", "prs": []}})
        .to_string(),
    )
    .unwrap();
    let now = chrono::Utc::now();
    let at = |minutes: i64| (now - chrono::Duration::minutes(minutes)).to_rfc3339();
    let stage = |path: &Path, row: serde_json::Value| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{row}").unwrap();
    };
    let global = crate::daemon::global_events_path(&home);
    let gone = root.path().join("removed-worktree");
    let park = |sid: &str, on: &str, node: &str, repo: &str| {
        json!({"ts": at(60), "type": GATE_EVENT, "source": "hook", "data": {
            "session_id": format!("run-{sid}"), "harness_session_id": sid,
            "gate": "person_park", "held": [on], "node": node, "pr": 5, "repo": repo,
            "branch": "", "cwd": gone, "lead_session": null}})
    };
    stage(&global, park("s-worked", "q-1", "", "o/a"));
    stage(&global, park("s-woken", "q-1", "", "o/a"));
    stage(&global, park("s-frozen", "freeze", "", "o/b"));
    stage(&global, park("s-open", "freeze", "", "o/a"));
    stage(&global, park("s-lost", "q-1", "x-lost", "o/a"));
    stage(&global, park("s-codex", "q-1", "", "o/a"));
    stage(&global, park("s-copy", "q-2", "", "o/a"));
    stage(&global, park("s-asked", "q-1", "", "o/a"));
    stage(&global, park("s-told", "lead", "", "o/a"));
    let index = crate::provider_cap::questions_path(&home);
    let asked = |id: &str| {
        json!({"ts": at(90), "type": "operator_question", "source": "target", "data": {
            "question_id": id, "session_id": "s-lead", "question": "Approve?", "blocks": []}})
    };
    let close = |id: &str, data: serde_json::Value| {
        let mut row = json!({"ts": at(5), "type": CLOSED_EVENT, "source": "target", "data": data});
        row["data"]["question_id"] = json!(id);
        row
    };
    for id in ["q-1", "q-2", "q-b1", "q-b2"] {
        stage(&index, asked(id));
    }
    // q-2 closed as a copy of q-1, which is open, so its wait still stands.
    stage(&index, close("q-2", json!({"duplicate_of": "q-1"})));
    stage(&index, close("q-b1", json!({"answer": "resumed"})));
    stage(&index, close("q-b2", json!({"answer": "take x-9 next"})));
    // Its host died inside this turn, so no stop row ever followed. A hook
    // reports a claude turn, and the thread driver reports a codex one.
    let turn = |sid: &str, kind: &str, state: &str, minutes: i64| {
        json!({"ts": at(minutes), "type": kind, "source": "daemon",
            "data": {"session_id": sid, "seq": 1, "state": state, "name": sid}})
    };
    let reports = home.events_jsonl();
    stage(
        &reports,
        turn("s-worked", "inside_leg_report", "working", 30),
    );
    stage(
        &reports,
        turn("s-codex", "codex_thread_inside_leg", "working", 30),
    );
    // The report of the stop itself is no new turn.
    stage(&reports, turn("s-frozen", "inside_leg_report", "done", 59));
    let now_ms = now.timestamp_millis() + 1_000;
    let sids = |parks: Vec<Park>| -> Vec<String> {
        parks.into_iter().map(|park| park.session_id).collect()
    };
    let current = current_parks(&home, now_ms).unwrap();
    let event_of = |sid: &str| {
        let park = current.iter().find(|park| park.session_id == sid);
        park.map(|park| park.event_id.clone()).unwrap()
    };
    let (woken, asked, told) = (event_of("s-woken"), event_of("s-asked"), event_of("s-told"));
    // The card about a freeze says how long it held, and claims no read of a
    // lead: only the user lifts it.
    let frozen = Park {
        node: "x-held".into(),
        ..current
            .iter()
            .find(|park| park.session_id == "s-frozen")
            .cloned()
            .unwrap()
    };
    let mut card = String::new();
    raise_missed_beats(&home, &frozen, &mut |argv, _| {
        let at = argv
            .iter()
            .position(|arg| arg == "--question-file")
            .unwrap();
        card = std::fs::read_to_string(&argv[at + 1]).unwrap();
        (0, "q-aa12".to_string(), String::new())
    })
    .unwrap();
    assert!(card.contains("It has waited 60 min"), "{card}");
    assert!(
        !card.contains("beats") && !card.contains("no lead that is live"),
        "{card}"
    );
    let mut waiting = vec![
        "s-asked", "s-copy", "s-frozen", "s-lost", "s-open", "s-told", "s-woken",
    ];
    assert_eq!(sids(current), waiting);
    // Each of these parks was raised to a lead, who replied to the blocker.
    for (sid, event, blocker) in [("s-asked", asked, "q-b1"), ("s-told", told, "q-b2")] {
        stage(
            &global,
            json!({"ts": at(20), "type": WAKE_EVENT, "source": "daemon", "data": {
                "session_id": sid, "watch_event_id": event, "blocker": "person",
                "question_id": blocker}}),
        );
    }
    stage(
        &global,
        json!({"ts": at(10), "type": WAKE_EVENT, "source": "daemon", "data": {
            "session_id": "s-woken", "watch_event_id": woken, "blocker": "person"}}),
    );
    waiting.retain(|sid| *sid != "s-woken");
    assert_eq!(
        sids(idle_parks(&home, now_ms).unwrap()),
        waiting,
        "a woken session holds its seat before its turn reports in"
    );
    // Cards about the user's holds: a live freeze, one that is over, and a
    // node that no graph answers for.
    let live = "freeze-merge-freeze:o/b@sha:abc123";
    let cards = [
        ("q-c1", live),
        ("q-c2", "freeze-merge-freeze:o/z@sha:abc123"),
        ("q-c3", "hold-x-9-00000000"),
    ];
    for (id, key) in cards {
        let row = json!({"ts": at(90), "type": "operator_question", "source": "target", "data": {
            "question_id": id, "session_id": "s-lead", "question": "Lift it?", "blocks": [],
            "subject": format!("blocker:{key}")}});
        stage(&index, row);
    }
    // Five orders nobody gave. The user has a question open on x-look, holds
    // x-held and froze the PR of x-iced, so no lead is asked about those. A
    // lead's question and another setter's hold keep nobody quiet.
    let graph = crate::graph_get::default_graph_path();
    std::fs::create_dir_all(graph.parent().unwrap()).unwrap();
    let hold = |id: &str, set_by: &str| {
        json!({"id": id, "slug": id, "title": id, "type": "feature", "priority": "p2",
            "status": "in_progress", "dispatch_hold": {"reason": "r", "release_when": "w",
            "set_by": set_by, "review_on": "2099-01-01"}})
    };
    crate::graph_store::seed_rows(&graph, &[hold("x-held", "user"), hold("x-team", "team")])
        .unwrap();
    for (sid, node, repo) in [
        ("s-iced", "x-iced", "o/b"),
        ("s-look", "x-look", "o/a"),
        ("s-held", "x-held", "o/a"),
        ("s-ruled", "x-ruled", "o/a"),
        ("s-team", "x-team", "o/a"),
    ] {
        stage(&global, park(sid, "lead", node, repo));
    }
    // The user's question is older than any window the parks are read in.
    for (id, node, asked, rung) in [
        ("q-look", "x-look", at(40 * 24 * 60), json!(null)),
        (
            "q-ruled",
            "x-ruled",
            at(90),
            json!({"level": "lead", "holder_session": "s-1"}),
        ),
    ] {
        let row = json!({"ts": asked, "type": "operator_question", "source": "target", "data": {
            "question_id": id, "session_id": "s-lead", "question": "Look right?", "node": node,
            "blocks": [], "rung": rung}});
        stage(&index, row);
    }
    let (mut asks, mut mails) = (Vec::new(), Vec::new());
    let mut runner = |argv: &[String], _: &str| {
        let after = |flag: &str| {
            let at = argv.iter().position(|arg| arg == flag)?;
            argv.get(at + 1).cloned()
        };
        if argv.iter().any(|arg| arg == "ask") {
            asks.push(after("--node").unwrap_or_default());
            return (0, "q-aa11".to_string(), String::new());
        }
        mails.extend(argv.get(7).cloned().zip(argv.get(8).cloned()));
        (0, "msg-1 accepted-new-turn".to_string(), String::new())
    };
    run_pass_with(&home, now_ms, &mut runner).unwrap();
    run_pass_with(&home, now_ms, &mut runner).unwrap();
    assert_eq!(asks, ["x-lost", "x-ruled", "x-team"], "each is raised once");
    let open = crate::question_ladder::open_hold_cards(&home);
    let open: Vec<&str> = open.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(open, ["q-c1", "q-c3"], "only a hold that is over closes");
    // Only the repo with no freeze is lifted, and a lead's reply to a blocker
    // ends a wait on a lead, never the open question it was raised about.
    mails.sort();
    let sent: Vec<&str> = mails.iter().map(|(sid, _)| sid.as_str()).collect();
    assert_eq!(sent, ["s-open", "s-told"], "{mails:?}");
    assert!(mails
        .iter()
        .any(|(_, text)| text.contains("take x-9 next") && text.contains("approves nothing")));
    // The twin's answer is the copy's answer.
    stage(&index, close("q-1", json!({"answer": "Use the blue one"})));
    let why = "withdrawn by lead c94993f1: PR 1606 was merged";
    stage(&index, close("q-3", json!({"reason": why})));
    // The 40-day-old question closes now, and its lead's beats count from here.
    stage(&index, close("q-look", json!({"answer": "Looks right"})));
    let records = Records::read(&home, &current_parks(&home, now_ms).unwrap(), now_ms).unwrap();
    let look = records.user_ask("x-look");
    assert!(matches!(look, UserAsk::Closed(_)), "{look:?}");
    let text = records.answered("q-2", "x-1").unwrap().text;
    assert!(
        text.contains("duplicate of") && text.contains("Use the blue one"),
        "{text}"
    );
    // A withdrawal carries the closer's reason to the parked session.
    for over in [records.answered("q-3", "x-1"), records.lead_reply("q-3")] {
        let text = over.unwrap().text;
        assert!(text.contains(why), "{text}");
    }
}

/// A hand-off gives the parks to the successor after its own two beats. A park
/// a live lead has mailed holds, a split scope goes to the part that holds the
/// node, and a park nobody took over is raised.
#[test]
fn park_under_gone_lead_goes_to_successor() {
    use std::io::Write;
    let root = crate::paths::DeclaredRoot::declare("park-successor");
    let _claims =
        crate::claims::EnvVarGuard::set("FNO_CLAIMS_ROOT", &root.path().to_string_lossy());
    let _fno_home = crate::claims::EnvVarGuard::set("FNO_HOME", &root.path().to_string_lossy());
    crate::graph_store::seed_rows(
        &crate::state_layout::graph_anchor(root.path()),
        &[
            json!({"id": "x-a", "type": "epic", "title": "a", "slug": "a", "status": "ready", "priority": "p2"}),
            json!({"id": "x-7", "type": "feature", "title": "c", "parent": "x-a",
                "slug": "c", "status": "ready", "priority": "p2"}),
        ],
    )
    .unwrap();
    let home = AgentsHome::from_env();
    home.ensure_root().unwrap();
    let mut registry = crate::state::Registry::default();
    for sid in [
        "s-w1", "s-w2", "s-w3", "s-w4", "s-mailed", "s-orphan", "s-new", "s-w7", "s-part",
    ] {
        let mut entry = crate::state::RegistryEntry::default();
        entry.name = format!("t-{sid}");
        entry.harness = Some("claude".into());
        entry.harness_session_id = Some(sid.into());
        entry.status = crate::AgentStatus::Live;
        if sid == "s-new" {
            entry.name = "lead-new".into();
            entry.role_scope = Some("fno".into());
            entry.role_level = Some(1);
        }
        if sid == "s-part" {
            entry.role_scope = Some("x-a".into());
            entry.role_level = Some(2);
        }
        registry.entries.push(entry);
    }
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let now = chrono::Utc::now();
    let at = |minutes: i64| (now - chrono::Duration::minutes(minutes)).to_rfc3339();
    let stage = |path: &Path, row: serde_json::Value| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{row}").unwrap();
    };
    let global = crate::daemon::global_events_path(&home);
    for (sid, node, lead) in [
        ("s-w1", "x-1", "s-old"),
        ("s-w2", "x-2", "s-old"),
        ("s-w3", "x-3", "s-old"),
        ("s-w4", "x-4", "s-old"),
        ("s-mailed", "x-5", "s-old"),
        ("s-orphan", "x-6", "s-nobody"),
        ("s-w7", "x-7", "s-split"),
    ] {
        stage(
            &global,
            json!({"ts": at(60), "type": GATE_EVENT, "source": "hook", "data": {
                "session_id": format!("run-{sid}"), "harness_session_id": sid,
                "gate": "person_park", "held": ["lead"], "node": node,
                "cwd": root.path().join("gone"), "lead_session": lead}}),
        );
    }
    stage(
        &home.events_jsonl(),
        json!({"ts": at(1), "type": "agent_role_vacated", "source": "agents", "data": {
            "scope": "fno", "holder_session": "s-old"}}),
    );
    stage(
        &home.events_jsonl(),
        json!({"ts": at(1), "type": "agent_role_vacated", "source": "agents", "data": {
            "scope": "x-a,x-b", "holder_session": "s-split"}}),
    );
    stage(
        &crate::mail_paths::bus_log_path(root.path()),
        json!({"kind": "send", "id": "fmail-aa", "from": "lead-new", "to": "t-s-mailed",
            "ts": at(30), "body": "go"}),
    );
    let (mut asks, mut mails) = (Vec::new(), Vec::new());
    let mut runner = |argv: &[String], _: &str| {
        if argv.iter().any(|arg| arg == "ask") {
            let node = argv.iter().position(|arg| arg == "--node");
            asks.push(node.and_then(|at| argv.get(at + 1).cloned()));
            return (0, "q-aa11".to_string(), String::new());
        }
        mails.extend(argv.get(7).cloned());
        (0, "msg-1 accepted-new-turn".to_string(), String::new())
    };
    let now_ms = now.timestamp_millis() + 1_000;
    run_pass_with(&home, now_ms, &mut runner).unwrap();
    let two_beats =
        2 * crate::lead_verdict_inputs::checkin_interval_secs(&root.path().join("gone"));
    let later = now_ms + (two_beats + BEAT_GRACE_SECS) * 1000;
    run_pass_with(&home, later, &mut runner).unwrap();
    run_pass_with(&home, later, &mut runner).unwrap();
    assert_eq!(asks, [Some("x-6".to_string())]);
    mails.sort();
    assert_eq!(mails, ["s-new", "s-new", "s-new", "s-new", "s-part"]);
}
