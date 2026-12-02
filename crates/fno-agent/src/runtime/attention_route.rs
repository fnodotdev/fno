//! Which team owns an open question. The attention arm calls [`Router::route`]
//! once per delivered page and freezes the answer into the page frontmatter
//! (the user's "at write time" rule): a team teamed later never sees older
//! pages in its check-in. Asker facts join the registry by session id first
//! and treat the name as an alias. Nothing is guessed: an unmeasured asker
//! fact stays `None` (the page renders `unknown`) and a routing fact the walk
//! found nothing for stays `None` (the page renders `none`).

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use crate::attention::AttentionItem;
use crate::state::{load_registry, Registry};
use crate::territory::{self, Team};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Routing {
    pub session_name: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub epic: Option<String>,
    pub team: Option<String>,
    pub lead: Option<String>,
}

pub struct Router {
    entries_by_id: HashMap<String, Value>,
    /// Rung-2 member epic -> (canonical scope, holder).
    epic_teams: HashMap<String, (String, String)>,
    /// Rung-0/1 canonical project -> (canonical scope, holder).
    project_teams: HashMap<String, (String, String)>,
    /// Workspace path basename -> canonical project name.
    projects_by_basename: HashMap<String, String>,
    registry: Registry,
}

impl Router {
    /// Read the graph, the live teams and the workspace map from `cwd` and
    /// the registry cache at `registry_path`. A graph or registry fault is
    /// `Err` naming the source: delivery waits a beat rather than stamping
    /// pages with no team.
    pub fn load(cwd: &Path, registry_path: &Path) -> Result<Router, String> {
        let entries = territory::graph_entries(cwd).map_err(|e| format!("attention_route: {e}"))?;
        let teams =
            territory::live_teams(registry_path).map_err(|e| format!("attention_route: {e}"))?;
        // An absent alias map is a normal shape, not a fault.
        let projects = crate::org_board::project_map(cwd).unwrap_or_default();
        let workspace = territory::workspace_paths(cwd);
        Ok(Router::from_parts(entries, teams, projects, workspace, {
            load_registry(registry_path)
                .map_err(|e| format!("attention_route: registry unreadable ({e})"))?
        }))
    }

