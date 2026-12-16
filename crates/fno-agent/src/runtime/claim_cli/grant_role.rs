//! Who may take a lead grant: the claim keys that lift the no-local-tests
//! rule (D3323) for one checkout. The user and a lead may; any other agent
//! session is refused at the CLI leaf, naming the lead to ask. The library
//! `claims::acquire` stays open, so the post-merge sync keeps its own hold.

use serde_json::Value;

use crate::claims;
use crate::session_role::{RoleKind, SessionRole};
use crate::test_run::{PRIORITY_KEY, REPRO_KEY};

/// The refusal for an agent session that is not a lead, or `None` to admit.
/// `role` is `None` when the registry holds no row for the caller: that
/// session is refused too, since nothing shows it leads anything.
pub(super) fn refusal(key: &str, agent_origin: bool, role: Option<&SessionRole>) -> Option<String> {
    if !agent_origin || (key != PRIORITY_KEY && key != REPRO_KEY) {
        return None;
    }
    if role.is_some_and(|r| r.kind == RoleKind::Lead) {
        return None;
    }
    let kind = role.map_or("unregistered session", |r| r.kind.as_str());
    let ask = match role.and_then(|r| r.lead.as_deref()) {
        Some(scope) => format!("ask the lead of {scope} to grant it, or the user"),
        None => "this session has no live lead, so ask the user".to_string(),
    };
    Some(format!(
        "claim acquire {key}: refused. Only a lead or the user grants a checkout this lift, \
         and this session is a {kind}. Nothing was written. {ask}. Until then, commit, \
         push with `fno do pr push`, and CI runs the tests."
    ))
}

/// [`refusal`] for the calling process: its agent origin and its role on
/// the registry.
pub(super) fn caller_refusal(key: &str) -> Option<String> {
    if key != PRIORITY_KEY && key != REPRO_KEY {
        return None;
    }
    let agent_origin = crate::spawn_gate_admission::gate_agent_origin();
    if !agent_origin {
        return None;
    }
    let role = match claims::resolve_identity() {
        (Some(session), Some(harness)) => {
            crate::session_role::session_role(&registry_rows(), &session, &harness)
        }
        _ => None,
    };
    refusal(key, agent_origin, role.as_ref())
}

fn registry_rows() -> Vec<Value> {
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return Vec::new();
    };
    crate::state::load_registry(&home.registry_json())
        .map(|registry| {
            registry
                .entries
                .iter()
                .filter_map(|e| serde_json::to_value(e).ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::refusal;
    use crate::session_role::{RoleKind, SessionRole};

    fn role(kind: RoleKind, lead: Option<&str>) -> SessionRole {
        SessionRole {
            kind,
            name: "t-x".into(),
            lead: lead.map(str::to_string),
        }
    }

    #[test]
    fn only_a_lead_or_the_user_takes_a_lead_grant() {
        let worker = role(RoleKind::Worker, Some("x-cf20"));
        let refused = refusal("test:priority", true, Some(&worker)).expect("worker refused");
        assert!(refused.contains("ask the lead of x-cf20"), "{refused}");
        assert!(refused.contains("is a worker"), "{refused}");
        let orphan = refusal("build:repro", true, None).expect("unregistered refused");
        assert!(orphan.contains("ask the user"), "{orphan}");

        let lead = role(RoleKind::Lead, Some("x-cf20"));
        assert_eq!(refusal("test:priority", true, Some(&lead)), None);
        assert_eq!(refusal("test:priority", false, None), None, "the user");
        assert_eq!(refusal("node:x-1", true, Some(&worker)), None, "other keys");
    }
}
