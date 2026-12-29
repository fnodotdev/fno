use std::path::Path;

pub(super) fn reason(session: &str, cwd: &Path) -> Option<String> {
    reason_in(
        &crate::paths::AgentsHome::from_env().registry_json(),
        session,
        cwd,
        &crate::graph_get::graph_path_for(cwd),
        None,
    )
}

fn reason_in(
    registry: &Path,
    session: &str,
    cwd: &Path,
    graph: &Path,
    claims_root: Option<&Path>,
) -> Option<String> {
    if session.is_empty() || crate::target_orient::manifest_path(cwd).is_some() {
        return None;
    }
    let registry = crate::state::load_registry(registry).ok()?;
    let row = registry.entries.iter().find(|row| {
        row.harness_session_id.as_deref() == Some(session)
            && row.origin.as_deref() == Some("spawn")
            && row.node_basis.as_deref() != Some("parent")
            && crate::manifest_lookup::paths_eq(Path::new(&row.cwd), cwd)
    })?;
    let seed = row.spawn_payload.as_deref().unwrap_or("");
    // A review, planning or ship spawn never builds, so it owes no target start.
    if crate::spawn_phase::seed_phase(seed).is_some_and(|phase| phase != "execute") {
        return None;
    }
    let node = row.node.as_deref().filter(|node| {
        !node.is_empty() && node.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })?;
    // A node read off the session's own text or folder is a mention, not an
    // order: only a target seed that names it asks for a start.
    if matches!(row.node_basis.as_deref(), Some("first-turn" | "worktree"))
        && crate::naming::target_seed_node(seed).as_deref() != Some(node)
    {
        return None;
    }
    let entry = crate::backlog::graph_store::read_one(graph, node).ok()??;
    if crate::graph_get::entry_status(&entry) == "done" {
        return None;
    }
    let (state, record) =
        crate::claims::status_checked(&format!("node:{node}"), claims_root).ok()?;
    if !matches!(state, crate::claims::ClaimState::Free)
        && record.as_ref().map(|r| r.holder.as_str())
            != Some(format!("target-session:{session}").as_str())
    {
        return None;
    }
    Some(format!("run fno do target start {node}; this session is bound to {node} but no manifest names it yet"))
}

#[cfg(test)]
#[path = "unbound_worker_tests.rs"]
mod tests;
