//! The rows one backlog write can change, read without the rest of the graph.
//!
//! A light index of every row (ids and edges, no bodies) names them: the
//! node, the rows the call refers to, the ancestors of each, the rows the node
//! blocks, and every row between one of those and an open planned row at any
//! depth under it. The other children and the blockers load as context, because
//! the rollup and the readiness overlay read them. A context row never derives
//! a status and never publishes.
//!
//! The answer is exact or absent. A token the index cannot name, a row carried
//! verbatim, or a planner that refuses sends the write to the whole graph.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::Value;

use super::StoreDbError;
use crate::backlog::row_facts::RowFacts;
use crate::graph_store::{self, MutateInput, MutateSnapshot, StoreError};

/// What a write names: its node, and every other row the call refers to.
#[derive(Default)]
pub(crate) struct ScopeAsk<'a> {
    pub node: &'a str,
    pub refs: Vec<&'a str>,
    /// The plan being bound, so its present owner loads too.
    pub plan_path: Option<&'a str>,
    /// The write edits `related`, which rewrites both ends of each edge.
    pub peers: bool,
}

/// The write's bounds, kept until the commit proves they still hold.
pub(crate) struct WriteScope {
    /// Rows whose status the write can move.
    pub derive: HashSet<String>,
    /// Stored order: a row's place in this short list is not its ordinal.
    pub ordinals: BTreeMap<String, i64>,
    /// The child ids of each `derive` row, as read.
    pub children: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Default)]
struct Edges {
    ordinal: i64,
    parent: Option<String>,
    superseded_by: Option<String>,
    contained_in: Option<String>,
    plan_path: Option<String>,
    /// A plan is bound and no completion, supersession or deferral outranks it.
    open_plan: bool,
    /// Neither done, deferred nor superseded: a row a picker can offer.
    open: bool,
    blocked_by: Vec<String>,
    related: Vec<String>,
}

struct Index {
    rows: HashMap<String, Edges>,
    children: HashMap<String, Vec<String>>,
}

