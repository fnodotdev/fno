use super::*;
use serde_json::Value as V;

fn entry(overrides: V) -> RegistryEntry {
    let mut base = json!({
        "name": "a",
        "provider": "claude",
        "cwd": "/tmp",
        "created_at": "2026-01-01T00:00:00Z",
        "status": "live",
    });
    if let (Value::Object(b), Value::Object(o)) = (&mut base, overrides) {
        b.extend(o);
    }
    serde_json::from_value(base).expect("fixture deserializes")
}

fn probe(state: &str, age: f64) -> Option<TruthProbe> {
    Some(TruthProbe {
        state: state.into(),
        reachability: Some("reachable".into()),
        basis: Some("transcript".into()),
        last_activity_age_s: Some(age),
        last_activity_basis: Some("mtime".into()),
        last_event_at: Some(
            (chrono::Utc::now() - chrono::Duration::seconds(age as i64))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        ),
        last_message: None,
        observed_model: Value::Null,
        provider_refusal: None,
        harness_title: None,
    })
}

fn fixture_home(rows: Vec<RegistryEntry>) -> (tempfile::TempDir, AgentsHome) {
    let dir = tempfile::tempdir().expect("tmpdir");
    let home = AgentsHome::at(dir.path());
    state::update_registry(&home.registry_json(), |registry| {
        registry.entries.extend(rows);
    })
    .expect("registry fixture writes");
    (dir, home)
}

const NONE: Option<String> = None;

#[test]
fn verdict_ladder_and_absent() {
    // The door owns every verdict; this command only words it. A reaped pid
    // finishes the row even with a fresh transcript; evidence-free reads
    // unknown, never dead; a handle nothing answers for is its own word.
    let gone = crate::row_verdict::reaped_pid();
    let (d1, home) = fixture_home(vec![entry(
        json!({"name": "dead-row", "pid": gone, "pid_start_time": 1}),
    )]);
    let _ = d1;
    assert_eq!(
        run_measured(
            &["dead-row".into()],
            &home,
            |_| probe("working", 5.0),
            &NONE,
            &NONE
        ),
        1,
        "a reaped pid finishes the row even with a fresh transcript"
    );
    let row = entry(json!({
        "name": "dark-row",
        "harness": "claude",
        "harness_session_id": "sess-dark",
    }));
    let (d2, home) = fixture_home(vec![row]);
    let _ = d2;
    assert_eq!(
        run_measured(&["dark-row".into()], &home, |_| None, &NONE, &NONE),
        2,
        "evidence-free reads unknown, never dead"
    );
    assert_eq!(
        run_measured(&["ghost".into()], &home, |_| None, &NONE, &NONE),
        ABSENT_EXIT,
        "absent is its own word, never collapsed into dead"
    );
}

#[test]
fn live_control_and_census_shape() {
    let row = entry(json!({
        "name": "me",
        "pid": std::process::id(),
        "pid_start_time": crate::daemon::process_start_time(std::process::id()).unwrap_or(0),
        "transcript_path": "/tmp/t.jsonl",
    }));
    let (d, home) = fixture_home(vec![row]);
    let _ = d;
    let code = run_measured(
        &["me".into()],
        &home,
        |_| probe("working", 3.0),
        &Some("me".to_string()),
        &NONE,
    );
    assert_eq!(code, 0, "a live pid with a working transcript is live");
    let reg = state::load_registry(&home.registry_json()).expect("registry reads");
    let me = self_row(&reg.entries, &Some("me".to_string()), &NONE);
    assert!(me.is_some_and(|r| r.name == "me"));
    assert!(self_row(&reg.entries, &NONE, &NONE).is_none());
    let answer = answer_row(
        "me",
        me,
        probe("working", 7.0).as_ref(),
        me.is_some(),
        false,
    );
    let fields = [
        "handle",
        "name",
        "transcript_path",
        "transcript_age_s",
        "transcript_age_basis",
        "pid",
        "pid_alive",
        "registry_status",
        "verdict",
        "verdict_basis",
        "state",
        "reachability",
        "control",
    ];
    for field in fields {
        assert!(answer.get(field).is_some(), "missing field {field}");
    }
    let age = answer.get("transcript_age_s").and_then(Value::as_f64);
    assert!(
        age.is_some_and(|a| (6.0..10.0).contains(&a)),
        "real age off the stamp: {age:?}"
    );
    assert_eq!(answer.get("pid_alive"), Some(&json!(true)));
}