    pub fn from_parts(
        entries: Vec<Value>,
        teams: Vec<Team>,
        projects: HashMap<String, String>,
        workspace: HashMap<String, String>,
        registry: Registry,
    ) -> Router {
        let mut entries_by_id = HashMap::new();
        for e in &entries {
            if let Some(id) = e.get("id").and_then(Value::as_str) {
                entries_by_id.insert(id.to_string(), e.clone());
            }
        }
        let mut epic_teams = HashMap::new();
        let mut project_teams = HashMap::new();
        for team in &teams {
            for member in team
                .scope
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let slot = if team.level >= 2 {
                    &mut epic_teams
                } else {
                    &mut project_teams
                };
                slot.entry(member.to_string())
                    .or_insert_with(|| (team.scope.clone(), team.holder.clone()));
            }
        }
        // basename(workspace path) -> canonical project, aliases resolved.
        let mut projects_by_basename = HashMap::new();
        for (alias, canonical) in &projects {
            if let Some(path) = workspace.get(alias) {
                if let Some(base) = path.rsplit('/').next() {
                    if !base.is_empty() {
                        projects_by_basename
                            .entry(base.to_string())
                            .or_insert_with(|| canonical.clone());
                    }
                }
            }
        }
        Router {
            entries_by_id,
            epic_teams,
            project_teams,
            projects_by_basename,
            registry,
        }
    }

    pub fn route(&self, item: &AttentionItem) -> Routing {
        let mut out = Routing::default();
        // Asker facts: the live row by session id first, the handle as alias.
        let row = item
            .asker
            .as_ref()
            .and_then(|a| a.session_id.as_deref())
            .filter(|s| !s.is_empty())
            .and_then(|sid| {
                self.registry.entries.iter().find(|e| {
                    e.harness_session_id.as_deref() == Some(sid)
                        || e.session_id.as_deref() == Some(sid)
                })
            })
            .or_else(|| {
                item.asker
                    .as_ref()
                    .map(|a| a.handle.as_str())
                    .filter(|h| !h.is_empty())
                    .and_then(|h| self.registry.find(h))
            });
        if let Some(row) = row {
            out.session_name = Some(row.name.clone());
            out.harness = row.harness.clone();
            out.model = row.model.clone();
        } else if let Some(a) = &item.asker {
            // No registry row: the handle is all we know about the name.
            if !a.handle.trim().is_empty() {
                out.session_name = Some(a.handle.clone());
            }
            out.harness = a.harness.clone();
        }

        // Node: the first block, else the item's own node unless placeholder.
        let node = item
            .blocks
            .first()
            .cloned()
            .or_else(|| item.node.clone())
            .filter(|n| !n.is_empty() && n != "none");

        if let Some(node) = &node {
            let chain = self.parent_chain(node);
            out.epic = chain
                .iter()
                .filter(|id| self.entry_type(id) == Some("epic"))
                .next_back()
                .cloned();
            // The first chain id a rung-2 team lists wins.
            if let Some(id) = chain.iter().find(|id| self.epic_teams.contains_key(*id)) {
                let (scope, holder) = &self.epic_teams[id];
                out.team = Some(scope.clone());
                out.lead = Some(holder.clone());
            }
        }

        if out.team.is_none() {
            // With a node: the node's graph project. Without: the asker's
            // live team, else its row's node, else the workspace basename
            // of the item's own project.
            let mut candidates: Vec<String> = Vec::new();
            if let Some(node) = &node {
                if let Some(project) = self.entry_project(node) {
                    candidates.push(project);
                }
            }
            if candidates.is_empty() {
                if let Some(row) = row {
                    if let Some(scope) = row.role_scope.as_deref() {
                        let canon = crate::event_store::canonical_scope(scope);
                        if !canon.is_empty() {
                            out.team = Some(canon.clone());
                            out.lead = self.team_holder(&canon);
                        }
                    }
                    if out.team.is_none() {
                        if let Some(row_node) = row.node.as_deref() {
                            if !row_node.is_empty() && row_node != "none" {
                                let chain = self.parent_chain(row_node);
                                out.epic = chain
                                    .iter()
                                    .filter(|id| self.entry_type(id) == Some("epic"))
                                    .next_back()
                                    .cloned();
                                if let Some(id) =
                                    chain.iter().find(|id| self.epic_teams.contains_key(*id))
                                {
                                    let (scope, holder) = &self.epic_teams[id];
                                    out.team = Some(scope.clone());
                                    out.lead = Some(holder.clone());
                                } else if let Some(project) = self.entry_project(row_node) {
                                    candidates.push(project);
                                }
                            }
                        }
                    }
                }
            }
            // The basename fallback the plan names for a node-less item:
            // the rung-1 team whose workspace path basename matches.
            if out.team.is_none() && candidates.is_empty() && !item.project.is_empty() {
                candidates.push(item.project.clone());
            }
            if out.team.is_none() {
                for project in &candidates {
                    let canon = self.projects_by_basename.get(project).unwrap_or(project);
                    if let Some((scope, holder)) = self.project_teams.get(canon) {
                        out.team = Some(scope.clone());
                        out.lead = Some(holder.clone());
                        break;
                    }
                }
                if out.team.is_none() && node.is_none() && row.is_none() {
                    // Last resort: the only rung-0/1 team when exactly one is live.
                    let project_teams: Vec<_> = self.project_teams.values().collect();
                    if project_teams.len() == 1 {
                        let (scope, holder) = project_teams[0];
                        out.team = Some(scope.clone());
                        out.lead = Some(holder.clone());
                    }
                }
            }
        }
        out.lead = match (&out.team, &out.lead) {
            (Some(_), k) => k.clone(),
            (None, _) => None,
        };
        out
    }

    /// The node then each parent, nearest first; stops on a repeat (a cycle)
    /// or after 64 steps.
    fn parent_chain(&self, start: &str) -> Vec<String> {
        let mut chain = vec![start.to_string()];
        let mut seen: HashMap<String, ()> = chain.iter().map(|i| (i.clone(), ())).collect();
        let mut cursor = start.to_string();
        for _ in 0..64 {
            let Some(parent) = self
                .entries_by_id
                .get(&cursor)
                .and_then(|e| e.get("parent"))
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty() && !seen.contains_key(*p))
            else {
                break;
            };
            cursor = parent.to_string();
            seen.insert(cursor.clone(), ());
            chain.push(cursor.clone());
        }
        chain
    }

    fn entry_type(&self, id: &str) -> Option<&str> {
        self.entries_by_id
            .get(id)
            .and_then(|e| e.get("type"))
            .and_then(Value::as_str)
    }

    fn entry_project(&self, id: &str) -> Option<String> {
        self.entries_by_id
            .get(id)
            .and_then(|e| e.get("project"))
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
    }

    fn team_holder(&self, canonical: &str) -> Option<String> {
        self.epic_teams
            .get(canonical)
            .or_else(|| self.project_teams.get(canonical))
            .map(|(_, holder)| holder.clone())
    }
}

#[cfg(test)]
#[path = "attention_route_tests.rs"]
mod tests;
