use super::*;
use serde_json::json;

const NOW: i64 = 1_798_800_000;

fn stamp(epoch: i64) -> String {
    chrono::DateTime::from_timestamp(epoch, 0)
        .unwrap()
        .to_rfc3339()
}

fn sample(signal_age: i64) -> Sample {
    Sample {
        sampled_at: NOW,
        signal_at: Some(NOW - signal_age),
        basis: "typed in winter".to_string(),
        ..Sample::default()
    }
}

#[test]
fn a_lead_turn_counts_and_an_unwitnessed_turn_in_another_chat_does_not() {
    let dir = std::env::temp_dir().join(format!("user-presence-measure-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let proj = dir.join("projects").join("-Users-me-repo");
    std::fs::create_dir_all(&proj).unwrap();
    let chats = [
        ("0a1b2c3d-1111-2222-3333-444455556601", "winter", 600),
        ("0a1b2c3d-1111-2222-3333-444455556602", "resumed", 60),
    ];
    for (sid, _, age) in chats {
        let row = json!({"type": "user", "timestamp": stamp(NOW - age),
                         "message": {"role": "user", "content": "status?"}});
        std::fs::write(proj.join(format!("{sid}.jsonl")), row.to_string() + "\n").unwrap();
    }
    let registry = vec![
        json!({"harness": "claude", "harness_session_id": chats[0].0, "name": chats[0].1,
               "cwd": "/Users/me/repo", "role_scope": "x-a1b2"}),
        json!({"harness": "claude", "harness_session_id": chats[1].0, "name": chats[1].1,
               "cwd": "/Users/me/repo", "origin": "adopted"}),
    ];
    let inputs = YouInputs {
        registry: &registry,
        projects_dir: dir.join("projects"),
        home_root: dir.join("home"),
        cache_path: dir.join("you-cache.json"),
        capture_dir: dir.join("capture"),
    };
    let measured = measure(&inputs, "", &dir.join("events.jsonl"), NOW);
    assert_eq!(measured.uncounted_at, Some(NOW - 60));
    assert_eq!(
        decide(NOW, &Ok(measured), None, None, false),
        Presence::Here {
            age_s: 600,
            basis: "typed in winter".to_string()
        }
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_ruling_or_delegation_is_no_answer_and_absence_stays_out_of_working_hours() {
    let row = |data: Value| json!({"ts": stamp(NOW), "type": "attention_answer", "data": data});
    let answers = [
        row(json!({"superseded": true, "answered_at": stamp(NOW - 30)})),
        row(json!({"delegate": true, "answered_at": stamp(NOW - 20)})),
    ]
    .map(|r| r.to_string())
    .join("\n");
    assert_eq!(newest_answer(&answers), None);
    let own = row(json!({"answered_at": stamp(NOW - 10)})).to_string();
    assert_eq!(newest_answer(&own), Some(NOW - 10));
    assert!(decide(NOW, &Ok(sample(7200)), None, None, false).is_away());
    assert!(!crate::agents_config::UserHours::default().away(NOW));
}

#[test]
fn an_unreadable_source_or_an_old_sample_reads_unknown() {
    let failed = Sample {
        failed: Some("the agent registry".to_string()),
        ..sample(7200)
    };
    let old = Sample {
        sampled_at: NOW - 360,
        ..sample(7200)
    };
    let unlogged = Sample {
        missing_logs: 1,
        ..sample(7200)
    };
    for bad in [failed, old, unlogged] {
        let got = decide(NOW, &Ok(bad), None, None, false);
        assert!(matches!(got, Presence::Unknown { .. }), "{got:?}");
    }
}

#[test]
fn peers_carry_presence_and_the_newest_word_wins() {
    let peer = |seen_age: i64, set_age: Option<i64>| Peers {
        exchanged_at: NOW,
        rows: vec![PeerRow {
            host: "winter".to_string(),
            basis: "board answer".to_string(),
            seen_at: Some(NOW - seen_age),
            set_at: set_age.map(|a| NOW - a),
            back: set_age.is_some(),
            ..PeerRow::default()
        }],
    };
    let local = Ok(sample(36_000));
    assert_eq!(
        decide(NOW, &local, None, Some(&peer(300, None)), true),
        Presence::Here {
            age_s: 300,
            basis: "board answer on winter".to_string()
        }
    );
    let stale = Peers {
        exchanged_at: NOW - 600,
        ..peer(36_000, None)
    };
    let got = decide(NOW, &local, None, Some(&stale), true);
    assert!(
        matches!(&got, Presence::Unknown { why } if why.contains("store")),
        "{got:?}"
    );
    // `back` on the peer is newer than `away` here.
    let away = Word {
        set_at: NOW - 900,
        until: Some(NOW + 3600),
    };
    let got = decide(NOW, &local, Some(away), Some(&peer(36_000, Some(60))), true);
    assert!(matches!(got, Presence::Here { .. }), "{got:?}");
}

#[test]
fn a_return_is_carried_through_unknown() {
    let gone = decide(NOW, &Ok(sample(7200)), None, None, false);
    let first = carry(None, sample(7200), None, &gone);
    assert_eq!(first.away_since, Some(NOW - 7200));
    let unknown = Presence::Unknown { why: String::new() };
    let second = carry(Some(&first), Sample::default(), None, &unknown);
    assert_eq!(second.away_since, first.away_since);
    let here = decide(NOW, &Ok(sample(5)), None, None, false);
    let third = carry(Some(&second), sample(5), None, &here);
    assert_eq!(third.away_since, None);
    assert_eq!(third.returned.map(|r| r.away_since), first.away_since);
}

#[test]
fn a_notice_is_held_only_while_away() {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path());
    // No sample reads unknown, which notifies as usual.
    assert_eq!(held(&home), None);
    let until = crate::provider_cap::now_epoch_secs() + 3600;
    std::fs::write(
        dir.path().join("user-away.json"),
        json!({"until_epoch": until, "set_epoch": until - 3600}).to_string(),
    )
    .unwrap();
    let line = held(&home).expect("away by command");
    assert!(line.contains("do not ask again"), "{line}");
}

#[test]
fn the_return_count_covers_only_the_absence() {
    let ask = |id: &str, age: i64| {
        let row = json!({"ts": stamp(NOW - age), "type": "operator_question", "source": "t",
            "data": {"question_id": id, "question": "Which?", "session_id": "s1", "cwd": "/r/fno"}});
        row.to_string()
    };
    let raw = [
        ask("q-1", 100),
        ask("q-2", 200),
        ask("q-3", 300),
        ask("q-4", 9000),
    ]
    .join("\n");
    let items = crate::attention::project(&raw, &[], "", 0);
    let back = Return {
        away_since: NOW - 3600,
        returned_at: NOW,
    };
    assert_eq!(waited(&items, back), 3);
}

#[test]
fn each_state_has_its_line() {
    let here = decide(NOW, &Ok(sample(240)), None, None, false);
    assert_eq!(
        line(&here, NOW),
        "user: here, last seen 4m ago (typed in winter)"
    );
    let away = decide(NOW, &Ok(sample(54_000)), None, None, false);
    assert!(line(&away, NOW).starts_with("user: away, last seen 15h ago (typed in winter)."));
    let until = Word {
        set_at: NOW,
        until: Some(NOW + 60),
    };
    let set = decide(NOW, &Ok(sample(240)), Some(until), None, false);
    assert!(line(&set, NOW).ends_with("(set by command)"));
    let unknown = decide(NOW, &Err(Unread("missing".to_string())), None, None, false);
    assert!(line(&unknown, NOW).ends_with("Notices go out as usual."));
}

#[test]
fn a_scheduled_prompt_is_no_return_and_the_span_ends_at_the_return() {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path());
    let now = crate::provider_cap::now_epoch_secs();
    let sid = "0a1b2c3d-1111-2222-3333-444455556603";
    let away = Sample {
        sampled_at: now,
        away_since: Some(now - 7200),
        ..Sample::default()
    };
    store(&sample_path(&home), &away);
    // A timer submits a prompt: no witnessed Enter, so nothing is spent.
    assert_eq!(absence_ended(&home, sid, now), None);
    let submit = json!({"ts": stamp(now), "type": "operator_submit", "source": "daemon",
        "data": {"mux_session": "main", "pane": 7, "via": "pane",
            "submit_ms": now * 1000, "resolution": "ok", "harness_session": sid}});
    crate::event_store::append_envelope(&home.events_jsonl(), &submit.to_string(), None).unwrap();
    assert_eq!(absence_ended(&home, sid, now), Some((now - 7200, 7200)));
    let back = Sample {
        away_since: None,
        signal_session: sid.to_string(),
        returned: Some(Return {
            away_since: now - 9000,
            returned_at: now - 1800,
        }),
        ..away
    };
    store(&sample_path(&home), &back);
    assert_eq!(absence_ended(&home, sid, now), Some((now - 9000, 7200)));
}
