use super::*;
use serde_json::json;

fn fleet() -> Vec<Value> {
    vec![
        json!({"name": "lead-one", "harness": "claude", "harness_session_id": "s-lead",
                   "status": "busy", "role_level": 1, "role_scope": "b,a"}),
        json!({"name": "wk", "harness": "claude", "harness_session_id": "s-wk",
                   "status": "busy", "spawn_payload": "/fno:target x-1",
                   "spawned_by_session": "s-lead", "spawned_by_harness": "claude"}),
        json!({"name": "bp", "harness": "codex", "harness_session_id": "s-bp",
                   "status": "busy", "spawn_payload": "$fno:blueprint x-2",
                   "spawned_by_session": "s-lead"}),
        json!({"name": "rv", "harness": "claude", "harness_session_id": "s-rv",
                   "status": "busy", "spawn_payload": "/fno:review high",
                   "spawned_by_session": "s-gone", "spawned_by_harness": "claude"}),
        json!({"name": "gone", "harness": "claude", "harness_session_id": "s-gone",
                   "status": "exited", "role_scope": "z"}),
    ]
}

#[test]
fn lead_names_its_own_canonical_scope() {
    let r = session_role(&fleet(), "s-lead", "claude").unwrap();
    assert_eq!(r.kind, RoleKind::Lead);
    assert_eq!(r.lead.as_deref(), Some("a,b"));
    assert_eq!(r.name, "lead-one");
}

#[test]
fn worker_takes_the_lead_of_its_live_parent() {
    let r = session_role(&fleet(), "s-wk", "claude").unwrap();
    assert_eq!((r.kind, r.lead.as_deref()), (RoleKind::Worker, Some("a,b")));
}
