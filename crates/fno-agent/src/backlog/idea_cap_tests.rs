use super::*;
use serde_json::json;

fn idea(id: &str, project: &str, created_at: &str) -> Value {
    json!({
        "id": id, "slug": id, "title": format!("title {id}"),
        "type": "feature", "status": "idea", "project": project,
        "created_at": created_at
    })
}

fn full_rows() -> Vec<Value> {
    (1..=25)
        .map(|i| {
            idea(
                &format!("x-{i:02}"),
                "p",
                &format!("2026-01-{i:02}T00:00:00Z"),
            )
        })
        .collect()
}

fn operator_idea(id: &str, project: &str, created_at: &str) -> Value {
    let mut row = idea(id, project, created_at);
    row.as_object_mut()
        .expect("idea() builds an object")
        .insert("source_kind".to_string(), json!("operator_request"));
    row
}

#[test]
fn idea_cap_warns_on_the_26th_birth_and_names_oldest_ids() {
    let pre = full_rows();
    let mut post = pre.clone();
    post.push(idea("x-26", "p", "2026-02-01T00:00:00Z"));
    let warning = enforce(&pre, &post, Some(25)).expect("over cap warns");
    assert!(warning.contains("idea cap warning:"), "{warning}");
    assert!(warning.contains("26 unplanned ideas"), "{warning}");
    assert!(warning.contains("never refused for count"), "{warning}");
    assert!(warning.contains("backlog.max_open_ideas"), "{warning}");
    assert!(warning.contains("x-01, x-02, x-03"), "{warning}");
}

#[test]
fn idea_cap_stays_silent_under_the_cap_and_when_off() {
    let pre = full_rows();
    assert_eq!(enforce(&pre, &pre.clone(), Some(25)), None);
    let mut over = pre.clone();
    over.push(idea("x-26", "p", "2026-02-01T00:00:00Z"));
    assert_eq!(enforce(&pre, &over, None), None);
}

#[test]
fn an_operator_ask_birth_never_warns_even_over_the_cap() {
    let pre = full_rows();
    let mut post = pre.clone();
    post.push(operator_idea("x-26", "p", "2026-02-01T00:00:00Z"));
    assert_eq!(enforce(&pre, &post, Some(25)), None);
}

#[test]
fn the_default_cap_is_one_generous_number_for_every_machine() {
    assert_eq!(
        DEFAULT_MAX_OPEN_IDEAS, 400,
        "the stock install must file, not refuse: the 25 it replaced dropped findings"
    );
    assert_eq!(
        configured_cap(Path::new("/nonexistent-graph-parent")).0,
        Some(DEFAULT_MAX_OPEN_IDEAS)
    );
}