impl Index {
    /// None when a row is carried verbatim: its edges live in its body.
    fn read(connection: &Connection) -> Result<Option<Self>, StoreDbError> {
        let carried: i64 =
            connection.query_row("SELECT COUNT(*) FROM nodes_raw", [], |row| row.get(0))?;
        if carried > 0 {
            return Ok(None);
        }
        let mut rows: HashMap<String, Edges> = HashMap::new();
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        let mut nodes = connection.prepare(
            "SELECT id, ordinal, parent_id, superseded_by, contained_in, plan_path,
                    COALESCE(plan_path, '') <> '' AND completed_at IS NULL
                    AND superseded_by IS NULL AND deferred_at IS NULL,
                    COALESCE(status, '') NOT IN ('done', 'deferred', 'superseded')
             FROM nodes",
        )?;
        let found = nodes.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                Edges {
                    ordinal: row.get(1)?,
                    parent: row.get(2)?,
                    superseded_by: row.get(3)?,
                    contained_in: row.get(4)?,
                    plan_path: row.get(5)?,
                    open_plan: row.get(6)?,
                    open: row.get(7)?,
                    ..Edges::default()
                },
            ))
        })?;
        for row in found {
            let (id, edges) = row?;
            if let Some(parent) = edges.parent.clone().filter(|parent| *parent != id) {
                children.entry(parent).or_default().push(id.clone());
            }
            rows.insert(id, edges);
        }
        let mut relations = connection.prepare(
            "SELECT node_id, related_node_id, type FROM relations WHERE type <> 'supersedes'
             UNION ALL
             SELECT node_id, related_node_id, type FROM relations_unresolved
             WHERE type <> 'supersedes'",
        )?;
        let found = relations.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in found {
            let (from, to, kind) = row?;
            if kind == "blocks" {
                if let Some(edges) = rows.get_mut(&to) {
                    edges.blocked_by.push(from);
                }
            } else if let Some(edges) = rows.get_mut(&from) {
                edges.related.push(to);
            }
        }
        Ok(Some(Self { rows, children }))
    }

    /// The exact id or the display number. Every other spelling is the whole
    /// graph's to resolve, so the two never answer with different rows.
    fn resolve(&self, token: &str) -> Option<String> {
        if token.starts_with("ab-") {
            return None;
        }
        if self.rows.contains_key(token) {
            return Some(token.to_string());
        }
        crate::numbers::resolve_node(token).filter(|id| self.rows.contains_key(id))
    }

    /// `start` and its ancestors. A row already present ends the walk: its own
    /// ancestors went in with it.
    fn climb(&self, start: &str, into: &mut HashSet<String>) {
        let mut current = Some(start.to_string());
        while let Some(id) = current {
            let Some(edges) = self.rows.get(&id) else {
                return;
            };
            if !into.insert(id) {
                return;
            }
            current = edges.parent.clone();
        }
    }

    fn kids(&self, id: &str) -> impl Iterator<Item = &String> {
        self.children.get(id).into_iter().flatten()
    }

    /// Rows whose readiness reads `node`'s completion: those it blocks, and
    /// those blocked by a row that `node` replaced.
    fn dependents(&self, node: &str) -> Vec<&String> {
        let mut answered_by: HashSet<&str> = HashSet::from([node]);
        for _ in 0..graph_store::MAX_CHAIN_HOPS {
            let replaced: Vec<&str> = self
                .rows
                .iter()
                .filter(|(id, edges)| {
                    !answered_by.contains(id.as_str())
                        && edges
                            .superseded_by
                            .as_deref()
                            .is_some_and(|by| answered_by.contains(by))
                })
                .map(|(id, _)| id.as_str())
                .collect();
            if replaced.is_empty() {
                break;
            }
            answered_by.extend(replaced);
        }
        self.rows
            .iter()
            .filter(|(_, edges)| {
                edges
                    .blocked_by
                    .iter()
                    .any(|blocker| answered_by.contains(blocker.as_str()))
            })
            .map(|(id, _)| id)
            .collect()
    }

    /// Add every blocker of `load`, to any depth, and the rows that replaced
    /// each. The cycle check and the overlay both walk these edges.
    fn add_blockers(&self, load: &mut HashSet<String>) {
        let mut stack: Vec<String> = load.iter().cloned().collect();
        while let Some(id) = stack.pop() {
            let Some(edges) = self.rows.get(&id) else {
                continue;
            };
            for blocker in &edges.blocked_by {
                let mut current = Some(blocker.clone());
                for _ in 0..=graph_store::MAX_CHAIN_HOPS {
                    let Some(id) = current.take() else {
                        break;
                    };
                    let Some(edges) = self.rows.get(&id) else {
                        break;
                    };
                    current = edges.superseded_by.clone();
                    if load.insert(id.clone()) {
                        stack.push(id);
                    }
                }
            }
        }
    }

    /// Add each open planned row under a row of `derive`, and the rows between
    /// the two. A plan can move with no graph write, and each parent on the way
    /// up rolls up the answer: one frozen row would pass on an old status.
    fn add_open_plans(&self, derive: &mut HashSet<String>) {
        for (id, _) in self.rows.iter().filter(|(_, edges)| edges.open_plan) {
            let mut path: Vec<&String> = Vec::new();
            let mut current = Some(id);
            while let Some(id) = current.filter(|id| !path.contains(id)) {
                if derive.contains(id) {
                    derive.extend(path.into_iter().cloned());
                    break;
                }
                path.push(id);
                current = self.rows.get(id).and_then(|edges| edges.parent.as_ref());
            }
        }
    }

    fn add_descendants(&self, of: &str, load: &mut HashSet<String>) {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack = vec![of];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            load.insert(id.to_string());
            stack.extend(self.kids(id).map(String::as_str));
        }
    }

    /// The write's bounds and the ids to load for it.
    fn scope(&self, ask: &ScopeAsk) -> Option<(WriteScope, HashSet<String>)> {
        let node = self.resolve(ask.node)?;
        let edges = self.rows.get(&node)?;
        let mut derive: HashSet<String> = HashSet::new();
        self.climb(&node, &mut derive);
        for token in &ask.refs {
            self.climb(&self.resolve(token)?, &mut derive);
        }
        if ask.peers {
            for peer in &edges.related {
                self.climb(peer, &mut derive);
            }
        }
        if let Some(replacer) = &edges.superseded_by {
            self.climb(replacer, &mut derive);
        }
        for dependent in self.dependents(&node) {
            self.climb(dependent, &mut derive);
        }
        self.add_open_plans(&mut derive);

        let mut load = derive.clone();
        for id in &derive {
            load.extend(self.kids(id).cloned());
        }
        self.add_descendants(&node, &mut load);
        if let Some(owner) = edges.contained_in.as_ref().filter(|id| self.has(id)) {
            load.insert(owner.clone());
        }
        if let Some(plan) = graph_store::normalize_plan_path(ask.plan_path) {
            load.extend(self.bound_to(&plan).cloned());
        }
        self.add_blockers(&mut load);

        let ordinals = load
            .iter()
            .filter_map(|id| Some((id.clone(), self.rows.get(id)?.ordinal)))
            .collect();
        let children = derive
            .iter()
            .map(|id| (id.clone(), self.kids(id).cloned().collect()))
            .collect();
        Some((
            WriteScope {
                derive,
                ordinals,
                children,
            },
            load,
        ))
    }

    /// The ids [`pick_rows`] loads. A hold binds through a parent or a
    /// delivery owner, so both walks go to the top. The parent's closed
    /// children say whether its epic is under way, a row's own closed children
    /// make it a container, and a deferred row still waits on its blocker.
    fn pick(&self, epic: Option<&str>) -> Option<HashSet<String>> {
        let is_open = |id: &String| self.rows.get(id).is_some_and(|edges| edges.open);
        let mut load: HashSet<String> = HashSet::new();
        let mut stack: Vec<&String> = Vec::new();
        stack.extend(self.rows.iter().filter(|(_, e)| e.open).map(|(id, _)| id));
        while let Some(id) = stack.pop() {
            let Some(edges) = self.rows.get(id) else {
                continue;
            };
            if load.insert(id.clone()) {
                stack.extend(edges.parent.iter().chain(&edges.contained_in));
            }
        }
        for id in load.clone() {
            load.extend(self.kids(&id).cloned());
        }
        for (id, edges) in &self.rows {
            if edges.blocked_by.iter().any(is_open) {
                load.insert(id.clone());
            }
        }
        if let Some(epic) = epic {
            self.add_descendants(&self.resolve(epic)?, &mut load);
        }
        self.add_blockers(&mut load);
        Some(load)
    }

    fn has(&self, id: &str) -> bool {
        self.rows.contains_key(id)
    }

    fn bound_to<'a>(&'a self, plan: &'a str) -> impl Iterator<Item = &'a String> {
        self.rows
            .iter()
            .filter(move |(_, edges)| {
                graph_store::normalize_plan_path(edges.plan_path.as_deref()).as_deref()
                    == Some(plan)
            })
            .map(|(id, _)| id)
    }
}

