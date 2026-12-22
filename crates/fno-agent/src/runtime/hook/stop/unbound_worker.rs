use std::path::Path;

pub(super) fn reason(session: &str, cwd: &Path) -> Option<String> {
    reason_in(
        &crate::paths::AgentsHome::from_env().registry_json(),
        session,
        cwd,
    )
}

fn reason_in(registry: &Path, session: &str, cwd: &Path) -> Option<String> {
    if session.is_empty() {
        return None;
    }
    let registry = crate::state::load_registry(registry).ok()?;
    let row = registry.entries.iter().find(|row| {
        row.harness_session_id.as_deref() == Some(session)
            && row.origin.as_deref() == Some("spawn")
            && row.node_basis.as_deref() != Some("parent")
            && crate::manifest_lookup::paths_eq(Path::new(&row.cwd), cwd)
    })?;
    let node = row.node.as_deref().filter(|node| {
        !node.is_empty() && node.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })?;
    Some(format!("run fno do target start {node}; this session is bound to {node} but no manifest names it yet"))
}

#[cfg(test)]
#[path = "unbound_worker_tests.rs"]
mod tests;
