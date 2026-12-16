//! Who may take a lead grant: the claim keys that lift the no-local-tests
//! rule (D3323) for one checkout. The user may, and so may a lead whose team
//! covers the holder checkout's node. Any other agent session is refused at
//! the CLI leaf, naming the lead to ask. The library `claims::acquire` stays
//! open, so the post-merge sync keeps its own hold.

use std::path::Path;

use serde_json::Value;

use crate::claims;
use crate::session_role::{RoleKind, SessionRole};
use crate::test_run::{PRIORITY_KEY, REPRO_KEY};

/// What the verdict reads, gathered by [`caller_refusal`].
pub(super) struct Ask<'a> {
    pub key: &'a str,
    pub agent_origin: bool,
    /// `None` when the registry holds no row for the caller.
    pub role: Option<&'a SessionRole>,
    /// The node the holder checkout works, from its target manifest.
    pub node: Option<&'a str>,
    /// Whether the caller's lead scope covers `node`. `None` when either is
    /// unknown.
    pub covers: Option<bool>,
    /// The registry name of the live lead whose team covers `node`.
    pub node_lead: Option<&'a str>,
}

fn is_lift(key: &str) -> bool {
    key == PRIORITY_KEY || key == REPRO_KEY
}

/// The refusal, or `None` to admit. A lead is admitted unless its team
/// provably does not cover the holder's node. A session with no registry row
/// is refused, since nothing shows it leads anything.
pub(super) fn refusal(ask: &Ask) -> Option<String> {
    if !ask.agent_origin || !is_lift(ask.key) {
        return None;
    }
    let lead = ask.role.filter(|r| r.kind == RoleKind::Lead);
    if lead.is_some() && ask.covers != Some(false) {
        return None;
    }
    let why = match (lead, ask.node) {
        (Some(r), Some(node)) => format!(
            "this lead's team ({}) does not cover {node}",
            r.lead.as_deref().unwrap_or("none")
        ),
        _ => format!(
            "this session is a {}",
            ask.role
                .map_or("session with no registry row", |r| r.kind.as_str())
        ),
    };
    let to_ask = match (ask.node_lead, ask.node) {
        (Some(name), Some(node)) => format!("Ask {name}, the lead over {node}, or the user"),
        _ => match ask.role.and_then(|r| r.lead.as_deref()) {
            Some(scope) if lead.is_none() => format!("Ask the lead of {scope}, or the user"),
            _ => "Ask the user".to_string(),
        },
    };
    Some(format!(
        "claim acquire {key}: refused. Only the user or a lead over the checkout's node grants \
         this lift, and {why}. Nothing was written. {to_ask}. Until then, commit, push with \
         `fno do pr push`, and CI runs the tests.",
        key = ask.key
    ))
}

/// [`refusal`] for the calling process and the `--holder` it named.
pub(super) fn caller_refusal(key: &str, holder: &str) -> Option<String> {
    if !is_lift(key) || !crate::spawn_gate_admission::gate_agent_origin() {
        return None;
    }
    let role = match claims::resolve_identity() {
        (Some(session), Some(harness)) => {
            crate::session_role::session_role(&registry_rows(), &session, &harness)
        }
        _ => None,
    };
    let node = holder
        .strip_prefix("worktree:")
        .and_then(|wt| crate::target_orient::read_manifest(Path::new(wt)))
        .and_then(|mut m| m.remove("graph_node_id"))
        .filter(|n| !n.is_empty() && n != "null");
    let covers = match (
        role.as_ref().and_then(|r| r.lead.as_deref()),
        node.as_deref(),
    ) {
        (Some(scope), Some(node)) => crate::dispatch_credit::scope_covers_node(scope, node),
        _ => None,
    };
    let node_lead = node.as_deref().and_then(|n| {
        let answer = crate::dispatch_credit::covering_role(&serde_json::json!({ "node": n }));
        answer
            .pointer("/lead/name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });
    refusal(&Ask {
        key,
        agent_origin: true,
        role: role.as_ref(),
        node: node.as_deref(),
        covers,
        node_lead: node_lead.as_deref(),
    })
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
    use super::{refusal, Ask};
    use crate::session_role::{RoleKind, SessionRole};

    fn role(kind: RoleKind, lead: Option<&str>) -> SessionRole {
        SessionRole {
            kind,
            name: "t-x".into(),
            lead: lead.map(str::to_string),
        }
    }

    fn ask<'a>(key: &'a str, role: Option<&'a SessionRole>, covers: Option<bool>) -> Ask<'a> {
        Ask {
            key,
            agent_origin: true,
            role,
            node: Some("x-3ee3"),
            covers,
            node_lead: Some("lead-cf20"),
        }
    }

    #[test]
    fn only_the_user_or_a_lead_over_the_node_takes_a_lead_grant() {
        let worker = role(RoleKind::Worker, Some("x-cf20"));
        let refused = refusal(&ask("test:priority", Some(&worker), None)).expect("worker");
        assert!(refused.contains("is a worker"), "{refused}");
        assert!(
            refused.contains("Ask lead-cf20, the lead over x-3ee3"),
            "{refused}"
        );
        let orphan = refusal(&ask("build:repro", None, None)).expect("no registry row");
        assert!(orphan.contains("no registry row"), "{orphan}");

        let lead = role(RoleKind::Lead, Some("x-cf20"));
        assert_eq!(
            refusal(&ask("test:priority", Some(&lead), Some(true))),
            None
        );
        assert_eq!(refusal(&ask("test:priority", Some(&lead), None)), None);
        let other = role(RoleKind::Lead, Some("x-d31f"));
        let off = refusal(&ask("test:priority", Some(&other), Some(false))).expect("off-team");
        assert!(off.contains("(x-d31f) does not cover x-3ee3"), "{off}");

        let user = Ask {
            agent_origin: false,
            ..ask("test:priority", None, None)
        };
        assert_eq!(refusal(&user), None);
        assert_eq!(refusal(&ask("node:x-1", Some(&worker), None)), None);
    }
}
