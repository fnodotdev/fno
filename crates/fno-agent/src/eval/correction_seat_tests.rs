use super::*;

const NOW: &str = "2026-11-02T00:00:00Z";

fn seat(session: &str, skills: &[&str], roster: &Roster) -> (Option<String>, String) {
    let skills: Vec<String> = skills.iter().map(|s| s.to_string()).collect();
    let reading = seat_reading(session, &skills, roster, NOW, false);
    (reading.value, reading.basis)
}

#[test]
fn a_lead_fact_outranks_a_worker_fact_and_a_bare_session_reads_unmeasured() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    for (id, line) in [
        (
            "v1",
            json!({"ts": NOW, "type": "agent_role_vacated", "source": "agents",
                "data": {"holder_session": "was-lead", "level": 2, "scope": "x", "cause": "done"}}),
        ),
        (
            "v2",
            json!({"ts": NOW, "type": "agent_role_vacated", "source": "agents",
                "data": {"holder_session": "was-head", "level": 1, "scope": "y", "cause": "done"}}),
        ),
    ] {
        append_envelope(&journal, &line.to_string(), Some(id)).unwrap();
    }
    let mut roster = Roster::default();
    roster.note_vacated(&journal).unwrap();
    roster.note_registry_row("holds", &json!({"role_level": 0}));
    roster.note_registry_row("no-role", &json!({"role_level": null}));
    roster.note_node(&json!({"sessions": [
        {"phase": "execute", "session_id": "was-lead"},
        {"phase": "execute", "session_id": "holds"},
        {"phase": "ship", "session_id": "builder"},
        {"phase": "think", "session_id": "filer"},
    ]}));

    let lead = |v: &str| Some(v.to_string());
    assert_eq!(
        seat("holds", &[], &roster),
        (lead("lead:L0"), "registry".to_string())
    );
    assert_eq!(
        seat("was-lead", &[], &roster),
        (lead("lead:L2"), "role_vacated".to_string())
    );
    assert_eq!(seat("was-head", &[], &roster).0, lead("lead:L1"));
    assert_eq!(
        seat("builder", &["fno:lead"], &roster),
        (lead("lead"), "skill".to_string()),
        "a lead skill outranks a node row"
    );
    assert_eq!(
        seat("builder", &[], &roster),
        (lead("worker"), "roster".to_string())
    );
    assert_eq!(
        seat("other", &["fno:target"], &roster),
        (lead("worker"), "skill".to_string())
    );
    assert_eq!(seat("filer", &[], &roster).0, None, "think is not work");
    assert_eq!(seat("no-role", &[], &roster).0, None);
    let sub = seat_reading("holds", &[], &roster, NOW, true);
    assert_eq!(
        (sub.value.as_deref(), sub.basis.as_str()),
        (Some("subagent"), "path"),
        "a subagent path outranks every roster fact"
    );
}
