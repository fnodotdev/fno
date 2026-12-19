use super::*;
use crate::owner_ladder::BEAT_GRACE_SECS;
use serde_json::json;

const PARKED: i64 = 1_000_000_000;
const MINUTE: i64 = 60_000;
const BEAT: i64 = 3_300;

fn facts() -> Facts {
    Facts {
        over: None,
        host: HostFacts {
            started_ms: None,
            turn: Some((false, PARKED + 1)),
        },
        wakes: Vec::new(),
        raised: false,
        holder: HolderBeat::Live(None),
        interval: BEAT,
        asked_by_itself: false,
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
        ..question.clone()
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
            "a turn after the answer needs no wake",
            &question,
            Facts {
                host: HostFacts {
                    started_ms: None,
                    turn: Some((true, at(12))),
                },
                ..answered()
            },
            at(13),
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
            "two silent beats raise",
            &lead,
            facts(),
            beats(2),
            Step::Raise,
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
    let mut entry = crate::state::RegistryEntry::default();
    entry.name = "t-worker".into();
    entry.harness = Some("claude".into());
    entry.harness_session_id = Some("s-worker".into());
    let mut registry = crate::state::Registry::default();
    registry.entries.push(entry);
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
    // Parked for more than a day, the window the watch readers stop at.
    stage(
        &global,
        json!({"ts": at(30), "type": GATE_EVENT, "source": "hook", "data": {
            "session_id": "run-1", "harness_session_id": "s-worker", "gate": "person_park",
            "held": ["D3990"], "node": "x-1", "pr": 428, "branch": "feature/x",
            "cwd": td.path(), "lead_session": null}}),
    );
    let questions = crate::provider_cap::questions_path(&home);
    stage(
        &questions,
        json!({"ts": at(31), "type": "operator_question", "source": "target", "data": {
            "question_id": "D3990", "session_id": "s-lead", "question": "Approve?",
            "node": "x-1", "blocks": []}}),
    );
    let mut mails: Vec<(String, String)> = Vec::new();
    let mut runner = |argv: &[String], _: &str| {
        mails.push((argv[8].clone(), argv[9].clone()));
        (0, "msg-1 accepted-new-turn".to_string(), String::new())
    };
    let now_ms = now.timestamp_millis() + 1_000;
    run_pass_with(&home, now_ms, &mut runner).unwrap();
    assert_eq!(current_parks(&home, now_ms).unwrap().len(), 1);
    stage(
        &questions,
        json!({"ts": at(1), "type": CLOSED_EVENT, "source": "target", "data": {
            "question_id": "D3990", "answer": "Approve, merge and deploy.",
            "closed_by": "s-lead"}}),
    );
    run_pass_with(&home, now_ms, &mut runner).unwrap();
    run_pass_with(&home, now_ms, &mut runner).unwrap();
    assert_eq!(mails.len(), 1, "one wake for one answer: {mails:?}");
    assert_eq!(mails[0].0, "s-worker");
    assert!(mails[0].1.contains("Approve, merge and deploy."));
    // The session's next stop ends the park.
    stage(
        &global,
        json!({"ts": at(0), "type": "loop_check", "source": "hook", "data": {
            "session_id": "run-1", "intent": "none"}}),
    );
    assert!(current_parks(&home, now_ms).unwrap().is_empty());
    a_park_wakes_on_its_answer_and_climbs_after_two_silent_beats();
}