fn load_raw(connection: &Connection, ids: &HashSet<String>) -> Result<Vec<Value>, StoreDbError> {
    let query = super::RowQuery {
        filter: super::api::NodeFilter {
            id_in: Some(ids.iter().cloned().collect()),
            ..Default::default()
        },
        raw: true,
        ..Default::default()
    };
    super::query_rows(connection, &query, None, true)
}

/// The scoped twin of [`graph_store::read_snapshot`]. None sends the caller to
/// the whole graph.
pub(crate) fn read_scoped(
    graph: &Path,
    ask: &ScopeAsk,
) -> Result<Option<(String, MutateSnapshot)>, StoreError> {
    read_scoped_rows(graph, ask).map_err(StoreError::Db)
}

fn read_scoped_rows(
    graph: &Path,
    ask: &ScopeAsk,
) -> Result<Option<(String, MutateSnapshot)>, StoreDbError> {
    let connection = super::read_connection(graph)?;
    let transaction = connection.unchecked_transaction()?;
    let version = super::meta(&transaction, "version")?.ok_or("SQLite graph has no version")?;
    let Some((scope, load)) = Index::read(&transaction)?.and_then(|index| index.scope(ask)) else {
        return Ok(None);
    };
    let ids: Vec<&str> = load.iter().map(String::as_str).collect();
    let row_versions = super::nodes::versions(&transaction, Some(&ids))?;
    let raw = load_raw(&transaction, &load)?;
    if raw.len() != load.len() {
        return Ok(None);
    }
    let mut rows = raw.clone();
    graph_store::apply_defaults(&mut rows, false);
    Ok(Some((
        version,
        MutateSnapshot {
            rows,
            raw,
            row_versions,
            scope: Some(scope),
        },
    )))
}

/// Run `plan` over the rows the write can change. A refusal there is judged
/// again over the whole graph, so its verdict and its text are always the
/// whole graph's.
pub(crate) fn plan_over<T, E>(
    graph: &Path,
    ask: &ScopeAsk,
    plan: impl Fn(Vec<Value>, Option<&HashSet<String>>) -> Result<T, E>,
    read_failed: impl Fn(StoreError) -> E,
) -> Result<(String, MutateSnapshot, T), E> {
    if let Ok(Some((version, snapshot))) = read_scoped(graph, ask) {
        let derive = snapshot.scope.as_ref().map(|scope| &scope.derive);
        if let Ok(planned) = plan(snapshot.rows.clone(), derive) {
            return Ok((version, snapshot, planned));
        }
    }
    let (version, snapshot) = graph_store::read_snapshot(graph).map_err(read_failed)?;
    let planned = plan(snapshot.rows.clone(), None)?;
    Ok((version, snapshot, planned))
}

