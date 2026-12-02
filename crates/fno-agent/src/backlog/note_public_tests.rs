use super::*;
use serde_json::json;

fn free(_: &str) -> Option<String> {
    None
}

fn no_lead(_: &str) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

#[test]
fn a_command_word_before_the_id_is_refused_with_the_right_form() {
    let tail: Vec<String> = ["notify", "x-1", "text"].map(String::from).to_vec();
    let err = parse_public(&tail).err().expect("refused");
    assert!(
        err.contains("first word `notify` is read as the node id"),
        "{err}"
    );
    assert!(err.contains("fno backlog note <id> TEXT"), "{err}");
}

#[test]
fn the_author_is_named_and_never_mailed() {
    let rows = vec![
        json!({"name": "me", "status": "busy", "harness_session_id": "sess-1"}),
        json!({"name": "peer", "status": "busy", "node": "x-1", "harness_session_id": "sess-2"}),
    ];
    let entry = json!({"id": "x-1", "session_id": "sess-1"});
    let found = note_readers(&entry, None, &rows, &free, &no_lead, Some("sess-1"));
    assert_eq!(
        found.author_bound.as_deref(),
        Some("session bound to x-1 (graph session_id)")
    );
    assert_eq!(found.recipients.len(), 1);
    assert_eq!(found.recipients[0].0, "peer");
}

#[test]
fn the_role_walk_stops_at_the_first_scope_with_a_live_role() {
    let entry = json!({"id": "x-1", "parent": "x-e", "project": "fno"});
    let leads = |scope: &str| match scope {
        "x-e" => Ok(vec!["epic-lead".to_string()]),
        _ => Ok(vec!["project-lead".to_string()]),
    };
    let found = note_readers(&entry, None, &[], &free, &leads, None);
    let names: Vec<&str> = found.recipients.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["epic-lead"]);
}
