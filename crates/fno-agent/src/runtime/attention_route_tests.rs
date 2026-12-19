use super::*;
use crate::attention::AttentionItem;
use crate::claims::test_env_lock;
use serde_json::json;

fn entry(id: &str, kind: &str, parent: Option<&str>, project: &str) -> Value {
    let mut e = json!({"id": id, "type": kind, "project": project});
    if let Some(p) = parent {
        e["parent"] = json!(p);
    }
    e
}

fn teams() -> Vec<Team> {
    vec![
        Team {
            scope: "x-b".into(),
            level: 2,
            holder: "lead-b".into(),
            holder_session: None,
        },
        Team {
            scope: "fno".into(),
            level: 1,
            holder: "lead-fno".into(),
            holder_session: None,
        },
    ]
}

fn router(entries: Vec<Value>, teams: Vec<Team>) -> Router {
    Router::from_parts(
        entries,
        teams,
        HashMap::from([("fno".to_string(), "fno".to_string())]),
        HashMap::from([("fno".to_string(), "/ws/fno".to_string())]),
        Registry::default(),
    )
}

fn item(blocks: Vec<String>, node: Option<&str>, project: &str) -> AttentionItem {
    AttentionItem {
        host: None,
        probe: None,
        recovery_batch: None,
        id: "q-test".into(),
        kind: "question".into(),
        title: "t".into(),
        body: None,
        project: project.into(),
        priority: "normal".into(),
        created_at: "2026-09-23T00:00:00Z".into(),
        deadline: None,
        on_silence: None,
        class: None,
        blocks,
        subject: None,
        asker: None,
        node: node.map(|n| n.to_string()),
        blocked_because: None,
        options_rationale: None,
        recommendation: None,
        options: vec![],
        unknowns: None,
        reversible: None,
        cost_if_wrong: None,
        meanwhile: None,
        ready: true,
        missing: vec![],
        state: "open".into(),
        settled: false,
        images: vec![],
        ..Default::default()
    }
}

#[test]
fn ac2_hp_node_under_teamed_epic_routes_to_it() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let r = router(
        vec![
            entry("x-a", "epic", None, "fno"),
            entry("x-b", "epic", Some("x-a"), "fno"),
            entry("x-c", "feature", Some("x-b"), "fno"),
        ],
        teams(),
    );
    let routing = r.route(&item(vec!["x-c".into()], None, "fno"));
    assert_eq!(routing.team.as_deref(), Some("x-b"), "AC2-HP");
    assert_eq!(routing.lead.as_deref(), Some("lead-b"), "AC2-HP");
    assert_eq!(routing.epic.as_deref(), Some("x-a"), "AC2-HP");
}

#[test]
fn ac2_err_parent_cycle_returns_within_bound_and_falls_back() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let r = router(
        vec![
            entry("x-c", "feature", Some("x-d"), "fno"),
            entry("x-d", "feature", Some("x-c"), "fno"),
        ],
        teams(),
    );
    let routing = r.route(&item(vec!["x-c".into()], None, "fno"));
    assert_eq!(
        routing.team.as_deref(),
        Some("fno"),
        "AC2-ERR cycle falls back to the project team"
    );
    assert_eq!(routing.lead.as_deref(), Some("lead-fno"));
    assert_eq!(routing.epic, None, "no epic in a cycle with no teamed epic");
}