/// Rows for the plan repaint: `nodes`, two hops of ancestors with everything
/// under them, and the blockers they name. None sends the caller to the whole
/// graph.
pub(crate) fn repaint_rows(graph: &Path, nodes: &[String]) -> Option<Vec<Value>> {
    let connection = super::read_connection(graph).ok()?;
    let transaction = connection.unchecked_transaction().ok()?;
    let index = Index::read(&transaction).ok()??;
    let mut load = HashSet::new();
    for node in nodes {
        let mut current = Some(index.resolve(node)?);
        for _ in 0..=2 {
            let Some(id) = current.take().filter(|id| index.has(id)) else {
                break;
            };
            index.add_descendants(&id, &mut load);
            current = index.rows.get(&id).and_then(|edges| edges.parent.clone());
        }
    }
    index.add_blockers(&mut load);
    let mut rows = load_raw(&transaction, &load).ok()?;
    graph_store::apply_defaults(&mut rows, false);
    Some(rows)
}

/// The rows a pick over the whole graph reads: each open row, its ancestors
/// and delivery owners, the children of all these, the rows it blocks and every
/// blocker, plus everything under `epic`. A closed row outside that set can
/// neither be picked nor move the order. None sends the caller to the whole
/// graph.
pub(crate) fn pick_rows(graph: &Path, epic: Option<&str>) -> Option<Vec<Value>> {
    let connection = super::read_connection(graph).ok()?;
    let transaction = connection.unchecked_transaction().ok()?;
    let index = Index::read(&transaction).ok()??;
    let load = index.pick(epic)?;
    let mut rows = load_raw(&transaction, &load).ok()?;
    if rows.len() != load.len() {
        return None;
    }
    graph_store::apply_defaults(&mut rows, true);
    Some(rows)
}

/// Derive one node's status again from its plan file and store it if it moved.
/// Answers whether the stored status is now the derived one: false when the
/// store holds a row carried verbatim, which only a whole-graph write repairs.
pub(crate) fn refresh_status(graph: &Path, node: &str) -> Result<bool, StoreError> {
    const ATTEMPTS: usize = 5;
    let ask = ScopeAsk {
        node,
        ..Default::default()
    };
    for _ in 0..ATTEMPTS {
        let Some((base_version, snapshot)) = read_scoped(graph, &ask)? else {
            return Ok(false);
        };
        let derive = snapshot.scope.as_ref().map(|scope| &scope.derive);
        let mut entries = snapshot.rows.clone();
        let rungs = graph_store::plan_rungs(&entries, derive, Some(node));
        graph_store::recompute_statuses_within(&mut entries, Some(&rungs), derive);
        let status = |row: &Value| {
            RowFacts::of(row).and_then(|facts| facts.status().as_str().map(str::to_string))
        };
        if entries
            .iter()
            .zip(&snapshot.rows)
            .all(|(now, before)| status(now) == status(before))
        {
            return Ok(true);
        }
        let input = MutateInput {
            entries,
            canonical_path: None,
            base_version,
            plan_rungs: Some(rungs),
        };
        match graph_store::locked_mutate_snapshot(
            graph,
            input,
            snapshot,
            graph_store::DEFAULT_LOCK_TIMEOUT,
        ) {
            Ok(_) => return Ok(true),
            Err(StoreError::Conflict | StoreError::LockTimeout(..)) => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error),
        }
    }
    Err(StoreError::Conflict)
}

/// [`refresh_status`] for every node bound to one of `plans`, after a command
/// changed those files. Best effort: the files are already written, and a
/// failure prints what to run.
pub(crate) fn refresh_plans(graph: &Path, plans: &[String]) {
    let wanted: Vec<String> = plans
        .iter()
        .filter_map(|plan| graph_store::normalize_plan_path(Some(plan)))
        .collect();
    // A read opens the store, and an open creates a missing one.
    if wanted.is_empty() || !super::database_path(graph).exists() {
        return;
    }
    let index = super::read_connection(graph).and_then(|connection| Index::read(&connection));
    let Ok(Some(index)) = index else {
        eprintln!("warning: no node status was refreshed from the changed plans; run fno backlog reconcile");
        return;
    };
    let nodes: BTreeSet<&String> = wanted
        .iter()
        .flat_map(|plan| index.bound_to(plan))
        .collect();
    for node in nodes {
        if let Err(error) = refresh_status(graph, node) {
            eprintln!("warning: {node} status not refreshed from its plan: {error}");
        }
    }
}

#[cfg(test)]
#[path = "write_scope_tests.rs"]
pub(crate) mod tests;
